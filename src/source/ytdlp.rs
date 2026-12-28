//! Runs `yt-dlp` and reads its JSON: searches, the stream of a track, and
//! offline downloads.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::links;
use crate::logging;
use crate::source::StreamRefresh;
use crate::tools;
use crate::types::{HttpStream, MediaInput, SourceKind, TrackInfo, TrackRef};

/// How long an offline download may go without writing anything. There is no
/// limit on the whole download: a long mix on a slow line takes its time.
pub const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(120);
/// How often the size of a download is looked at.
const PROGRESS_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Compact JSON subset printed by `yt-dlp` during single-invocation CLI URL
/// downloads so we populate SQLite metadata without spawning `yt-dlp` twice.
const DOWNLOAD_META_PRINT: &str = "%(.{id,title,track,artist,artists,album,track_number,duration,thumbnail,uploader,channel,webpage_url,original_url,extractor,extractor_key})j";

/// Format selector for YouTube: Opus 251, then AAC 140, then any progressive
/// HTTP audio. No trailing `/bestaudio`: it could pick a DASH/HLS manifest.
const YOUTUBE_FORMAT: &str = "251/140/bestaudio[protocol^=http]";
/// Alternate YouTube format selector used on later retry attempts when format
/// 251 repeatedly fails (e.g. HTTP 403 / SABR restrictions on Opus streams).
const YOUTUBE_FALLBACK_FORMAT: &str = "140/bestaudio[protocol^=http]/251";
/// Format selector for SoundCloud: progressive HTTP if it still exists, then
/// the AAC HLS renditions (fMP4; the only ones served
/// today), then any other HLS audio (rejected later by `source::hls` if it is
/// not fMP4).
const SOUNDCLOUD_FORMAT: &str =
    "bestaudio[protocol^=http]/hls_aac_160k/hls_aac_96k/bestaudio[protocol*=m3u8]";

/// Result of resolving a single playable track via `yt-dlp`.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedTrack {
    pub info: TrackInfo,
    /// `MediaInput::Http` for progressive streams, `MediaInput::Hls` for HLS
    /// media playlists. The URL inside is transient: never store it.
    pub input: MediaInput,
}

/// Configuration for calling the external `yt-dlp` binary.
#[derive(Clone, Debug)]
pub struct YtDlp {
    pub binary: String,
    pub timeout: Duration,
}

/// Result of a `yt-dlp` explicit offline download invocation.
#[derive(Clone, Debug, PartialEq)]
pub struct DownloadedFile {
    /// Final file path reported by `yt-dlp --print after_move:filepath`.
    pub path: PathBuf,
    /// Optional metadata extracted in the same invocation (populated for CLI
    /// raw URL downloads).
    pub metadata: Option<TrackInfo>,
}

impl Default for YtDlp {
    fn default() -> Self {
        YtDlp {
            binary: tools::YTDLP.to_string(),
            timeout: Duration::from_secs(30),
        }
    }
}

impl YtDlp {
    /// Configuration tuned for explicit offline downloads (longer timeout).
    pub fn for_download() -> Self {
        YtDlp {
            binary: tools::YTDLP.to_string(),
            timeout: DOWNLOAD_STALL_TIMEOUT,
        }
    }

    /// Downloads `track_ref` into `dest_template` (e.g. `/dir/.tmp.%(ext)s`)
    /// reusing the existing audio format selectors without transcoding.
    ///
    /// Uses `--print-to-file` to capture the exact final path (and optional
    /// compact metadata JSON) cleanly out-of-band so stdout/progress output
    /// never contaminates path parsing. When `show_progress` is `true` (CLI),
    /// `stdout` and `stderr` are inherited so the live progress bar renders in
    /// the terminal.
    pub fn download(
        &self,
        track_ref: &TrackRef,
        dest_template: &str,
        with_metadata: bool,
        show_progress: bool,
        cancel: Option<&AtomicBool>,
    ) -> crate::Result<DownloadedFile> {
        let (url, format) = target_url_and_format(track_ref)?;
        let report_base = format!("{}.report", dest_template.trim_end_matches(".%(ext)s"));
        let path_report = PathBuf::from(format!("{report_base}.path"));
        let meta_report = PathBuf::from(format!("{report_base}.meta"));
        let path_report_str = path_report.to_string_lossy().into_owned();
        let meta_report_str = meta_report.to_string_lossy().into_owned();

        let mut args: Vec<&str> = vec![
            "--no-playlist",
            "--no-warnings",
            "--no-simulate",
            "--format",
            format,
            "-o",
            dest_template,
            "--print-to-file",
            "after_move:filepath",
            &path_report_str,
        ];
        if with_metadata {
            args.push("--print-to-file");
            args.push(DOWNLOAD_META_PRINT);
            args.push(&meta_report_str);
        }
        if show_progress {
            args.push("--progress");
        } else {
            args.push("--quiet");
            args.push("--no-progress");
        }
        args.push(&url);

        let output = self.run_command(
            tools::command(&self.binary),
            &args,
            RunOptions {
                inherit_stdio: show_progress,
                cancel,
                written: Some(&|| bytes_written(dest_template)),
            },
        );
        let path_text = std::fs::read_to_string(&path_report).ok();
        let meta_text = if with_metadata {
            std::fs::read_to_string(&meta_report).ok()
        } else {
            None
        };
        let _ = std::fs::remove_file(&path_report);
        let _ = std::fs::remove_file(&meta_report);

        let output = output?;
        if !output.status.success() {
            return Err(failure(&output));
        }

        let path = path_text
            .as_deref()
            .and_then(|s| s.lines().map(str::trim).rfind(|line| !line.is_empty()))
            .map(PathBuf::from)
            .ok_or_else(|| {
                crate::Error::Media("yt-dlp did not report a downloaded file path".to_string())
            })?;

        let metadata = meta_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|json| parse_download_metadata_line(json, track_ref));

