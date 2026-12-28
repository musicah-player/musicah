//! Starting tracks, seeking and volume, for the keys and the media controls.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::Error;
use crate::engine::{Command, Engine, PlaybackState};
use crate::i18n;
use crate::library::Library;
use crate::logging;
use crate::types::{TrackInfo, TrackRef};

use super::FAILURE_TOAST_DURATION;
use super::play_control::{FailureOutcome, MAX_SKIPPED_FAILURES, PlayControl};
use super::state::AppState;
use super::worker::{Job, Worker};

pub(super) fn start_track(
    library: &Library,
    worker: &Worker,
    state: &mut AppState,
    play_ctrl: &mut PlayControl,
    mut track: TrackInfo,
) {
    let t = i18n::text(state.language);
    state.resume = None;
    let local_override = resolve_local_override(library, state, &mut track);
    attach_stored_gain(library, &mut track, local_override.as_deref());
    let title = track.title.clone();
    let generation = play_ctrl.begin(track.clone(), local_override.clone());
    worker.set_play_generation(generation);
    state.starting_message = Some(format!("{}: {title}…", t.busy_loading));
    worker.send(Job::ResolveAndPlay {
        generation,
        track,
        local_override,
        force_refresh: false,
        use_fallback_format: false,
    });
}

/// Space: pauses or resumes; with nothing loaded, plays the current queue
/// entry (from where the previous session left it) or the first one.
pub(super) fn toggle_play(
    engine: &Engine,
    library: &Library,
    worker: &Worker,
    state: &mut AppState,
    play_ctrl: &mut PlayControl,
) {
    if engine.status().state != PlaybackState::Stopped || play_ctrl.pending.is_some() {
        engine.send(Command::TogglePause);
        return;
    }
    let (track, start_at) = match state.queue.current().cloned() {
        Some(track) => (track, state.resume.filter(|position| !position.is_zero())),
        None => {
            let next = state.queue.next_manual().cloned();
            match next.or_else(|| state.queue.select(0).cloned()) {
                Some(track) => (track, None),
                None => return,
            }
        }
    };
    start_track(library, worker, state, play_ctrl, track);
    play_ctrl.start_at = start_at;
}

/// Reports a failed start: announces the next attempt, or gives up on the
/// track and moves on to the one after it.
pub(super) fn apply_failure_outcome(
    outcome: FailureOutcome,
    library: &Library,
    worker: &Worker,
    state: &mut AppState,
    play_ctrl: &mut PlayControl,
) {
    let t = i18n::text(state.language);
    match outcome {
        FailureOutcome::ScheduledRetry {
            attempt,
            max_attempts,
            title,
            error,
        } => {
            logging::warn(
                "playback",
                &format!("retrying \"{title}\" (attempt {attempt}/{max_attempts}) after: {error}"),
            );
            state.starting_message = Some(format!(
                "{} ({attempt}/{max_attempts}): {title}…",
                t.busy_retrying
            ));
        }
        FailureOutcome::Exhausted {
            attempts,
            title,
            error,
        } => {
            logging::error(
                "playback",
                &format!("failed to play \"{title}\" after {attempts} attempt(s): {error}"),
            );
            state.starting_message = None;
            state.resume = play_ctrl.start_at.take();
            play_ctrl.failures += 1;
            let (reason, skippable) = failure_reason(&error, t);
            let may_skip =
                skippable && play_ctrl.failures < MAX_SKIPPED_FAILURES.min(state.queue.len());
            let next = if may_skip {
                state.queue.next_manual().cloned()
            } else {
                None
            };
            let toast = if next.is_some() {
                format!("\"{title}\": {reason}, {}", t.fail_skipping)
            } else {
                format!("\"{title}\": {reason}")
            };
            match next {
                Some(next) => start_track(library, worker, state, play_ctrl, next),
                None => play_ctrl.failures = 0,
            }
            state.set_toast_for(toast, FAILURE_TOAST_DURATION);
        }
    }
}

