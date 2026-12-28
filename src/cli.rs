//! Minimal interactive command-line player.
//!
//! Usage: `musicah play <file | URL | search words>` (or without `play`).
//! Local files get their tags (and ReplayGain/R128) read; YouTube and
//! SoundCloud URLs and free-text queries are resolved through `yt-dlp`, and
//! an expired stream URL is renewed in the background. While playing, the
//! keyboard controls pause, seek and volume; the technical line is refreshed
//! a few times per second from the public engine status.

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal;

use crate::catalog::Catalog;
use crate::config::{Config, default_config_path, default_data_dir, default_tools_dir};
use crate::tools;
use crate::download;
use crate::engine::output::CpalOutput;
use crate::engine::{Command, Engine, Event, PlaybackState, Status};
use crate::library::Library;
use crate::logo::{self, Logo};
use crate::import::is_explicit;
use crate::source::StreamRefresh;
use crate::source::tags;
use crate::source::ytdlp::{
    ResolvedTrack, YtDlp, is_retryable_stream_error, stream_retry_backoff,
    use_fallback_format_for_attempt, youtube_id_from_url,
};
use crate::types::{HttpStream, MediaInput, MediaRequest, StreamFormat, TrackInfo, TrackRef};

/// Audio file extensions: a target with one of these is a path, not a query.
const AUDIO_EXTENSIONS: [&str; 11] = ["flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wav", "webm", "alac"];
/// Status refresh period in interactive mode (~8 times per second).
const STATUS_INTERVAL: Duration = Duration::from_millis(125);
/// Status refresh period when stdin/stderr are not a terminal.
const PLAIN_STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// How long the event loop waits for an engine event before polling keys.
const EVENT_WAIT: Duration = Duration::from_millis(50);

const USAGE: &str = "\
Usage:
  musicah                                      Launch the interactive TUI
  musicah tui                                  Launch the interactive TUI
  musicah play <file | URL | search words> [options]
  musicah download <URL | search words> [--dir <DIR>]
  musicah <file | URL | search words> [options]
  musicah --info [--logo <NAME>]               Show versions, audio outputs and statistics

Targets:
  a local audio file, a YouTube / YouTube Music / SoundCloud URL (resolved
  with yt-dlp), any other HTTP(S) audio URL, or free text to search
  (YouTube Music by default; configurable via default_source in config.toml)

Options:
  --volume <0..100>  Initial volume percentage (default: config, 85)
  --no-norm          Disable loudness normalization
  --paused           Load the track paused
  --dir <DIR>        Destination folder for `download` (default: config music_dir)
  -h, --help         Show this help
  -V, --version      Show the version

Keys:
  Space / p          Play or pause
  Left / Right       Seek -5 s / +5 s
  Shift+Left / h     Seek -30 s
  Shift+Right / l    Seek +30 s
  + / = / Up         Volume +5%
  - / Down           Volume -5%
  q / Esc / Ctrl+C   Stop and quit";

/// Parsed command line.
#[derive(Debug, PartialEq)]
enum Action {
    Tui,
    Help,
    Version,
    /// Information screen, with a logo other than the configured one.
    Info(Option<&'static Logo>),
    Play(PlayArgs),
    Download(DownloadArgs),
}

#[derive(Debug, PartialEq)]
struct DownloadArgs {
    /// YouTube / SoundCloud URL or search query.
    target: OsString,
    /// Optional destination folder override (defaults to `config.music_dir`).
    dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
struct PlayArgs {
    /// Several words are joined with spaces (a search query).
    target: OsString,
    /// `None`: use the configured volume.
    volume: Option<f32>,
    normalize: bool,
    paused: bool,
}

/// What the command-line target designates.
#[derive(Debug, PartialEq)]
enum Target {
    File(PathBuf),
    /// YouTube or SoundCloud: resolved through yt-dlp.
    Online(TrackRef),
    /// Any other HTTP(S) URL, played directly.
    Url(String),
    Query(String),
}

/// Classifies a target. `exists` is injected so the function stays pure.
fn classify(target: &OsStr, exists: impl Fn(&Path) -> bool) -> Target {
    let text = target.to_string_lossy();
    if is_http_url(&text) {
        let host = host_of(&text);
        if (host == "youtu.be" || host == "youtube.com" || host.ends_with(".youtube.com"))
            && let Some(id) = youtube_id_from_url(&text)
        {
            return Target::Online(TrackRef::YouTube(id));
        }
        if host == "soundcloud.com" || host.ends_with(".soundcloud.com") {
            return Target::Online(TrackRef::soundcloud(&text));
        }
        return Target::Url(text.into_owned());
    }
    let path = PathBuf::from(target);
    let has_audio_extension = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| AUDIO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()));
    if exists(&path) || has_audio_extension || is_explicit(&text) {
        Target::File(path)
    } else {
        Target::Query(text.trim().to_string())
    }
}

/// Lower-case host of an `http(s)://` URL.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    host.split(':').next().unwrap_or(host).to_ascii_lowercase()
}