        Ok(DownloadedFile { path, metadata })
    }

    /// Resolves a YouTube or SoundCloud reference into a playable stream,
    /// optionally preferring the fallback format selector (e.g. AAC 140 on
    /// YouTube) when the primary format failed to open.
    pub fn resolve_with_fallback(
        &self,
        track_ref: &TrackRef,
        use_fallback_format: bool,
    ) -> crate::Result<ResolvedTrack> {
        let (url, format) = target_url_and_format_with_fallback(track_ref, use_fallback_format)?;

        let args = [
            "--no-playlist",
            "--no-warnings",
            "-J",
            "--format",
            format,
            &url,
        ];
        let error = match self
            .run_json(&args)
            .and_then(|json| parse_resolved_json(&json))
        {
            Err(err @ crate::Error::YtDlp(_)) if self.binary == tools::YTDLP => err,
            result => return result,
        };
        // It may be this yt-dlp: another copy, if there is one, tells.
        if let Some((command, version)) = tools::spare_command() {
            logging::info(
                "tools",
                &format!("trying the same track with yt-dlp {version}"),
            );
            let spare = self
                .run_command(command, &args, RunOptions::default())
                .and_then(json_output)
                .and_then(|json| parse_resolved_json(&json));
            if spare.is_ok() {
                tools::reject_suspect();
                return spare;
            }
        }
        tools::request_check();
        Err(error)
    }

    /// Finds a new URL for a stream that expired while it plays, trying up to
    /// `attempts` times as long as it is `wanted`.
    pub fn renew(
        &self,
        track_ref: &TrackRef,
        refresh: &StreamRefresh,
        attempts: u32,
        wanted: impl Fn() -> bool,
    ) -> crate::Result<ResolvedTrack> {
        let attempts = attempts.max(1);
        let mut attempt = 1;
        let error = loop {
            if !wanted() {
                break crate::Error::Io(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "no longer wanted",
                ));
            }
            let fallback = use_fallback_format_for_attempt(attempt, attempts);
            let error = match self.resolve_with_fallback(track_ref, fallback) {
                Ok(resolved) => {
                    if let MediaInput::Http(stream) = &resolved.input {
                        refresh.refresh(stream.clone());
                        return Ok(resolved);
                    }
                    // HLS is downloaded whole when it is opened: it cannot expire.
                    crate::Error::Unsupported("the renewed stream has another format")
                }
                Err(err) => err,
            };
            logging::warn(
                "yt-dlp",
                &format!("renewal {attempt}/{attempts} failed: {error}"),
            );
            if attempt == attempts || !error.is_retryable() {
                break error;
            }
            attempt += 1;
            thread::sleep(stream_retry_backoff(attempt));
        };
        refresh.give_up(error.to_string());
        Err(error)
    }

    /// Searches YouTube or SoundCloud and returns the tracks found.
    pub fn search(
        &self,
        source: SourceKind,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<TrackInfo>> {
        let search_query = match source {
            SourceKind::YouTube => format!("ytsearch{limit}:{query}"),
            SourceKind::SoundCloud => format!("scsearch{limit}:{query}"),
            _ => {
                return Err(crate::Error::Unsupported(
                    "yt-dlp search is only supported for YouTube and SoundCloud",
                ));
            }
        };

        let json = self.run_json(&["--flat-playlist", "--no-warnings", "-J", &search_query])?;
        parse_search_json(&json, source)
    }

    /// Standard output of yt-dlp with `args`.
    pub(crate) fn run_json(&self, args: &[&str]) -> crate::Result<String> {
        self.run(args).and_then(json_output)
    }

    /// Runs `yt-dlp`, draining both pipes in reader threads while polling for
    /// completion. `-J` output can exceed the OS pipe buffer, so waiting for
    /// the child before reading its pipes would deadlock.
    fn run(&self, args: &[&str]) -> crate::Result<ProcessOutput> {
        self.run_command(tools::command(&self.binary), args, RunOptions::default())
    }

    fn run_command(
        &self,
        mut cmd: Command,
        args: &[&str],
        options: RunOptions<'_>,
    ) -> crate::Result<ProcessOutput> {
        let RunOptions {
            inherit_stdio,
            cancel,
            written,
        } = options;
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(if inherit_stdio {
                Stdio::inherit()
            } else {
                Stdio::piped()
            })
            .stderr(if inherit_stdio {
                Stdio::inherit()
            } else {
                Stdio::piped()
            });
        let mut child = cmd
            .spawn()
            .map_err(|error| spawn_error(&self.binary, error))?;

        let stdout_reader = if inherit_stdio {
            None
        } else {
            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(crate::Error::Io(io::Error::other(
                    "failed to capture yt-dlp stdout",
                )));
            };
            Some(spawn_reader(stdout))
        };
        let stderr_reader = if inherit_stdio {
            None
        } else {
            let Some(stderr) = child.stderr.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(crate::Error::Io(io::Error::other(
                    "failed to capture yt-dlp stderr",
                )));
            };
            Some(spawn_reader(stderr))
        };

        let mut deadline = Instant::now() + self.timeout;
        let mut next_check = Instant::now() + PROGRESS_CHECK_INTERVAL;
        let mut last_size = 0;

        loop {
            if let Some(written) = written
                && Instant::now() >= next_check
            {
                next_check = Instant::now() + PROGRESS_CHECK_INTERVAL;
                let size = written();
                if size != last_size {
                    last_size = size;
                    deadline = Instant::now() + self.timeout;
                }
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stdout = stdout_reader
                        .map(|r| r.join().unwrap_or_default())
                        .unwrap_or_default();
                    let stderr = stderr_reader
                        .map(|r| r.join().unwrap_or_default())
                        .unwrap_or_default();
                    return Ok(ProcessOutput {
                        status,
                        stdout,
                        stderr,
                    });
                }
                Ok(None) => {
                    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                        let _ = child.kill();
                        let _ = child.wait();
                        drop((stdout_reader, stderr_reader));
                        return Err(crate::Error::Io(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "yt-dlp download cancelled",
                        )));
                    }
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        // Do not join the readers: a grandchild (e.g. the deno
                        // JS runtime) may still hold the pipes open. They end
                        // on their own when the last writer closes.
                        drop((stdout_reader, stderr_reader));
                        let message = format!("yt-dlp timed out after {:?}", self.timeout);
                        return Err(crate::Error::Offline(message));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(reader) = stdout_reader {
                        let _ = reader.join();
                    }
                    if let Some(reader) = stderr_reader {
                        let _ = reader.join();
                    }
                    return Err(crate::Error::Io(error));
                }
            }
        }
    }
}