/// Why a track could not be played, in words the user can act on, and whether
/// the next one is worth trying.
fn failure_reason(error: &Error, t: &i18n::Text) -> (String, bool) {
    match error {
        // Something on this computer: the error says what, skipping won't help.
        Error::Output(_) | Error::NoYtDlp(_) => (error.to_string(), false),
        // The next track would fail as well.
        Error::Offline(_) => (t.fail_offline.into(), false),
        Error::AgeRestricted => (t.fail_age.into(), true),
        Error::Protected => (t.fail_protected.into(), true),
        Error::Unavailable(_) => (t.fail_unavailable.into(), true),
        _ => (t.fail_generic.into(), true),
    }
}

/// The downloaded file of an online track, if it is still there: it plays
/// instead of the stream.
pub(super) fn resolve_local_override(
    library: &Library,
    state: &mut AppState,
    track: &mut TrackInfo,
) -> Option<PathBuf> {
    if matches!(track.track_ref, TrackRef::Local(_)) {
        return None;
    }
    if let Some(cached) = state.downloaded_refs.get(&track.track_ref) {
        if cached.is_file() {
            return Some(cached.clone());
        }
        state.downloaded_refs.remove(&track.track_ref);
    }
    if let Ok(Some(path)) = library.find_downloaded_path(&track.track_ref) {
        state
            .downloaded_refs
            .insert(track.track_ref.clone(), path.clone());
        return Some(path);
    }
    None
}

/// Attaches the loudness stored in the library (tags or a previous
/// measurement) to a track that carries none, also checking a downloaded local
/// copy if one is being played transparently.
pub(super) fn attach_stored_gain(
    library: &Library,
    track: &mut TrackInfo,
    local_override: Option<&Path>,
) {
    if track.gain.track_lufs.is_none()
        && let Ok(Some(stored)) = library.get_track(&track.track_ref)
        && stored.info.gain.track_lufs.is_some()
    {
        track.gain = stored.info.gain;
    }
    if track.gain.track_lufs.is_none()
        && let Some(local_path) = local_override
        && let Ok(Some(stored)) = library.get_track(&TrackRef::Local(local_path.to_path_buf()))
        && stored.info.gain.track_lufs.is_some()
    {
        track.gain = stored.info.gain;
    }
}

/// Keeps a seek inside the track: the last second still plays, so going past
/// the end moves on to the next track instead of failing.
pub(super) fn clamp_seek(target: Duration, duration: Option<Duration>) -> Duration {
    duration.map_or(target, |total| {
        target.min(total.saturating_sub(Duration::from_secs(1)))
    })
}

pub(super) fn seek_by(engine: &Engine, delta_seconds: i64) {
    let status = engine.status();
    let target = if delta_seconds >= 0 {
        status
            .position
            .saturating_add(Duration::from_secs(delta_seconds as u64))
    } else {
        status
            .position
            .saturating_sub(Duration::from_secs(delta_seconds.unsigned_abs()))
    };
    let clamped = clamp_seek(target, status.duration);
    engine.send(Command::Seek(clamped));
}

pub(super) fn step_engine_volume(engine: &Engine, delta_pct: i32) {
    let current = engine.status().volume;
    let pct = ((current * 100.0).round() as i32 + delta_pct).clamp(0, 100);
    engine.send(Command::SetVolume(pct as f32 / 100.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_explained_and_only_track_problems_skip() {
        let t = i18n::text(i18n::Language::En);
        for (error, reason, skip) in [
            (Error::AgeRestricted, t.fail_age, true),
            (Error::Protected, t.fail_protected, true),
            (
                Error::Unavailable("removed".into()),
                t.fail_unavailable,
                true,
            ),
            (Error::Media("HTTP status 418".into()), t.fail_generic, true),
            (Error::Offline("unreachable".into()), t.fail_offline, false),
            (
                Error::Output("busy".into()),
                "audio output error: busy",
                false,
            ),
        ] {
            assert_eq!(
                failure_reason(&error, t),
                (reason.to_string(), skip),
                "{error}"
            );
        }
    }

    #[test]
    fn seeks_stay_inside_the_track() {
        let secs = Duration::from_secs;
        assert_eq!(clamp_seek(secs(500), Some(secs(200))), secs(199));
        assert_eq!(clamp_seek(secs(20), Some(secs(200))), secs(20));
        assert_eq!(clamp_seek(secs(20), None), secs(20));
    }
}