/// A ready-to-load request, plus the online reference to renew it with.
struct Prepared {
    request: MediaRequest,
    online: Option<TrackRef>,
    /// How many stream resolve attempts were used so far (at least 1 for online tracks).
    attempts_used: u32,
}

/// Resolves an online `track_ref`, retrying transient failures up to
/// `max_attempts` starting from `start_attempt`.
fn resolve_online_with_retries(
    ytdlp: &YtDlp,
    track_ref: &TrackRef,
    start_attempt: u32,
    max_attempts: u32,
    interactive: bool,
) -> Result<(ResolvedTrack, u32), (String, u32)> {
    let max_attempts = max_attempts.max(1);
    let mut attempt = start_attempt.max(1);
    loop {
        if attempt > start_attempt {
            std::thread::sleep(stream_retry_backoff(attempt));
        }
        let fallback = use_fallback_format_for_attempt(attempt, max_attempts);
        match ytdlp.resolve_with_fallback(track_ref, fallback) {
            Ok(resolved) => return Ok((resolved, attempt)),
            Err(err) => {
                let msg = err.to_string();
                if attempt >= max_attempts || !is_retryable_stream_error(&msg) {
                    return Err((msg, attempt));
                }
                let next = attempt + 1;
                write_line(
                    interactive,
                    &format!("resolve failed ({msg}); retrying ({next}/{max_attempts})…"),
                );
                attempt = next;
            }
        }
    }
}

/// Turns the target into a request: reads local tags, resolves online
/// references and searches free text. May take seconds (yt-dlp).
/// Online targets need yt-dlp.
fn prepare_tools(target: &Target, config: &Config) {
    if matches!(target, Target::Online(_) | Target::Query(_)) {
        tools::prepare(default_tools_dir(), config.update_tools);
    }
}