/// How to run yt-dlp, when it is not just for its output.
#[derive(Clone, Copy, Default)]
struct RunOptions<'a> {
    /// Shows its messages on the terminal.
    inherit_stdio: bool,
    cancel: Option<&'a AtomicBool>,
    /// Bytes written so far: the timeout starts again whenever they change.
    written: Option<&'a dyn Fn() -> u64>,
}

/// Size of the files a download with this `-o` template has written so far.
fn bytes_written(template: &str) -> u64 {
    let base = Path::new(template.trim_end_matches("%(ext)s"));
    let (Some(dir), Some(prefix)) = (base.parent(), base.file_name()) else {
        return 0;
    };
    let prefix = prefix.to_string_lossy();
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&*prefix))
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

fn target_url_and_format(track_ref: &TrackRef) -> crate::Result<(String, &'static str)> {
    target_url_and_format_with_fallback(track_ref, false)
}

fn target_url_and_format_with_fallback(
    track_ref: &TrackRef,
    use_fallback_format: bool,
) -> crate::Result<(String, &'static str)> {
    match track_ref {
        TrackRef::YouTube(id) => Ok((
            format!("https://www.youtube.com/watch?v={id}"),
            if use_fallback_format {
                YOUTUBE_FALLBACK_FORMAT
            } else {
                YOUTUBE_FORMAT
            },
        )),
        TrackRef::SoundCloud(url) => Ok((url.clone(), SOUNDCLOUD_FORMAT)),
        _ => Err(crate::Error::Unsupported(
            "yt-dlp only supports YouTube and SoundCloud tracks",
        )),
    }
}

/// Delay before starting retry `attempt` (`attempt >= 2`) when re-fetching an
/// online stream URL that expired or failed to start.
pub fn stream_retry_backoff(attempt: u32) -> Duration {
    match attempt {
        0 | 1 => Duration::ZERO,
        2 => Duration::from_millis(300),
        3 => Duration::from_millis(800),
        4 => Duration::from_millis(1500),
        _ => Duration::from_millis(2500),
    }
}

/// Returns `true` on later retry attempts so YouTube playback can fall back
/// from Opus 251 to AAC 140 / another progressive HTTP audio stream if the
/// primary format keeps failing with HTTP 403 / expired URL.
pub fn use_fallback_format_for_attempt(attempt: u32, max_attempts: u32) -> bool {
    if attempt <= 1 || max_attempts <= 1 {
        return false;
    }
    if max_attempts >= 4 {
        attempt >= max_attempts.saturating_sub(1)
    } else {
        attempt >= max_attempts
    }
}

fn parse_download_metadata_line(json: &str, fallback_ref: &TrackRef) -> Option<TrackInfo> {
    let root = serde_json::from_str::<Value>(json).ok()?;
    let resolved_ref = track_ref(&root).unwrap_or_else(|_| fallback_ref.clone());
    let title = text(&root, "track")
        .or_else(|| text(&root, "title"))
        .unwrap_or_else(|| match &resolved_ref {
            TrackRef::YouTube(id) => id.clone(),
            TrackRef::SoundCloud(url) | TrackRef::Http(url) => url.clone(),
            TrackRef::Local(p) => p.display().to_string(),
        });
    let mut info = TrackInfo::new(resolved_ref, title);
    fill_metadata(&mut info, &root);
    Some(info)
}

struct ProcessOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Standard output of a successful run, or what went wrong.
fn json_output(output: ProcessOutput) -> crate::Result<String> {
    if !output.status.success() {
        return Err(failure(&output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn failure(output: &ProcessOutput) -> crate::Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    classify_failure(&format!(
        "yt-dlp exited with {}: {}",
        output.status,
        stderr.trim()
    ))
}

/// yt-dlp only explains itself in words.
fn classify_failure(message: &str) -> crate::Error {
    let lower = message.to_ascii_lowercase();
    let mentions = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if mentions(&["requested format is not available"]) {
        crate::Error::YtDlp("no supported audio format for this track".into())
    } else if mentions(&["confirm your age"]) {
        crate::Error::AgeRestricted
    } else if mentions(&["drm protected"]) {
        crate::Error::Protected
    } else if mentions(&[
        "failed to resolve",
        "name or service not known",
        "temporary failure in name resolution",
        "getaddrinfo",
        "network is unreachable",
        "connection refused",
        "timed out",
        "timeout",
    ]) {
        crate::Error::Offline(message.into())
    } else if mentions(&[
        "video unavailable",
        "video is unavailable",
        "private video",
        "this video is not available",
        "members-only",
    ]) {
        crate::Error::Unavailable(message.into())
    } else if mentions(&["http error 429"]) {
        // Too many requests: a different yt-dlp would be refused as well.
        crate::Error::Media(message.into())
    } else {
        crate::Error::YtDlp(message.into())
    }
}

fn spawn_reader<R>(mut reader: R) -> thread::JoinHandle<Vec<u8>>
where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = reader.read_to_end(&mut buffer);
        buffer
    })
}

fn spawn_error(binary: &str, error: io::Error) -> crate::Error {
    let message = if error.kind() == io::ErrorKind::NotFound {
        format!(
            "yt-dlp binary '{binary}' not found (install yt-dlp and make sure it is in PATH): {error}"
        )
    } else {
        format!("failed to run yt-dlp binary '{binary}': {error}")
    };
    crate::Error::NoYtDlp(message)
}

