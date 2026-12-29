//! `musicah play`: one track, without the interface.
//!
//! The target is a file, a link or words to search for. The keyboard controls
//! pause, seek and volume; a line with the technical details is kept up to date.

use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::config::Config;
use crate::engine::output::CpalOutput;
use crate::engine::{Command, Engine, Event};
use crate::logging;
use crate::source::StreamRefresh;
use crate::source::tags;
use crate::source::ytdlp::{
    MAX_OFFLINE_ATTEMPTS, ResolvedTrack, YtDlp, audio_refused, stream_retry_backoff,
    use_fallback_format_for_attempt,
};
use crate::types::{HttpStream, MediaInput, MediaRequest, TrackInfo, TrackRef};

use super::args::{PlayArgs, Target, classify};
use super::output::{RawModeGuard, format_track, print_error, print_status, write_line};
use super::{first_result, load_config, prepare_tools};

/// Status refresh period in interactive mode (~8 times per second).
const STATUS_INTERVAL: Duration = Duration::from_millis(125);

/// Status refresh period when stdin/stderr are not a terminal.
const PLAIN_STATUS_INTERVAL: Duration = Duration::from_secs(1);

/// How long the event loop waits for an engine event before polling keys.
const EVENT_WAIT: Duration = Duration::from_millis(50);

/// A ready-to-load request, plus the online reference to renew it with.
pub(super) struct Prepared {
    pub(super) request: MediaRequest,
    pub(super) online: Option<TrackRef>,
    /// How many stream resolve attempts were used so far (at least 1 for online tracks).
    pub(super) attempts_used: u32,
}

/// Resolves an online `track_ref`, retrying transient failures up to
/// `max_attempts` starting from `start_attempt`.
fn resolve_online_with_retries(
    ytdlp: &YtDlp,
    track_ref: &TrackRef,
    start_attempt: u32,
    max_attempts: u32,
    interactive: bool,
) -> Result<(ResolvedTrack, u32), (crate::Error, u32)> {
    let max_attempts = max_attempts.max(1);
    let mut attempt = start_attempt.max(1);
    let mut offline = 0;
    loop {
        std::thread::sleep(stream_retry_backoff(attempt));
        let fallback = use_fallback_format_for_attempt(attempt, max_attempts);
        let resolved = if attempt == 1 {
            ytdlp.resolve_quickly(track_ref)
        } else {
            ytdlp.resolve_with_fallback(track_ref, fallback)
        };
        match resolved {
            Ok(resolved) => return Ok((resolved, attempt)),
            Err(err) => {
                offline += u32::from(matches!(err, crate::Error::Offline(_)));
                if attempt >= max_attempts || offline >= MAX_OFFLINE_ATTEMPTS || !err.is_retryable()
                {
                    return Err((err, attempt));
                }
                let next = attempt + 1;
                write_line(
                    interactive,
                    &format!("resolve failed ({err}); retrying ({next}/{max_attempts})…"),
                );
                attempt = next;
            }
        }
    }
}

/// Turns the target into a request: reads local tags, resolves online
/// references and searches free text. May take seconds (yt-dlp).
pub(super) fn prepare(target: Target, config: &Config, ytdlp: &YtDlp) -> Result<Prepared, String> {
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
            Err((err, attempts)) if attempts > 1 => Err(format!(
                "could not resolve track after {attempts} attempts: {err}"
            )),
            Err((err, _)) => Err(err.to_string()),
        }
    };
    match target {
        Target::File(path) => {
            let info = tags::read_local(&path).unwrap_or_else(|_| {
                // Unreadable tags: the engine reports a missing/invalid file itself.
                let title = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                TrackInfo::new(TrackRef::Local(path.clone()), title)
            });
            Ok(Prepared {
                request: MediaRequest {
                    info,
                    input: MediaInput::File(path),
                },
                online: None,
                attempts_used: 1,
            })
        }
        Target::Url(url) => {
            let info = TrackInfo::new(TrackRef::Http(url.clone()), url.clone());
            let input = MediaInput::Http(HttpStream::new(url));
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
            let first = first_result(config, ytdlp, &query)?;
            resolve(&first.track_ref)
        }
    }
}

pub(super) fn play(args: PlayArgs) -> ExitCode {
    let _ = logging::init();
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

    let Prepared {
        request,
        online,
        attempts_used,
    } = prepared;
    let online = online.map(|track_ref| Online {
        ytdlp,
        track_ref,
        attempts_used,
        max_attempts: config.stream_resolve_attempts.max(1),
    });

    let (engine, events) = Engine::spawn(Box::new(CpalOutput::on_device(
        config.audio_device.as_deref(),
    )));
    engine.send(Command::SetVolume(args.volume.unwrap_or(config.volume)));
    let mut normalization = config.normalization;
    normalization.enabled &= args.normalize;
    engine.send(Command::SetNormalization(normalization));
    engine.send(Command::Load {
        id: 0,
        request: Box::new(request),
        paused: args.paused,
    });

    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    let raw = match interactive.then(RawModeGuard::enable).transpose() {
        Ok(raw) => raw,
        Err(err) => {
            eprintln!("error: cannot enable raw mode: {err}");
            return ExitCode::FAILURE;
        }
    };
    let result = follow(&engine, &events, online, args.paused, interactive);
    drop(raw);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            print_error(&message);
            ExitCode::FAILURE
        }
    }
}