fn prepare(target: Target, config: &Config, ytdlp: &YtDlp) -> Result<Prepared, String> {
    let max_attempts = config.stream_resolve_attempts.max(1);
    let resolve = |track_ref: &TrackRef| -> Result<Prepared, String> {
        match resolve_online_with_retries(ytdlp, track_ref, 1, max_attempts, false) {
            Ok((ResolvedTrack { info, input }, attempts_used)) => {
                let online = Some(info.track_ref.clone());
                Ok(Prepared {
                    request: MediaRequest { info, input },
                    online,
                    attempts_used,
                })
            }
            Err((msg, attempts)) if attempts > 1 => {
                Err(format!("could not resolve track after {attempts} attempts: {msg}"))
            }
            Err((msg, _)) => Err(msg),
        }
    };
    match target {
        Target::File(path) => {
            let info = tags::read_local(&path).unwrap_or_else(|_| {
                // Unreadable tags: the engine reports a missing/invalid file itself.
                let title = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                TrackInfo::new(TrackRef::Local(path.clone()), title)
            });
            Ok(Prepared {
                request: MediaRequest { info, input: MediaInput::File(path) },
                online: None,
                attempts_used: 1,
            })
        }
        Target::Url(url) => {
            let info = TrackInfo::new(TrackRef::Http(url.clone()), url.clone());
            let input = MediaInput::Http(HttpStream {
                url,
                headers: Vec::new(),
                content_length: None,
                container_hint: None,
                expires_at: None,
            });
            Ok(Prepared {
                request: MediaRequest { info, input },
                online: None,
                attempts_used: 1,
            })
        }
        Target::Online(track_ref) => {
            eprintln!("resolving {} …", track_ref.placeholder_title());
            resolve(&track_ref)
        }
        Target::Query(query) => {
            eprintln!("searching {:?} for \"{query}\" …", config.default_source);
            let catalog = Catalog {
                binary: ytdlp.binary.clone(),
                timeout: ytdlp.timeout,
            };
            let results = catalog
                .search_songs(config.default_source, &query, 1)
                .map_err(|e| e.to_string())?;
            let first = results.into_iter().next().ok_or_else(|| format!("no results for \"{query}\""))?;
            eprintln!("found: {}", format_track(&first));
            resolve(&first.track_ref)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CliError {
    MissingTarget,
    UnknownOption(String),
    MissingValue(&'static str),
    InvalidVolume(String),
    UnknownLogo(String),
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CliError::MissingTarget => write!(f, "missing target: expected `musicah play <file | URL | search words>`"),
            CliError::UnknownOption(option) => write!(f, "unknown option `{option}`"),
            CliError::MissingValue(option) => write!(f, "option `{option}` needs a value"),
            CliError::UnknownLogo(name) => {
                let names: Vec<&str> = logo::names().collect();
                write!(f, "unknown logo `{name}`: choose one of {}", names.join(", "))
            }
            CliError::InvalidVolume(value) => {
                write!(f, "invalid volume `{value}`: expected an integer from 0 to 100")
            }
        }
    }
}

impl std::error::Error for CliError {}

/// Entry point used by `main`.
pub fn run() -> ExitCode {
    match parse_args(std::env::args_os()) {
        Ok(Action::Tui) => crate::tui::run(),
        Ok(Action::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Action::Version) => {
            println!("musicah {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(Action::Info(logo)) => crate::info::run(logo),
        Ok(Action::Play(args)) => play(args),
        Ok(Action::Download(args)) => run_download(args),
        Err(err) => {
            eprintln!("error: {err}\n\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args<I, S>(args: I) -> Result<Action, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut args = args.into_iter().map(Into::into);
    let _program = args.next();
    let rest: Vec<OsString> = args.collect();
    let Some(first) = rest.first() else {
        return Ok(Action::Tui);
    };
    match first.to_str() {
        Some("tui") if rest.len() == 1 => Ok(Action::Tui),
        Some("-h" | "--help") => Ok(Action::Help),
        Some("-V" | "--version") => Ok(Action::Version),
        Some("--info") => parse_info(&rest[1..]),
        Some("play") => parse_play(&rest[1..]),
        Some("download") => parse_download(&rest[1..]),
        Some(option) if option.starts_with('-') => Err(CliError::UnknownOption(option.to_owned())),
        _ => parse_play(&rest),
    }
}

fn parse_info(args: &[OsString]) -> Result<Action, CliError> {
    let mut chosen = None;
    let mut args = args.iter().map(|arg| arg.to_string_lossy());
    while let Some(arg) = args.next() {
        match arg.as_ref() {
            "-h" | "--help" => return Ok(Action::Help),
            "--logo" => {
                let name = args.next().ok_or(CliError::MissingValue("--logo"))?;
                chosen = Some(logo::find(&name).ok_or_else(|| CliError::UnknownLogo(name.into_owned()))?);
            }
            other => return Err(CliError::UnknownOption(other.to_owned())),
        }
    }
    Ok(Action::Info(chosen))
}

fn parse_play(args: &[OsString]) -> Result<Action, CliError> {
    let mut target = None;
    let mut volume = None;
    let mut normalize = true;
    let mut paused = false;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Action::Help),
            Some("-V" | "--version") => return Ok(Action::Version),
            Some("--volume") => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err(CliError::MissingValue("--volume"));
                };
                let text = value.to_str().ok_or_else(|| CliError::InvalidVolume(value.to_string_lossy().into_owned()))?;
                let percent = text
                    .parse::<u32>()
                    .map_err(|_| CliError::InvalidVolume(text.to_owned()))?;
                if percent > 100 {
                    return Err(CliError::InvalidVolume(text.to_owned()));
                }
                volume = Some(percent as f32 / 100.0);
            }
            Some("--no-norm") => normalize = false,
            Some("--paused") => paused = true,
            Some("--") => {
                for extra in &args[i + 1..] {
                    set_target(&mut target, extra);
                }
                break;
            }
            Some(option) if option.starts_with('-') => {
                return Err(CliError::UnknownOption(option.to_owned()));
            }
            _ => set_target(&mut target, arg),
        }
        i += 1;
    }
    let target = target.ok_or(CliError::MissingTarget)?;
    Ok(Action::Play(PlayArgs { target, volume, normalize, paused }))
}

fn parse_download(args: &[OsString]) -> Result<Action, CliError> {
    let mut target = None;
    let mut dir = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Action::Help),
            Some("-V" | "--version") => return Ok(Action::Version),
            Some("--dir") => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err(CliError::MissingValue("--dir"));
                };
                dir = Some(PathBuf::from(value));
            }
            Some("--") => {
                for extra in &args[i + 1..] {
                    set_target(&mut target, extra);
                }
                break;
            }
            Some(option) if option.starts_with('-') => {
                return Err(CliError::UnknownOption(option.to_owned()));
            }
            _ => set_target(&mut target, arg),
        }
        i += 1;
    }
    let target = target.ok_or(CliError::MissingTarget)?;
    Ok(Action::Download(DownloadArgs { target, dir }))
}

/// The configuration, warning on the terminal when it cannot be used.
pub(crate) fn load_config() -> Config {
    let (config, error) = Config::load_or_default(&default_config_path());
    if let Some(err) = error {
        eprintln!("warning: cannot read the configuration ({err}); using defaults");
    }
    config
}