/// Parses the JSON emitted by `yt-dlp -J` for one track.
pub fn parse_resolved_json(json: &str) -> crate::Result<ResolvedTrack> {
    let root = parse_json(json)?;
    if !root.is_object() {
        return Err(crate::Error::Media(
            "yt-dlp JSON is not a track object".to_string(),
        ));
    }

    let selected = select_format(&root)?;
    let track_ref = track_ref(&root)?;
    let fallback_title = match &track_ref {
        TrackRef::YouTube(id) => format!("https://www.youtube.com/watch?v={id}"),
        TrackRef::SoundCloud(url) => url.clone(),
        _ => String::new(),
    };
    let title = text(&root, "track")
        .or_else(|| text(&root, "title"))
        .unwrap_or(fallback_title);
    let mut info = TrackInfo::new(track_ref, title);
    fill_metadata(&mut info, &root);

    let url = text(selected, "url").ok_or_else(|| {
        crate::Error::Media("selected yt-dlp format has no stream URL".to_string())
    })?;
    // Size and container must describe the selected format: the root object
    // only describes it when the root itself was selected.
    let container_hint = text(selected, "ext");
    let mut headers = http_headers(selected);
    if headers.is_empty() {
        headers = http_headers(&root);
    }
    let hls = is_hls(selected);
    let content_length = if hls {
        None
    } else {
        selected.get("filesize").and_then(Value::as_u64)
    };
    let expires_at = extract_expire_timestamp(&url);
    let stream = HttpStream {
        url,
        headers,
        content_length,
        container_hint,
        expires_at,
    };

    Ok(ResolvedTrack {
        info,
        input: if hls {
            MediaInput::Hls(stream)
        } else {
            MediaInput::Http(stream)
        },
    })
}

/// Parses the flat-playlist JSON emitted by `yt-dlp -J --flat-playlist`.
pub fn parse_search_json(json: &str, source: SourceKind) -> crate::Result<Vec<TrackInfo>> {
    if !matches!(source, SourceKind::YouTube | SourceKind::SoundCloud) {
        return Err(crate::Error::Unsupported(
            "yt-dlp search is only supported for YouTube and SoundCloud",
        ));
    }

    let root = parse_json(json)?;
    let Some(entries) = root.get("entries").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut tracks = Vec::with_capacity(entries.len());
    for entry in entries {
        if !entry.is_object() {
            continue;
        }
        let info = match source {
            SourceKind::YouTube => youtube_search_entry(entry),
            SourceKind::SoundCloud => soundcloud_search_entry(entry),
            _ => None,
        };
        if let Some(info) = info {
            tracks.push(info);
        }
    }
    Ok(tracks)
}

/// Extracts the `expire` query parameter from a stream URL as Unix seconds.
pub fn extract_expire_timestamp(url: &str) -> Option<u64> {
    query_param(url, "expire")?.parse::<u64>().ok()
}

fn parse_json(json: &str) -> crate::Result<Value> {
    serde_json::from_str(json)
        .map_err(|error| crate::Error::Media(format!("invalid yt-dlp JSON: {error}")))
}

/// Picks the stream to play: a progressive HTTP audio format if there is one
/// (the root object when `-f` already selected it), otherwise an audio-only
/// HLS rendition.
fn select_format(root: &Value) -> crate::Result<&Value> {
    if is_usable_format(root) {
        return Ok(root);
    }
    let lists: Vec<&[Value]> = ["requested_formats", "formats"]
        .iter()
        .filter_map(|key| root.get(*key).and_then(Value::as_array).map(Vec::as_slice))
        .collect();
    for items in &lists {
        if let Some(best) = select_from_formats(items) {
            return Ok(best);
        }
    }
    if is_usable_hls(root) {
        return Ok(root);
    }
    for items in &lists {
        if let Some(best) = select_hls(items) {
            return Ok(best);
        }
    }
    Err(crate::Error::Media(
        "yt-dlp JSON contains no playable audio format".to_string(),
    ))
}

fn is_usable_hls(format: &Value) -> bool {
    text(format, "url").is_some() && is_hls(format) && is_audio_only(format)
}

/// Best audio-only HLS rendition: AAC first (the fMP4 kind we support), then
/// higher bitrate.
fn select_hls(items: &[Value]) -> Option<&Value> {
    let rank = |f: &Value| {
        let aac = text(f, "acodec").is_some_and(|c| c.starts_with("mp4a"))
            || id_text(f, "format_id").is_some_and(|id| id.contains("aac"));
        (aac, abr(f))
    };
    items.iter().filter(|f| is_usable_hls(f)).max_by(|a, b| {
        let (a, b) = (rank(a), rank(b));
        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
    })
}

fn select_from_formats(items: &[Value]) -> Option<&Value> {
    let mut best: Option<&Value> = None;
    for item in items {
        if !is_usable_format(item) {
            continue;
        }
        if best.is_none_or(|current| is_better_format(item, current)) {
            best = Some(item);
        }
    }
    best
}

fn is_usable_format(format: &Value) -> bool {
    text(format, "url").is_some()
        && !is_hls(format)
        && is_direct_http(format)
        && is_audio_only(format)
}

fn is_hls(format: &Value) -> bool {
    if let Some(protocol) = text(format, "protocol") {
        let protocol = protocol.to_ascii_lowercase();
        if protocol.contains("m3u8") || protocol == "hls" {
            return true;
        }
    }
    text(format, "url").is_some_and(|url| is_m3u8_url(&url))
}

fn is_m3u8_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.to_ascii_lowercase().ends_with(".m3u8")
}

fn is_direct_http(format: &Value) -> bool {
    match text(format, "protocol") {
        Some(protocol) => {
            protocol.eq_ignore_ascii_case("http") || protocol.eq_ignore_ascii_case("https")
        }
        None => text(format, "url")
            .is_some_and(|url| url.starts_with("http://") || url.starts_with("https://")),
    }
}

fn is_audio_only(format: &Value) -> bool {
    let acodec = text(format, "acodec").unwrap_or_default();
    let vcodec = text(format, "vcodec").unwrap_or_default();
    let has_audio = acodec.is_empty() || !acodec.eq_ignore_ascii_case("none");
    let has_no_video = vcodec.is_empty() || vcodec.eq_ignore_ascii_case("none");
    has_audio && has_no_video
}