/// The online track being played, to renew its stream or to try again.
struct Online {
    ytdlp: YtDlp,
    track_ref: TrackRef,
    attempts_used: u32,
    max_attempts: u32,
}

/// Follows the track until it ends or the user quits.
fn follow(
    engine: &Engine,
    events: &Receiver<Event>,
    mut online: Option<Online>,
    paused: bool,
    interactive: bool,
) -> Result<(), String> {
    let (status_interval, wait) = if interactive {
        (STATUS_INTERVAL, EVENT_WAIT)
    } else {
        (PLAIN_STATUS_INTERVAL, PLAIN_STATUS_INTERVAL)
    };
    // Results of background stream renewals.
    let (renewals_tx, renewals) = mpsc::channel::<crate::Result<()>>();
    let mut last_status = Instant::now() - status_interval;

    loop {
        if interactive
            && poll_key(engine).map_err(|err| format!("cannot read the terminal: {err}"))?
        {
            return Ok(());
        }

        match events.recv_timeout(wait) {
            Ok(Event::Loaded { playing, .. }) => {
                write_line(interactive, &format_track(&playing.info));
            }
            Ok(Event::Ended | Event::Stopped) => return Ok(()),
            Ok(Event::StreamExpired { refresh, .. }) => match &online {
                Some(online) => {
                    write_line(interactive, "stream URL expired: renewing…");
                    renew_in_background(online, refresh, renewals_tx.clone());
                }
                None => refresh.give_up("the stream expired"),
            },
            Ok(Event::Error(message)) => return Err(message),
            Ok(Event::LoadFailed { error, .. }) => {
                let request = resolve_again(online.as_mut(), &error, interactive)?;
                engine.send(Command::Load {
                    id: 0,
                    request: Box::new(request),
                    paused,
                });
            }
            Ok(Event::SeekFailed(message)) => {
                write_line(interactive, &format!("cannot move there: {message}"));
            }
            // The CLI plays one track and never preloads.
            Ok(
                Event::Seeked(_)
                | Event::Advanced(_)
                | Event::PreloadFailed { .. }
                | Event::LoudnessMeasured { .. },
            )
            | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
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

/// After a failed start: a fresh stream, or the reason to give up.
fn resolve_again(
    online: Option<&mut Online>,
    error: &crate::Error,
    interactive: bool,
) -> Result<MediaRequest, String> {
    let Some(online) = online else {
        return Err(error.to_string());
    };
    let (used, max) = (online.attempts_used, online.max_attempts);
    if used >= max || !error.is_retryable() {
        return Err(if used > 1 {
            format!("could not play track after {used} attempts: {error}")
        } else {
            error.to_string()
        });
    }
    if let crate::Error::StreamExpired = error {
        audio_refused(&online.track_ref);
    }
    let next = used + 1;
    write_line(
        interactive,
        &format!("load failed ({error}); retrying ({next}/{max})…"),
    );
    match resolve_online_with_retries(&online.ytdlp, &online.track_ref, next, max, interactive) {
        Ok((ResolvedTrack { info, input }, used)) => {
            online.attempts_used = used;
            Ok(MediaRequest { info, input })
        }
        Err((err, used)) => Err(format!("could not play track after {used} attempts: {err}")),
    }
}

/// Renews the stream on its own thread: yt-dlp takes seconds.
fn renew_in_background(online: &Online, refresh: StreamRefresh, done: Sender<crate::Result<()>>) {
    let (ytdlp, track_ref) = (online.ytdlp.clone(), online.track_ref.clone());
    let max_attempts = online.max_attempts;
    std::thread::spawn(move || {
        let renewed = ytdlp.renew(&track_ref, &refresh, max_attempts, || true);
        let _ = done.send(renewed.map(drop));
    });
}

/// Handles the keys pressed so far. Returns `true` when the user quits.
fn poll_key(engine: &Engine) -> io::Result<bool> {
    while event::poll(Duration::ZERO)? {
        if let TermEvent::Key(key) = event::read()?
            && matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
            && handle_key(engine, key)
        {
            return Ok(true);
        }
    }
    Ok(false)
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
        KeyCode::Left => engine.seek_by(if shift { -30 } else { -5 }),
        KeyCode::Right => engine.seek_by(if shift { 30 } else { 5 }),
        KeyCode::Char('h') => engine.seek_by(-30),
        KeyCode::Char('l') => engine.seek_by(30),
        KeyCode::Char('+') | KeyCode::Char('=') | KeyCode::Up => engine.step_volume(5),
        KeyCode::Char('-') | KeyCode::Down => engine.step_volume(-5),
        _ => {}
    }
    false
}