fn run_download(args: DownloadArgs) -> ExitCode {
    let config = load_config();
    let dest_dir = match args.dir {
        Some(dir) => expand_cli_tilde(&dir),
        None => config.music_dir.clone(),
    };

    let db_path = default_data_dir().join("library.db");
    let library = match Library::open(&db_path) {
        Ok(lib) => lib,
        Err(err) => {
            eprintln!("error: cannot open library {}: {err}", db_path.display());
            return ExitCode::FAILURE;
        }
    };

    let ytdlp = YtDlp::for_download();
    let target = classify(&args.target, Path::is_file);
    prepare_tools(&target, &config);

    let outcome = match target {
        Target::File(path) => {
            eprintln!("already a local file: {}", path.display());
            return ExitCode::SUCCESS;
        }
        Target::Url(_) => {
            eprintln!("error: only YouTube / YouTube Music and SoundCloud tracks can be downloaded");
            return ExitCode::FAILURE;
        }
        Target::Online(track_ref) => {
            if let Ok(Some(existing_path)) = library.find_downloaded_path(&track_ref) {
                eprintln!("already downloaded: {}", existing_path.display());
                println!("{}", existing_path.display());
                return ExitCode::SUCCESS;
            }
            let existing = library
                .get_track(&track_ref)
                .ok()
                .flatten()
                .map(|tr| tr.info);
            eprintln!("downloading {} …", track_ref.placeholder_title());
            download::download_online_ref(
                &ytdlp,
                &track_ref,
                existing.as_ref(),
                &dest_dir,
                None,
                true,
            )
        }
        Target::Query(query) => {
            eprintln!("searching {:?} for \"{query}\" …", config.default_source);
            let catalog = Catalog::default();
            let results = match catalog.search_songs(config.default_source, &query, 1) {
                Ok(r) => r,
                Err(err) => {
                    print_error(&err);
                    return ExitCode::FAILURE;
                }
            };
            let Some(mut first) = results.into_iter().next() else {
                eprintln!("error: no results for \"{query}\"");
                return ExitCode::FAILURE;
            };
            eprintln!("found: {}", format_track(&first));
            if let Ok(Some(existing_path)) = library.find_downloaded_path(&first.track_ref) {
                eprintln!("already downloaded: {}", existing_path.display());
                println!("{}", existing_path.display());
                return ExitCode::SUCCESS;
            }
            if first.gain.track_lufs.is_none()
                && let Ok(Some(stored)) = library.get_track(&first.track_ref)
            {
                first.gain = stored.info.gain;
            }
            eprintln!("downloading {} …", format_track(&first));
            download::download_track(&ytdlp, &first, &dest_dir, None, true)
        }
    };

    let outcome = match outcome {
        Ok(o) => o,
        Err(err) => {
            print_error(&err);
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = library.upsert_downloaded_track(&outcome.local_info, &outcome.origin) {
        eprintln!("warning: downloaded file but failed to register in library: {err}");
    }
    println!("{}", outcome.path.display());
    ExitCode::SUCCESS
}

fn expand_cli_tilde(path: &Path) -> PathBuf {
    crate::config::expand_tilde(path, crate::config::home_dir().as_deref())
}

/// Adds a positional argument: several words form one search query.
fn set_target(target: &mut Option<OsString>, value: &OsString) {
    match target {
        Some(existing) => {
            existing.push(" ");
            existing.push(value);
        }
        None => *target = Some(value.clone()),
    }
}

fn is_http_url(target: &str) -> bool {
    target.starts_with("http://") || target.starts_with("https://")
}

fn play(args: PlayArgs) -> ExitCode {
    let config = load_config();
    let ytdlp = YtDlp::default();
    let target = classify(&args.target, Path::is_file);
    prepare_tools(&target, &config);
    let prepared = match prepare(target, &config, &ytdlp) {
        Ok(prepared) => prepared,
        Err(err) => {
            print_error(&err);
            return ExitCode::FAILURE;
        }
    };

    let max_attempts = config.stream_resolve_attempts.max(1);
    let mut attempts_used = prepared.attempts_used;

    let (engine, events) = Engine::spawn(Box::new(CpalOutput::on_device(config.audio_device.as_deref())));
    engine.send(Command::SetVolume(args.volume.unwrap_or(config.volume)));
    let mut normalization = config.normalization;
    normalization.enabled &= args.normalize;
    engine.send(Command::SetNormalization(normalization));
    engine.send(Command::Load { id: 0, request: Box::new(prepared.request), paused: args.paused });
    // Results of background stream renewals.
    let (renewals_tx, renewals) = mpsc::channel::<Result<(), String>>();

    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    let mut raw = if interactive {
        match RawModeGuard::enable() {
            Ok(guard) => Some(guard),
            Err(err) => {
                eprintln!("error: cannot enable raw mode: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let status_interval = if interactive { STATUS_INTERVAL } else { PLAIN_STATUS_INTERVAL };
    let wait = if interactive { EVENT_WAIT } else { PLAIN_STATUS_INTERVAL };
    let mut last_status = Instant::now() - status_interval;

    loop {
        if raw.is_some() {
            match poll_key(&engine) {
                Ok(Some(exit)) => {
                    restore_raw(&mut raw, interactive);
                    return exit;
                }
                Ok(None) => {}
                Err(err) => {
                    restore_raw(&mut raw, interactive);
                    eprintln!("error: cannot read the terminal: {err}");
                    return ExitCode::FAILURE;
                }
            }
        }

        match events.recv_timeout(wait) {
            Ok(Event::Loaded { info, .. }) => {
                write_line(interactive, &format_track(&info));
            }
            Ok(Event::Ended) | Ok(Event::Stopped) => {
                restore_raw(&mut raw, interactive);
                return ExitCode::SUCCESS;
            }
            Ok(Event::StreamExpired { refresh, .. }) => match &prepared.online {
                Some(track_ref) => {
                    write_line(interactive, "stream URL expired: renewing…");
                    renew_in_background(
                        ytdlp.clone(),
                        track_ref.clone(),
                        refresh,
                        max_attempts,
                        renewals_tx.clone(),
                    );
                }
                None => refresh.give_up("the stream expired"),
            },
            Ok(Event::Error(message)) => {
                restore_raw(&mut raw, interactive);
                print_error(&message);
                return ExitCode::FAILURE;
            }
            Ok(Event::LoadFailed { message, .. }) => {
                if let Some(track_ref) = &prepared.online
                    && attempts_used < max_attempts
                    && is_retryable_stream_error(&message)
                {
                    let next_attempt = attempts_used + 1;
                    write_line(
                        interactive,
                        &format!(
                            "load failed ({message}); retrying ({next_attempt}/{max_attempts})…"
                        ),
                    );
                    std::thread::sleep(stream_retry_backoff(next_attempt));
                    match resolve_online_with_retries(
                        &ytdlp,
                        track_ref,
                        next_attempt,
                        max_attempts,
                        interactive,
                    ) {
                        Ok((ResolvedTrack { info, input }, used)) => {
                            attempts_used = used;
                            engine.send(Command::Load {
                                id: 0,
                                request: Box::new(MediaRequest { info, input }),
                                paused: args.paused,
                            });
                            continue;
                        }
                        Err((err, used)) => {
                            restore_raw(&mut raw, interactive);
                            print_error(&format!("could not play track after {used} attempts: {err}"));
                            return ExitCode::FAILURE;
                        }
                    }
                }
                restore_raw(&mut raw, interactive);
                if attempts_used > 1 {
                    print_error(&format!("could not play track after {attempts_used} attempts: {message}"));
                } else {
                    print_error(&message);
                }
                return ExitCode::FAILURE;
            }
            Ok(Event::SeekFailed(message)) => {
                write_line(interactive, &format!("cannot move there: {message}"));
            }
            // The CLI plays one track and never preloads.
            Ok(Event::Seeked(_) | Event::Advanced { .. } | Event::PreloadFailed { .. } | Event::LoudnessMeasured { .. })
            | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                restore_raw(&mut raw, interactive);
                return ExitCode::SUCCESS;
            }
        }

        match renewals.try_recv() {
            Ok(Ok(())) => write_line(interactive, "stream renewed"),
            // What is already downloaded still plays.
            Ok(Err(err)) => write_line(interactive, &format!("cannot renew the stream: {err}")),
            Err(_) => {}
        }

        if last_status.elapsed() >= status_interval {
            print_status(&engine.status(), interactive);
            last_status = Instant::now();
        }
    }
}

/// Resolves `track_ref` again (yt-dlp, seconds) off the UI loop and hands the
/// new URL to the engine. HLS inputs are downloaded whole when opened, so only
/// progressive HTTP streams can expire mid-track.
fn renew_in_background(
    ytdlp: YtDlp,
    track_ref: TrackRef,
    refresh: StreamRefresh,
    max_attempts: u32,
    done: Sender<Result<(), String>>,
) {
    std::thread::spawn(move || {
        let attempts = max_attempts.max(1);
        let mut outcome = Err("stream refresh failed".to_string());
        for attempt in 1..=attempts {
            if attempt > 1 {
                std::thread::sleep(stream_retry_backoff(attempt));
            }
            let fallback = use_fallback_format_for_attempt(attempt, attempts);
            match ytdlp.resolve_with_fallback(&track_ref, fallback) {
                Ok(ResolvedTrack { input: MediaInput::Http(stream), .. }) => {
                    refresh.refresh(stream);
                    outcome = Ok(());
                    break;
                }
                Ok(_) => {
                    outcome = Err("the renewed stream is not a progressive HTTP stream".to_string());
                }
                Err(err) => {
                    let msg = err.to_string();
                    let retryable = is_retryable_stream_error(&msg);
                    outcome = Err(msg);
                    if !retryable {
                        break;
                    }
                }
            }
        }
        if let Err(reason) = &outcome {
            refresh.give_up(reason.as_str());
        }
        let _ = done.send(outcome);
    });
}

/// Polls and handles one key press. Returns an exit code when the user quits.
fn poll_key(engine: &Engine) -> io::Result<Option<ExitCode>> {
    while event::poll(Duration::ZERO)? {
        if let TermEvent::Key(key) = event::read()?
            && matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
            && handle_key(engine, key)
        {
            return Ok(Some(ExitCode::SUCCESS));
        }
    }
    Ok(None)
}

fn handle_key(engine: &Engine, key: KeyEvent) -> bool {
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::Char(' ') | KeyCode::Char('p') => engine.send(Command::TogglePause),
        KeyCode::Char('q') | KeyCode::Esc => {
            engine.send(Command::Stop);
            return true;
        }
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            engine.send(Command::Stop);
            return true;
        }
        KeyCode::Left => seek(engine, if shift { -30 } else { -5 }),
        KeyCode::Right => seek(engine, if shift { 30 } else { 5 }),
        KeyCode::Char('h') => seek(engine, -30),
        KeyCode::Char('l') => seek(engine, 30),
        KeyCode::Char('+') | KeyCode::Char('=') | KeyCode::Up => change_volume(engine, 5),
        KeyCode::Char('-') | KeyCode::Down => change_volume(engine, -5),
        _ => {}
    }
    false
}

fn seek(engine: &Engine, seconds: i64) {
    let status = engine.status();
    engine.send(Command::Seek(seek_target(status.position, seconds, status.duration)));
}

fn change_volume(engine: &Engine, delta: i32) {
    let volume = step_volume(engine.status().volume, delta);
    engine.send(Command::SetVolume(volume));
}

/// Seek target inside the track: its last second always plays.
fn seek_target(position: Duration, delta_seconds: i64, duration: Option<Duration>) -> Duration {
    let target = if delta_seconds >= 0 {
        position.saturating_add(Duration::from_secs(delta_seconds as u64))
    } else {
        position.saturating_sub(Duration::from_secs(delta_seconds.unsigned_abs()))
    };
    duration.map_or(target, |total| target.min(total.saturating_sub(Duration::from_secs(1))))
}

/// Volume step through integer percentages so 100% is exactly `1.0f32`.
fn step_volume(volume: f32, delta: i32) -> f32 {
    let percent = (volume * 100.0).round() as i32;
    (percent + delta).clamp(0, 100) as f32 / 100.0
}

fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn format_track(info: &TrackInfo) -> String {
    let mut line = format!("♪ {}", info.title);
    if let Some(artist) = &info.artist {
        line.push_str(" · ");
        line.push_str(artist);
    }
    if let Some(album) = &info.album {
        line.push_str(" · ");
        line.push_str(album);
    }
    printable(&line).replace('\n', " ")
}

fn state_icon(state: PlaybackState) -> &'static str {
    match state {
        PlaybackState::Playing => "▶",
        PlaybackState::Paused => "⏸",
        PlaybackState::Loading => "…",
        PlaybackState::Stopped => "■",
    }
}

fn format_status_line(status: &Status) -> String {
    let format = status.format.as_ref().map_or_else(
        || "unknown".to_string(),
        |format: &StreamFormat| {
            format!(
                "{} {:.1} kHz {}ch",
                format.codec,
                f64::from(format.sample_rate) / 1000.0,
                format.channels
            )
        },
    );
    let duration = status.duration.map_or_else(|| "--:--".to_string(), format_duration);
    let volume = (status.volume * 100.0).round().clamp(0.0, 100.0) as u32;
    // Only an exact unity volume and unity gain skip sample multiplication.
    let gain = if status.volume == 1.0 && status.gain_db == 0.0 {
        "bit-transparent".to_string()
    } else {
        let gain_db = if status.gain_db == 0.0 { 0.0 } else { status.gain_db };
        format!("gain {gain_db:+.1} dB")
    };
    let mut line = format!(
        "{} {} / {} · {} · vol {volume}% · {gain} · {} underrun",
        state_icon(status.state),
        format_duration(status.position),
        duration,
        format,
        status.underruns
    );
    if status.output_errors > 0 {
        let plural = if status.output_errors == 1 { "" } else { "s" };
        line.push_str(&format!(" · {} output error{plural}", status.output_errors));
    }
    line
}

fn print_status(status: &Status, interactive: bool) {
    let line = format_status_line(status);
    if interactive {
        // Carriage return + clear to end of line: one honest updating line.
        eprint!("\r{line}\x1b[K");
    } else {
        eprintln!("{line}");
    }
}

/// Titles and messages from outside must not control the terminal.
fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || *c == '\n').collect()
}