fn is_better_format(candidate: &Value, current: &Value) -> bool {
    let candidate_priority = format_priority(candidate);
    let current_priority = format_priority(current);
    candidate_priority < current_priority
        || (candidate_priority == current_priority && abr(candidate) > abr(current))
}

fn format_priority(format: &Value) -> u8 {
    match id_text(format, "format_id").as_deref() {
        Some("251") => 0,
        Some("140") => 1,
        _ => 2,
    }
}

fn abr(format: &Value) -> f64 {
    format
        .get("abr")
        .and_then(Value::as_f64)
        .or_else(|| format.get("tbr").and_then(Value::as_f64))
        .unwrap_or(0.0)
}

fn track_ref(root: &Value) -> crate::Result<TrackRef> {
    let webpage = text(root, "webpage_url").or_else(|| text(root, "original_url"));
    let extractor = text(root, "extractor")
        .or_else(|| text(root, "extractor_key"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let webpage_lower = webpage.as_deref().unwrap_or_default().to_ascii_lowercase();

    if webpage_lower.contains("soundcloud.com") || extractor.contains("soundcloud") {
        let url = webpage
            .ok_or_else(|| crate::Error::Media("SoundCloud JSON has no webpage_url".to_string()))?;
        return Ok(TrackRef::soundcloud(&url));
    }

    if let Some(id) = id_text(root, "id").filter(|id| links::is_youtube_id(id)) {
        return Ok(TrackRef::YouTube(id));
    }
    if let Some(id) = webpage.as_deref().and_then(links::youtube_id) {
        return Ok(TrackRef::YouTube(id));
    }

    Err(crate::Error::Media(
        "yt-dlp JSON has no stable track reference".to_string(),
    ))
}

fn youtube_search_entry(entry: &Value) -> Option<TrackInfo> {
    let id = id_text(entry, "id")
        .filter(|id| links::is_youtube_id(id))
        .or_else(|| {
            text(entry, "webpage_url")
                .or_else(|| text(entry, "url"))
                .and_then(|url| links::youtube_id(&url))
        })?;
    let canonical_url = format!("https://www.youtube.com/watch?v={id}");
    let title = text(entry, "track")
        .or_else(|| text(entry, "title"))
        .unwrap_or_else(|| canonical_url.clone());
    let mut info = TrackInfo::new(TrackRef::YouTube(id), title);
    fill_metadata(&mut info, entry);
    Some(info)
}

fn soundcloud_search_entry(entry: &Value) -> Option<TrackInfo> {
    let webpage_url = text(entry, "webpage_url")
        .or_else(|| text(entry, "permalink_url"))
        .or_else(|| text(entry, "url").filter(|url| !is_transient_stream_url(url)))?;
    let title = text(entry, "track")
        .or_else(|| text(entry, "title"))
        .unwrap_or_else(|| webpage_url.clone());
    let mut info = TrackInfo::new(TrackRef::soundcloud(&webpage_url), title);
    fill_metadata(&mut info, entry);
    Some(info)
}

fn fill_metadata(info: &mut TrackInfo, value: &Value) {
    info.artist = artist(value);
    info.album = text(value, "album");
    info.track_number = value
        .get("track_number")
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok());
    info.duration = duration(value);
    info.cover = cover(value);
}

fn artist(value: &Value) -> Option<String> {
    if let Some(artist) = text(value, "artist") {
        return Some(artist);
    }
    if let Some(Value::Array(artists)) = value.get("artists") {
        for artist in artists {
            let name = match artist {
                Value::String(name) => {
                    let name = name.trim();
                    (!name.is_empty()).then(|| name.to_string())
                }
                Value::Object(artist) => artist
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(ToOwned::to_owned),
                _ => None,
            };
            if let Some(name) = name {
                return Some(name);
            }
        }
    }
    text(value, "uploader").or_else(|| text(value, "channel"))
}

fn duration(value: &Value) -> Option<Duration> {
    let seconds = value.get("duration").and_then(Value::as_f64)?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(seconds).ok()
}

fn cover(value: &Value) -> Option<String> {
    if let Some(thumbnail) = text(value, "thumbnail") {
        return Some(thumbnail);
    }

    let thumbnails = value.get("thumbnails").and_then(Value::as_array)?;
    let mut best: Option<(String, u64)> = None;
    for thumbnail in thumbnails {
        let Some(url) = text(thumbnail, "url") else {
            continue;
        };
        let width = thumbnail.get("width").and_then(Value::as_u64).unwrap_or(0);
        let height = thumbnail.get("height").and_then(Value::as_u64).unwrap_or(0);
        let area = width.saturating_mul(height);
        if best
            .as_ref()
            .is_none_or(|(_, best_area)| area >= *best_area)
        {
            best = Some((url, area));
        }
    }
    best.map(|(url, _)| url)
}

fn http_headers(value: &Value) -> Vec<(String, String)> {
    let Some(Value::Object(headers)) = value.get("http_headers") else {
        return Vec::new();
    };
    let mut headers: Vec<(String, String)> = headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .as_str()
                .map(|value| (name.clone(), value.to_string()))
        })
        .collect();
    headers.sort_by(|left, right| left.0.cmp(&right.0));
    headers
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

fn id_text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn is_transient_stream_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or(&lower);
    lower.contains("googlevideo.com")
        || lower.contains("cf-media.sndcdn.com")
        || path.ends_with(".m3u8")
        || path.ends_with(".mp3")
        || path.ends_with(".m4a")
        || path.ends_with(".webm")
        || path.ends_with(".aac")
}

