//! `musicah play`: one track, without the interface.
//!
//! The target is a file, a link or words to search for. The keyboard controls
//! pause, seek and volume; a line with the technical details is kept up to date.

use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::catalog::Catalog;
use crate::config::Config;
use crate::engine::output::CpalOutput;
use crate::engine::{Command, Engine, Event};
use crate::source::StreamRefresh;
use crate::source::tags;
use crate::source::ytdlp::{
    ResolvedTrack, YtDlp, stream_retry_backoff, use_fallback_format_for_attempt,
};
use crate::types::{HttpStream, MediaInput, MediaRequest, TrackInfo, TrackRef};

use super::args::{PlayArgs, Target, classify};
use super::output::{
    RawModeGuard, format_track, print_error, print_status, restore_raw, write_line,
};
use super::{load_config, prepare_tools};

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
    loop {
        if attempt > start_attempt {
            std::thread::sleep(stream_retry_backoff(attempt));
        }
        let fallback = use_fallback_format_for_attempt(attempt, max_attempts);
        match ytdlp.resolve_with_fallback(track_ref, fallback) {
            Ok(resolved) => return Ok((resolved, attempt)),
            Err(err) => {
                if attempt >= max_attempts || !err.is_retryable() {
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
            let catalog = Catalog::new(ytdlp.clone());
            let results = catalog
                .search_songs(config.default_source, &query, 1)
                .map_err(|e| e.to_string())?;
            let first = results
                .into_iter()
                .next()
                .ok_or_else(|| format!("no results for \"{query}\""))?;
            eprintln!("found: {}", format_track(&first));
            resolve(&first.track_ref)
        }
    }
}

pub(super) fn play(args: PlayArgs) -> ExitCode {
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

    let (engine, events) = Engine::spawn(Box::new(CpalOutput::on_device(
        config.audio_device.as_deref(),
    )));
    engine.send(Command::SetVolume(args.volume.unwrap_or(config.volume)));
    let mut normalization = config.normalization;
    normalization.enabled &= args.normalize;
    engine.send(Command::SetNormalization(normalization));
    engine.send(Command::Load {
        id: 0,
        request: Box::new(prepared.request),
        paused: args.paused,
    });
    // Results of background stream renewals.
    let (renewals_tx, renewals) = mpsc::channel::<crate::Result<()>>();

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

    let status_interval = if interactive {
        STATUS_INTERVAL
    } else {
        PLAIN_STATUS_INTERVAL
    };
    let wait = if interactive {
        EVENT_WAIT
    } else {
        PLAIN_STATUS_INTERVAL
    };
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
            Ok(Event::LoadFailed { error, .. }) => {
                if let Some(track_ref) = &prepared.online
                    && attempts_used < max_attempts
                    && error.is_retryable()
                {
                    let next_attempt = attempts_used + 1;
                    write_line(
                        interactive,
                        &format!(
                            "load failed ({error}); retrying ({next_attempt}/{max_attempts})…"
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
                            print_error(&format!(
                                "could not play track after {used} attempts: {err}"
                            ));
                            return ExitCode::FAILURE;
                        }
                    }
                }
                restore_raw(&mut raw, interactive);
                if attempts_used > 1 {
                    print_error(&format!(
                        "could not play track after {attempts_used} attempts: {error}"
                    ));
                } else {
                    print_error(&error);
                }
                return ExitCode::FAILURE;
            }
            Ok(Event::SeekFailed(message)) => {
                write_line(interactive, &format!("cannot move there: {message}"));
            }
            // The CLI plays one track and never preloads.
            Ok(
                Event::Seeked(_)
                | Event::Advanced { .. }
                | Event::PreloadFailed { .. }
                | Event::LoudnessMeasured { .. },
            )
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

/// Renews the stream on its own thread: yt-dlp takes seconds.
fn renew_in_background(
    ytdlp: YtDlp,
    track_ref: TrackRef,
    refresh: StreamRefresh,
    max_attempts: u32,
    done: Sender<crate::Result<()>>,
) {
    std::thread::spawn(move || {
        let renewed = ytdlp.renew(&track_ref, &refresh, max_attempts, || true);
        let _ = done.send(renewed.map(drop));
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
    engine.send(Command::Seek(seek_target(
        status.position,
        seconds,
        status.duration,
    )));
}

fn change_volume(engine: &Engine, delta: i32) {
    let volume = step_volume(engine.status().volume, delta);
    engine.send(Command::SetVolume(volume));
}

/// Seek target inside the track: its last second always plays.
pub(super) fn seek_target(
    position: Duration,
    delta_seconds: i64,
    duration: Option<Duration>,
) -> Duration {
    let target = if delta_seconds >= 0 {
        position.saturating_add(Duration::from_secs(delta_seconds as u64))
    } else {
        position.saturating_sub(Duration::from_secs(delta_seconds.unsigned_abs()))
    };
    duration.map_or(target, |total| {
        target.min(total.saturating_sub(Duration::from_secs(1)))
    })
}

/// Volume step through integer percentages so 100% is exactly `1.0f32`.
pub(super) fn step_volume(volume: f32, delta: i32) -> f32 {
    let percent = (volume * 100.0).round() as i32;
    (percent + delta).clamp(0, 100) as f32 / 100.0
}
