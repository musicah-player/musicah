//! Runs `yt-dlp` and reads its JSON: searches, the stream of a track, and
//! offline downloads.

mod parse;
mod process;
pub(crate) mod visitor;

use std::io;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::logging;
use crate::source::{StreamRefresh, http};
use crate::tools;
use crate::types::{MediaInput, SourceKind, TrackInfo, TrackRef};

pub(crate) use parse::{artist, cover, parse_search_json, youtube_entry};

use parse::{parse_download_metadata_line, parse_resolved_json};
use process::{RunOptions, bytes_written, failure, json_output};
use visitor::Visitor;

/// How long an offline download may go without writing anything. There is no
/// limit on the whole download: a long mix on a slow line takes its time.
pub const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Attempts that find no network before giving up on a track. One alone may be
/// chance; more would only delay telling the user.
pub const MAX_OFFLINE_ATTEMPTS: u32 = 2;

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

/// Makes yt-dlp ask YouTube only as the client that answers soonest: there is
/// no JavaScript to run, and the URL works at once. Should YouTube refuse it
/// after the first MiB (see [`visitor`]), [`YtDlp::renew`] takes over.
const YOUTUBE_QUICK_ARGS: &str = "youtube:player_client=visionos;skip=hls,dash,translated_subs";

/// With a visitor number, a single request is enough.
const YOUTUBE_VISITOR_ARGS: &str = "player_skip=webpage,configs,js,initial_data;visitor_data=";

/// How many times two visitor numbers are tried before the usual way.
const QUICK_ROUNDS: usize = 2;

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
    /// everything it says, progress bar included, goes to `stderr`.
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

    /// Resolves a track that should start right now: the quick way first, for
    /// YouTube, then the usual one.
    pub fn resolve_quickly(&self, track_ref: &TrackRef) -> crate::Result<ResolvedTrack> {
        if let TrackRef::YouTube(_) = track_ref {
            match self.resolve_only_quickly(track_ref) {
                // Asking in another way would not help. It may, when YouTube
                // limits us: it does not refuse every way at once.
                Err(
                    error @ (crate::Error::NoYtDlp(_)
                    | crate::Error::Offline(_)
                    | crate::Error::AgeRestricted),
                ) => return Err(error),
                Err(error) => {
                    logging::info("yt-dlp", &format!("the quick way did not work: {error}"));
                }
                resolved => return resolved,
            }
        }
        self.resolve_with_fallback(track_ref, false)
    }

    /// The quick way alone, for a YouTube track that may never be played.
    pub fn resolve_only_quickly(&self, track_ref: &TrackRef) -> crate::Result<ResolvedTrack> {
        for _ in 0..QUICK_ROUNDS {
            let known = visitor::known();
            if known.as_ref().is_some_and(|visitor| visitor.proven) {
                return self.ask_quickly(track_ref, known.as_ref());
            }
            // Two numbers at once: trying them in turn takes too long.
            let attempt = |known: Option<Visitor>, needs_number: bool| {
                let (ytdlp, track_ref) = (self.clone(), track_ref.clone());
                move || match known.or_else(visitor::another) {
                    Some(visitor) => ytdlp.try_number(&track_ref, &visitor),
                    None if needs_number => Ok(None),
                    None => ytdlp.ask_quickly(&track_ref, None).map(Some),
                }
            };
            if let Some(resolved) = first_good([attempt(known, false), attempt(None, true)])? {
                return Ok(resolved);
            }
        }
        Err(crate::Error::YtDlp(
            "YouTube refuses the audio of the quick way".into(),
        ))
    }

    /// `None` if YouTube refuses the audio to this number.
    fn try_number(
        &self,
        track_ref: &TrackRef,
        visitor: &Visitor,
    ) -> crate::Result<Option<ResolvedTrack>> {
        let resolved = self.ask_quickly(track_ref, Some(visitor))?;
        if let MediaInput::Http(stream) = &resolved.input {
            match http::serves_the_end(stream) {
                Some(true) => visitor::prove(&visitor.number),
                Some(false) => {
                    logging::info("yt-dlp", "this visitor number is no good");
                    visitor::forget(&visitor.number);
                    return Ok(None);
                }
                None => {}
            }
        }
        Ok(Some(resolved))
    }

    fn ask_quickly(
        &self,
        track_ref: &TrackRef,
        visitor: Option<&Visitor>,
    ) -> crate::Result<ResolvedTrack> {
        let (url, format) = target_url_and_format(track_ref)?;
        let mut extractor_args = YOUTUBE_QUICK_ARGS.to_owned();
        if let Some(visitor) = visitor {
            extractor_args.push_str(&format!(";{YOUTUBE_VISITOR_ARGS}{}", visitor.number));
        }
        let result = self
            .run_json(&[
                "--no-playlist",
                "--no-warnings",
                "-J",
                "--extractor-args",
                &extractor_args,
                "--format",
                format,
                &url,
            ])
            .and_then(|json| parse_resolved_json(&json));
        if let Err(crate::Error::YtDlp(_) | crate::Error::Media(_) | crate::Error::Limited(_)) =
            result
            && let Some(visitor) = visitor
        {
            visitor::forget(&visitor.number);
        }
        result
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
        audio_refused(track_ref);
        let attempts = attempts.max(1);
        let mut attempt = 1;
        // The buffer goes on only with the same file, so with the same format.
        let mut other_format = false;
        let error = loop {
            if !wanted() {
                break crate::Error::Io(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "no longer wanted",
                ));
            }
            let error = match self.resolve_with_fallback(track_ref, other_format) {
                Ok(resolved) => {
                    if let MediaInput::Http(stream) = &resolved.input
                        && stream
                            .content_length
                            .is_none_or(|len| len == refresh.size())
                    {
                        refresh.refresh(stream.clone());
                        return Ok(resolved);
                    }
                    other_format = !other_format;
                    crate::Error::Media("the renewed stream is another file".into())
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
}

/// Runs all the attempts together and returns the first result, without waiting
/// for the others. An error counts only if no attempt has a result.
fn first_good<T: Send + 'static, const N: usize>(
    attempts: [impl FnOnce() -> crate::Result<Option<T>> + Send + 'static; N],
) -> crate::Result<Option<T>> {
    let (sender, results) = mpsc::channel();
    for attempt in attempts {
        let sender = sender.clone();
        thread::spawn(move || sender.send(attempt()));
    }
    drop(sender);
    let mut failure = None;
    for result in results {
        match result {
            Ok(None) => {}
            Ok(good) => return Ok(good),
            Err(error) => failure = Some(error),
        }
    }
    failure.map_or(Ok(None), Err)
}

/// To be called when the audio of a track is refused: the quick way must not
/// go on with a visitor number that is no good.
pub fn audio_refused(track_ref: &TrackRef) {
    if let TrackRef::YouTube(_) = track_ref {
        visitor::forget_any();
    }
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

#[cfg(test)]
mod tests;