fn query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let (_, query) = url.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    for pair in query.split('&') {
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        if name == key {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use crate::types::GainInfo;

    const YOUTUBE_WITH_OPUS: &str = r#"
    {
      "id": "dQw4w9WgXcQ",
      "title": "Never Gonna Give You Up",
      "track": "Never Gonna Give You Up",
      "artist": "Rick Astley",
      "album": "Whenever You Need Somebody",
      "duration": 213,
      "thumbnail": "https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg",
      "thumbnails": [
        {"url": "https://i.ytimg.com/vi/dQw4w9WgXcQ/default.jpg", "width": 120, "height": 90},
        {"url": "https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg", "width": 1280, "height": 720}
      ],
      "webpage_url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
      "formats": [
        {
          "format_id": "251",
          "ext": "webm",
          "acodec": "opus",
          "vcodec": "none",
          "protocol": "https",
          "abr": 130.5,
          "filesize": 3456789,
          "filesize_approx": 9999999,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100000&foo=1",
          "http_headers": {
            "User-Agent": "Mozilla/5.0",
            "Accept": "*/*"
          }
        },
        {
          "format_id": "140",
          "ext": "m4a",
          "acodec": "mp4a.40.2",
          "vcodec": "none",
          "protocol": "https",
          "abr": 128.0,
          "filesize": 3000000,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100000&foo=2",
          "http_headers": {"User-Agent": "Mozilla/5.0"}
        },
        {
          "format_id": "18",
          "ext": "mp4",
          "acodec": "mp4a.40.2",
          "vcodec": "avc1.42001E",
          "protocol": "https",
          "abr": 96.0,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100000&foo=3"
        }
      ]
    }
    "#;

    const YOUTUBE_WITHOUT_OPUS: &str = r#"
    {
      "id": "aaaaaaaaaaa",
      "title": "Only AAC",
      "duration": 100,
      "webpage_url": "https://www.youtube.com/watch?v=aaaaaaaaaaa",
      "formats": [
        {
          "format_id": "140",
          "ext": "m4a",
          "acodec": "mp4a.40.2",
          "vcodec": "none",
          "protocol": "https",
          "abr": 128.0,
          "filesize": 2000000,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100001"
        },
        {
          "format_id": "18",
          "ext": "mp4",
          "acodec": "mp4a.40.2",
          "vcodec": "avc1.42001E",
          "protocol": "https",
          "abr": 96.0,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100001"
        }
      ]
    }
    "#;

    const SOUNDCLOUD_PROGRESSIVE_AND_HLS: &str = r#"
    {
      "id": "123456",
      "title": "Underground Track",
      "uploader": "Some Artist",
      "duration": 180.5,
      "webpage_url": "https://soundcloud.com/some-artist/underground-track",
      "formats": [
        {
          "format_id": "hls_mp3",
          "ext": "mp3",
          "acodec": "mp3",
          "vcodec": "none",
          "protocol": "m3u8_native",
          "url": "https://cf-media.sndcdn.com/abc/playlist.m3u8"
        },
        {
          "format_id": "http_mp3",
          "ext": "mp3",
          "acodec": "mp3",
          "vcodec": "none",
          "protocol": "https",
          "filesize": 4321000,
          "url": "https://cf-media.sndcdn.com/abc/stream.mp3",
          "http_headers": {"User-Agent": "Mozilla/5.0"}
        }
      ]
    }
    "#;

    const HLS_ONLY: &str = r#"
    {
      "id": "hls-only",
      "title": "HLS Only",
      "webpage_url": "https://soundcloud.com/some-artist/hls-only",
      "url": "https://cf-media.sndcdn.com/abc/playlist.m3u8?foo=1",
      "ext": "mp3",
      "protocol": "m3u8_native",
      "http_headers": {},
      "formats": [
        {
          "format_id": "hls_mp3",
          "ext": "mp3",
          "acodec": "mp3",
          "vcodec": "none",
          "protocol": "m3u8_native",
          "url": "https://cf-media.sndcdn.com/abc/playlist.m3u8"
        }
      ]
    }
    "#;

    const YOUTUBE_SEARCH: &str = r#"
    {
      "_type": "playlist",
      "entries": [
        {
          "_type": "url",
          "id": "dQw4w9WgXcQ",
          "title": "First Result",
          "duration": 213,
          "uploader": "Artist A",
          "thumbnails": [
            {"url": "https://i.ytimg.com/vi/dQw4w9WgXcQ/default.jpg", "width": 120, "height": 90}
          ]
        },
        {
          "_type": "url",
          "id": "aaaaaaaaaaa",
          "webpage_url": "https://www.youtube.com/watch?v=aaaaaaaaaaa",
          "duration": null
        },
        {
          "_type": "url",
          "title": "No identifier"
        }
      ]
    }
    "#;

    const SOUNDCLOUD_SEARCH: &str = r#"
    {
      "_type": "playlist",
      "entries": [
        {
          "id": "1",
          "title": "SC First",
          "webpage_url": "https://soundcloud.com/artist/sc-first",
          "url": "https://api.soundcloud.com/tracks/1",
          "duration": 200.0,
          "uploader": "SC Artist"
        },
        {
          "id": "2",
          "webpage_url": "https://soundcloud.com/artist/no-title",
          "url": "https://api.soundcloud.com/tracks/2"
        },
        {
          "id": "3",
          "title": "Only API URL",
          "url": "https://api.soundcloud.com/tracks/3"
        },
        {
          "id": "4",
          "title": "No Duration",
          "webpage_url": "https://soundcloud.com/artist/no-duration"
        }
      ]
    }
    "#;

    fn http(resolved: &ResolvedTrack) -> &HttpStream {
        match &resolved.input {
            MediaInput::Http(stream) => stream,
            other => panic!("expected a progressive HTTP stream, got {other:?}"),
        }
    }

    #[test]
    fn resolves_youtube_preferring_opus_251() {
        let resolved = parse_resolved_json(YOUTUBE_WITH_OPUS).unwrap();

        assert_eq!(
            resolved.info.track_ref,
            TrackRef::YouTube("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(resolved.info.title, "Never Gonna Give You Up");
        assert_eq!(resolved.info.artist.as_deref(), Some("Rick Astley"));
        assert_eq!(
            resolved.info.album.as_deref(),
            Some("Whenever You Need Somebody")
        );
        assert_eq!(resolved.info.duration, Some(Duration::from_secs(213)));
        assert_eq!(
            resolved.info.cover.as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg")
        );
        assert_eq!(resolved.info.gain, GainInfo::default());

        assert_eq!(http(&resolved).container_hint.as_deref(), Some("webm"));
        assert_eq!(http(&resolved).content_length, Some(3_456_789));
        assert_eq!(http(&resolved).expires_at, Some(1_797_100_000));
        assert_eq!(
            http(&resolved).headers,
            vec![
                ("Accept".to_string(), "*/*".to_string()),
                ("User-Agent".to_string(), "Mozilla/5.0".to_string()),
            ]
        );
        assert!(http(&resolved).url.contains("expire=1797100000"));
    }

    #[test]
    fn falls_back_to_aac_140_without_opus() {
        let resolved = parse_resolved_json(YOUTUBE_WITHOUT_OPUS).unwrap();

        assert_eq!(http(&resolved).container_hint.as_deref(), Some("m4a"));
        assert_eq!(http(&resolved).content_length, Some(2_000_000));
        assert!(http(&resolved).url.contains("foo") || http(&resolved).url.contains("expire"));
        assert_eq!(
            resolved.info.track_ref,
            TrackRef::YouTube("aaaaaaaaaaa".to_string())
        );
    }

    #[test]
    fn soundcloud_prefers_progressive_http_over_hls() {
        let resolved = parse_resolved_json(SOUNDCLOUD_PROGRESSIVE_AND_HLS).unwrap();

        assert_eq!(
            resolved.info.track_ref,
            TrackRef::SoundCloud(
                "https://soundcloud.com/some-artist/underground-track".to_string()
            )
        );
        assert_eq!(
            http(&resolved).url,
            "https://cf-media.sndcdn.com/abc/stream.mp3"
        );
        assert_eq!(http(&resolved).container_hint.as_deref(), Some("mp3"));
        assert_eq!(http(&resolved).content_length, Some(4_321_000));
        assert_eq!(resolved.info.artist.as_deref(), Some("Some Artist"));
        assert_eq!(resolved.info.duration, Some(Duration::from_millis(180_500)));
    }

    #[test]
    fn hls_only_streams_resolve_to_hls_input() {
        let resolved = parse_resolved_json(HLS_ONLY).unwrap();
        assert!(
            matches!(resolved.input, MediaInput::Hls(_)),
            "{:?}",
            resolved.input
        );
    }

    /// Real `yt-dlp -J` output for a SoundCloud track,
    /// reduced to the relevant fields, with tokens removed.
    const SOUNDCLOUD_REAL_HLS: &str = r#"{
  "id": "1411170535",
  "title": "Resonance - Home Bladerunner ( Bladerunner 2049 )",
  "uploader": "Haunuva",
  "duration": 261.247,
  "webpage_url": "https://soundcloud.com/haunu/home-resonance-slowed-blade-runner-2049-song",
  "extractor": "soundcloud",
  "extractor_key": "Soundcloud",
  "format_id": "hls_aac_96k",
  "protocol": "m3u8_native",
  "ext": "m4a",
  "acodec": "mp4a.40.2",
  "vcodec": "none",
  "abr": 96,
  "url": "https://playback.example/TOKEN/aac_96k/98bbb36b-0fa0-4f58-9040-af90b7b09b40/playlist.m3u8?expires=1&Policy=REDACTED",
  "http_headers": {
    "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/153.0.0.0 Safari/537.36",
    "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
    "Accept-Language": "en-us,en;q=0.5",
    "Sec-Fetch-Mode": "navigate"
  },
  "formats": [
    {
      "format_id": "hls_aac_96k",
      "protocol": "m3u8_native",
      "ext": "m4a",
      "acodec": "mp4a.40.2",
      "vcodec": "none",
      "abr": 96,
      "url": "https://playback.example/TOKEN/aac_96k/98bbb36b-0fa0-4f58-9040-af90b7b09b40/playlist.m3u8?expires=1&Policy=REDACTED"
    }
  ]
}"#;

    #[test]
    fn real_soundcloud_track_resolves_to_hls() {
        let resolved = parse_resolved_json(SOUNDCLOUD_REAL_HLS).unwrap();
        assert_eq!(
            resolved.info.track_ref,
            TrackRef::SoundCloud(
                "https://soundcloud.com/haunu/home-resonance-slowed-blade-runner-2049-song".into()
            )
        );
        assert_eq!(resolved.info.artist.as_deref(), Some("Haunuva"));
        let MediaInput::Hls(stream) = &resolved.input else {
            panic!("expected HLS: {:?}", resolved.input)
        };
        assert!(
            stream
                .url
                .ends_with("playlist.m3u8?expires=1&Policy=REDACTED")
        );
        assert_eq!(stream.content_length, None);
        assert_eq!(stream.container_hint.as_deref(), Some("m4a"));
        assert!(stream.headers.iter().any(|(k, _)| k == "User-Agent"));
    }

    #[test]
    fn parses_youtube_search_without_stream_urls() {
        let tracks = parse_search_json(YOUTUBE_SEARCH, SourceKind::YouTube).unwrap();

        assert_eq!(tracks.len(), 2);
        assert_eq!(
            tracks[0].track_ref,
            TrackRef::YouTube("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(tracks[0].title, "First Result");
        assert_eq!(tracks[0].duration, Some(Duration::from_secs(213)));
        assert_eq!(tracks[0].artist.as_deref(), Some("Artist A"));
        assert_eq!(
            tracks[1].title,
            "https://www.youtube.com/watch?v=aaaaaaaaaaa"
        );
        assert_eq!(tracks[1].duration, None);
        for track in &tracks {
            match &track.track_ref {
                TrackRef::YouTube(id) => assert!(!id.contains("googlevideo.com")),
                other => panic!("unexpected track reference: {other:?}"),
            }
        }
    }

    #[test]
    fn parses_soundcloud_search_with_missing_fields() {
        let tracks = parse_search_json(SOUNDCLOUD_SEARCH, SourceKind::SoundCloud).unwrap();

        assert_eq!(tracks.len(), 4);
        assert_eq!(
            tracks[0].track_ref,
            TrackRef::SoundCloud("https://soundcloud.com/artist/sc-first".to_string())
        );
        assert_eq!(tracks[0].duration, Some(Duration::from_secs(200)));
        assert_eq!(tracks[1].title, "https://soundcloud.com/artist/no-title");
        assert_eq!(tracks[1].duration, None);
        assert_eq!(
            tracks[2].track_ref,
            TrackRef::SoundCloud("https://api.soundcloud.com/tracks/3".to_string())
        );
        assert_eq!(tracks[3].duration, None);
        for track in &tracks {
            match &track.track_ref {
                TrackRef::SoundCloud(url) => {
                    assert!(!url.contains("cf-media"));
                    assert!(!url.contains("googlevideo"));
                }
                other => panic!("unexpected track reference: {other:?}"),
            }
            assert!(!track.title.is_empty());
        }
    }

    #[test]
    fn extracts_expire_timestamp() {
        assert_eq!(
            extract_expire_timestamp(
                "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100000&foo=1"
            ),
            Some(1_797_100_000)
        );
        assert_eq!(
            extract_expire_timestamp(
                "https://rr1---sn-abc.googlevideo.com/videoplayback?foo=1&expire=1797100000"
            ),
            Some(1_797_100_000)
        );
        assert_eq!(
            extract_expire_timestamp("https://rr1---sn-abc.googlevideo.com/videoplayback?foo=1"),
            None
        );
        assert_eq!(
            extract_expire_timestamp(
                "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=not-a-number"
            ),
            None
        );
        assert_eq!(
            extract_expire_timestamp(
                "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=999999999999999999999999"
            ),
            None
        );
    }

    #[test]
    fn a_missing_ytdlp_is_reported() {
        let ytdlp = YtDlp {
            binary: "definitely-nonexistent-ytdlp-bin".to_string(),
            ..YtDlp::default()
        };

        let result =
            ytdlp.resolve_with_fallback(&TrackRef::YouTube("dQw4w9WgXcQ".to_string()), false);
        assert!(matches!(result, Err(Error::NoYtDlp(_))));
    }

    #[test]
    fn retry_policy_backoff_fallback_and_classification() {
        assert_eq!(stream_retry_backoff(1), Duration::ZERO);
        assert!(stream_retry_backoff(2) < stream_retry_backoff(3));
        assert!(stream_retry_backoff(3) < stream_retry_backoff(4));
        assert!(stream_retry_backoff(4) < stream_retry_backoff(5));

        // 5 attempts: primary format on 1..=3, fallback on 4..=5.
        assert!(!use_fallback_format_for_attempt(1, 5));
        assert!(!use_fallback_format_for_attempt(2, 5));
        assert!(!use_fallback_format_for_attempt(3, 5));
        assert!(use_fallback_format_for_attempt(4, 5));
        assert!(use_fallback_format_for_attempt(5, 5));
        assert!(!use_fallback_format_for_attempt(1, 1));

        let yt = TrackRef::YouTube("dQw4w9WgXcQ".into());
        assert_eq!(
            target_url_and_format_with_fallback(&yt, false).unwrap().1,
            YOUTUBE_FORMAT
        );
        assert_eq!(
            target_url_and_format_with_fallback(&yt, true).unwrap().1,
            YOUTUBE_FALLBACK_FORMAT
        );
    }

    #[test]
    fn failures_have_a_kind() {
        use crate::Error;
        type Kind = fn(&Error) -> bool;
        let cases: &[(&str, Kind, bool)] = &[
            (
                "ERROR: Signature extraction failed",
                |e| matches!(e, Error::YtDlp(_)),
                true,
            ),
            (
                "ERROR: Requested format is not available",
                |e| matches!(e, Error::YtDlp(_)),
                true,
            ),
            (
                "ERROR: Sign in to confirm your age",
                |e| matches!(e, Error::AgeRestricted),
                false,
            ),
            (
                "ERROR: This track is DRM protected",
                |e| matches!(e, Error::Protected),
                false,
            ),
            (
                "Failed to resolve 'www.youtube.com'",
                |e| matches!(e, Error::Offline(_)),
                true,
            ),
            (
                "ERROR: Video unavailable",
                |e| matches!(e, Error::Unavailable(_)),
                false,
            ),
            (
                "ERROR: This video is unavailable",
                |e| matches!(e, Error::Unavailable(_)),
                false,
            ),
            (
                "ERROR: HTTP Error 429: Too Many Requests",
                |e| matches!(e, Error::Media(_)),
                true,
            ),
        ];
        for (message, kind, retryable) in cases {
            let error = classify_failure(message);
            assert!(kind(&error), "{message}: {error:?}");
            assert_eq!(error.is_retryable(), *retryable, "{message}");
        }
    }

    /// Stands in for yt-dlp: writes the file of `-o` a little at a time.
    #[cfg(unix)]
    fn slow_ytdlp(dir: &Path, chunks: u32) -> YtDlp {
        use std::os::unix::fs::PermissionsExt;
        let script = format!(
            r#"#!/bin/sh
while [ $# -gt 0 ]; do
    case "$1" in
        -o) out="${{2%.*}}.webm" ;;
        after_move:filepath) report="$2" ;;
    esac
    shift
done
i=0
while [ $i -lt {chunks} ]; do printf x >> "$out"; sleep 0.5; i=$((i + 1)); done
echo "$out" > "$report"
[ {chunks} -gt 0 ] || sleep 30
"#
        );
        let program = dir.join("fake-yt-dlp");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        YtDlp {
            binary: program.to_string_lossy().into_owned(),
            timeout: Duration::from_millis(1500),
        }
    }

    #[cfg(unix)]
    #[test]
    fn downloads_only_time_out_when_they_stall() {
        let dir = std::env::temp_dir().join(format!("musicah-stall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let template = dir.join("track.%(ext)s").to_string_lossy().into_owned();
        let track = TrackRef::YouTube("dQw4w9WgXcQ".into());

        let slow = slow_ytdlp(&dir, 6).download(&track, &template, false, false, None);
        assert_eq!(slow.unwrap().path, dir.join("track.webm"));

        let stalled = slow_ytdlp(&dir, 0).download(&track, &template, false, false, None);
        assert!(stalled.unwrap_err().to_string().contains("timed out"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