fn print_error(error: &impl std::fmt::Display) {
    eprintln!("error: {}", printable(&error.to_string()));
}

fn write_line(interactive: bool, text: &str) {
    let text = printable(text);
    if interactive {
        // Raw mode disables the usual newline -> carriage return mapping.
        eprint!("\r{text}\r\n");
    } else {
        eprintln!("{text}");
    }
}

fn restore_raw(raw: &mut Option<RawModeGuard>, interactive: bool) {
    if let Some(guard) = raw.as_mut() {
        guard.restore();
    }
    if interactive {
        eprintln!();
    }
}

/// Restores the terminal even when the player exits through a panic.
struct RawModeGuard {
    active: bool,
}

impl RawModeGuard {
    fn enable() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(RawModeGuard { active: true })
    }

    fn restore(&mut self) {
        if self.active {
            let _ = terminal::disable_raw_mode();
            self.active = false;
        }
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Action, CliError> {
        parse_args(args.iter().copied())
    }

    fn play_args(args: &[&str]) -> PlayArgs {
        match parse(args).expect("arguments should parse") {
            Action::Play(play) => play,
            other => panic!("expected Play, got {other:?}"),
        }
    }

    fn status(
        state: PlaybackState,
        position: u64,
        duration: Option<u64>,
        volume: f32,
        gain_db: f32,
    ) -> Status {
        Status {
            state,
            track: None,
            format: Some(StreamFormat {
                codec: "opus".to_string(),
                sample_rate: 48_000,
                channels: 2,
                bits_per_sample: None,
            }),
            position: Duration::from_secs(position),
            duration: duration.map(Duration::from_secs),
            volume,
            gain_db,
            underruns: 0,
            output_errors: 0,
        }
    }

    #[test]
    fn parses_play_subcommand() {
        let play = play_args(&["musicah", "play", "song.flac"]);
        assert_eq!(play.target, OsString::from("song.flac"));
        assert_eq!(play.volume, None);
        assert!(play.normalize);
        assert!(!play.paused);
    }

    #[test]
    fn parses_download_subcommand() {
        let dl = match parse(&[
            "musicah",
            "download",
            "--dir",
            "/tmp/out",
            "Deftones",
            "Change",
        ])
        .expect("download args should parse")
        {
            Action::Download(d) => d,
            other => panic!("expected Download, got {other:?}"),
        };
        assert_eq!(dl.target, OsString::from("Deftones Change"));
        assert_eq!(dl.dir, Some(PathBuf::from("/tmp/out")));

        assert_eq!(parse(&["musicah", "download"]), Err(CliError::MissingTarget));
        assert_eq!(
            parse(&["musicah", "download", "--dir"]),
            Err(CliError::MissingValue("--dir"))
        );
        assert_eq!(
            parse(&["musicah", "download", "--help"]),
            Ok(Action::Help)
        );
    }

    #[test]
    fn parses_shorthand() {
        let play = play_args(&["musicah", "song.flac"]);
        assert_eq!(play.target, OsString::from("song.flac"));
        assert_eq!(play.volume, None);
        assert!(play.normalize);
        assert!(!play.paused);
    }

    #[test]
    fn parses_flags() {
        let play = play_args(&["musicah", "play", "--volume", "75", "--no-norm", "--paused", "song.flac"]);
        assert_eq!(play.target, OsString::from("song.flac"));
        assert_eq!(play.volume, Some(0.75));
        assert!(!play.normalize);
        assert!(play.paused);
    }

    fn classify_str(target: &str, exists: bool) -> Target {
        classify(OsStr::new(target), |_| exists)
    }

    #[test]
    fn classifies_targets() {
        use Target::*;
        let yt = |id: &str| Online(TrackRef::YouTube(id.to_string()));
        assert_eq!(classify_str("https://www.youtube.com/watch?v=hzRltUL5M3k&list=x", false), yt("hzRltUL5M3k"));
        assert_eq!(classify_str("https://music.youtube.com/watch?v=hzRltUL5M3k", false), yt("hzRltUL5M3k"));
        assert_eq!(classify_str("https://youtu.be/hzRltUL5M3k?si=abc", false), yt("hzRltUL5M3k"));
        assert_eq!(
            classify_str("https://soundcloud.com/artist/track/?si=abc&utm_source=x", false),
            Online(TrackRef::SoundCloud("https://soundcloud.com/artist/track".to_string()))
        );
        assert_eq!(classify_str("https://example.com/a.opus", false), Url("https://example.com/a.opus".to_string()));
        // A YouTube URL without a video id (e.g. a channel) is a plain URL.
        assert_eq!(classify_str("https://www.youtube.com/@band", false), Url("https://www.youtube.com/@band".to_string()));
        // Hosts are matched exactly, not by substring.
        assert_eq!(classify_str("https://notyoutube.com/watch?v=hzRltUL5M3k", false), Url("https://notyoutube.com/watch?v=hzRltUL5M3k".to_string()));
        assert_eq!(classify_str("song.flac", false), File(PathBuf::from("song.flac")));
        assert_eq!(classify_str("./track", false), File(PathBuf::from("./track")));
        assert_eq!(classify_str("Music/track", true), File(PathBuf::from("Music/track")));
        assert_eq!(classify_str("AC/DC Thunderstruck", false), Query("AC/DC Thunderstruck".to_string()));
        assert_eq!(classify_str("Change", true), File(PathBuf::from("Change")), "existing file without extension");
        assert_eq!(classify_str("Deftones Change", false), Query("Deftones Change".to_string()));
    }

    #[test]
    fn several_words_form_one_query() {
        let play = play_args(&["musicah", "play", "Deftones", "Change", "--no-norm"]);
        assert_eq!(play.target, OsString::from("Deftones Change"));
        assert!(!play.normalize);
    }

    #[test]
    fn info_takes_a_logo() {
        assert_eq!(parse(&["musicah", "--info"]), Ok(Action::Info(None)));
        assert_eq!(parse(&["musicah", "--info", "--logo", "soft"]), Ok(Action::Info(logo::find("soft"))));
        assert_eq!(parse(&["musicah", "--info", "--logo"]), Err(CliError::MissingValue("--logo")));
        assert_eq!(parse(&["musicah", "--info", "--logo", "x"]), Err(CliError::UnknownLogo("x".into())));
        assert_eq!(parse(&["musicah", "--info", "x"]), Err(CliError::UnknownOption("x".into())));
    }

    #[test]
    fn help_and_version() {
        assert_eq!(parse(&["musicah", "--help"]), Ok(Action::Help));
        assert_eq!(parse(&["musicah", "-h"]), Ok(Action::Help));
        assert_eq!(parse(&["musicah", "play", "--help"]), Ok(Action::Help));
        assert_eq!(parse(&["musicah", "--version"]), Ok(Action::Version));
        assert_eq!(parse(&["musicah", "-V"]), Ok(Action::Version));
        assert_eq!(parse(&["musicah", "play", "--version"]), Ok(Action::Version));
        assert_eq!(parse(&["musicah"]), Ok(Action::Tui));
        assert_eq!(parse(&["musicah", "tui"]), Ok(Action::Tui));
    }

    #[test]
    fn rejects_invalid_volume() {
        assert_eq!(
            parse(&["musicah", "play", "--volume", "150", "song.flac"]),
            Err(CliError::InvalidVolume("150".to_string()))
        );
        assert_eq!(
            parse(&["musicah", "play", "--volume", "abc", "song.flac"]),
            Err(CliError::InvalidVolume("abc".to_string()))
        );
        assert_eq!(
            parse(&["musicah", "play", "--volume"]),
            Err(CliError::MissingValue("--volume"))
        );
    }

    #[test]
    fn rejects_bad_arguments() {
        assert_eq!(parse(&["musicah", "play"]), Err(CliError::MissingTarget));
        assert_eq!(
            parse(&["musicah", "play", "--unknown", "song.flac"]),
            Err(CliError::UnknownOption("--unknown".to_string()))
        );
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(Duration::ZERO), "00:00");
        assert_eq!(format_duration(Duration::from_secs(83)), "01:23");
        assert_eq!(format_duration(Duration::from_secs(299)), "04:59");
        assert_eq!(format_duration(Duration::from_secs(3661)), "1:01:01");
    }

    #[test]
    fn formats_the_status_line() {
        let line = format_status_line(&status(PlaybackState::Playing, 83, Some(299), 0.85, -3.2));
        assert_eq!(line, "▶ 01:23 / 04:59 · opus 48.0 kHz 2ch · vol 85% · gain -3.2 dB · 0 underrun");
    }

    #[test]
    fn status_is_bit_transparent_only_at_exact_unity() {
        let line = format_status_line(&status(PlaybackState::Playing, 0, Some(299), 1.0, 0.0));
        assert!(line.contains("bit-transparent"));
        assert!(!line.contains("gain +0.0 dB"));

        let attenuated = format_status_line(&status(PlaybackState::Playing, 0, Some(299), 1.0, -3.2));
        assert!(!attenuated.contains("bit-transparent"));
        assert!(attenuated.contains("gain -3.2 dB"));

        let volume_below_unity =
            format_status_line(&status(PlaybackState::Playing, 0, Some(299), 0.5, 0.0));
        assert!(!volume_below_unity.contains("bit-transparent"));
        assert!(volume_below_unity.contains("gain +0.0 dB"));

        let nearly_unity =
            format_status_line(&status(PlaybackState::Playing, 0, Some(299), 0.999_999_94, 0.0));
        assert!(!nearly_unity.contains("bit-transparent"));
    }

    #[test]
    fn status_shows_output_errors() {
        let mut st = status(PlaybackState::Playing, 0, Some(299), 0.85, 0.0);
        st.output_errors = 2;
        assert!(format_status_line(&st).contains("2 output errors"));
    }

    #[test]
    fn status_handles_unknown_duration() {
        let line = format_status_line(&status(PlaybackState::Paused, 5, None, 0.85, 0.0));
        assert!(line.starts_with("⏸ 00:05 / --:--"));
    }

    #[test]
    fn titles_do_not_control_the_terminal() {
        let title = "\u{1b}]0;owned\u{7}\u{1b}[31mSong\nname";
        let info = TrackInfo::new(TrackRef::YouTube("dQw4w9WgXcQ".into()), title);
        assert_eq!(format_track(&info), "♪ ]0;owned[31mSong name");
    }

    #[test]
    fn seeks_are_clamped() {
        let duration = Some(Duration::from_secs(60));
        assert_eq!(seek_target(Duration::from_secs(10), -30, duration), Duration::ZERO);
        assert_eq!(seek_target(Duration::from_secs(50), 30, duration), Duration::from_secs(59));
        assert_eq!(seek_target(Duration::from_secs(10), 5, duration), Duration::from_secs(15));
        assert_eq!(seek_target(Duration::from_secs(50), 30, None), Duration::from_secs(80));
    }

    #[test]
    fn volume_steps_stay_on_integer_percentages() {
        assert_eq!(step_volume(1.0, 5), 1.0);
        assert_eq!(step_volume(0.85, 5), 0.9);
        assert_eq!(step_volume(0.85, -5), 0.8);
        assert_eq!(step_volume(0.0, -5), 0.0);
        assert_eq!(step_volume(0.97, 5), 1.0);
    }
}
