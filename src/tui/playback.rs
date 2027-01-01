//! Starting tracks, for the keys and the media controls.

use std::path::{Path, PathBuf};

use crate::Error;
use crate::engine::{Command, PlaybackState};
use crate::i18n;
use crate::library::Library;
use crate::logging;
use crate::types::{SourceKind, TrackInfo, TrackRef};

use super::FAILURE_TOAST_DURATION;
use super::actions::KeyCtx;
use super::play_control::{FailureOutcome, MAX_SKIPPED_FAILURES};
use super::state::AppState;
use super::worker::{Failure, Job};

impl KeyCtx<'_> {
    pub(super) fn start_track(&mut self, state: &mut AppState, mut track: TrackInfo) {
        let t = i18n::text(state.language);
        state.resume = None;
        state.queue_waits = false;
        // Also for the track that was already playing, its lyrics are shown again.
        state.lyrics.track = None;
        let local_override = resolve_local_override(self.library, state, &track.track_ref);
        attach_stored_gain(self.library, &mut track, local_override.as_deref());
        state.starting_message = Some(format!("{}: {}…", t.busy_loading, track.title));
        let generation = self.play_ctrl.begin(track.clone(), local_override.clone());
        self.worker.set_play_generation(generation);
        self.worker.send(Job::ResolveAndPlay {
            generation,
            track,
            local_override,
            force_refresh: false,
            use_fallback_format: false,
        });
    }

    pub(super) fn play_next(&mut self, state: &mut AppState) {
        if let Some(next) = state.queue.next_manual().cloned() {
            self.start_track(state, next);
        }
    }

    pub(super) fn play_previous(&mut self, state: &mut AppState) {
        if let Some(previous) = state.queue.prev().cloned() {
            self.start_track(state, previous);
        }
    }

    /// Space: pauses or resumes; with nothing loaded, plays the current queue
    /// entry (from where the previous session left it) or the first one.
    pub(super) fn toggle_play(&mut self, state: &mut AppState) {
        if self.engine.status().state != PlaybackState::Stopped || self.play_ctrl.pending.is_some()
        {
            self.engine.send(Command::TogglePause);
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
        self.start_track(state, track);
        self.play_ctrl.start_at = start_at;
    }

    /// Reports a failed start: announces the next attempt, or gives up on the
    /// track and moves on to the one after it.
    pub(super) fn on_play_failure(&mut self, state: &mut AppState, outcome: FailureOutcome) {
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
                    &format!(
                        "retrying \"{title}\" (attempt {attempt}/{max_attempts}) after: {error}"
                    ),
                );
                state.starting_message = Some(format!(
                    "{} ({attempt}/{max_attempts}): {title}…",
                    t.busy_retrying
                ));
            }
            FailureOutcome::Exhausted {
                attempts,
                title,
                source,
                error,
            } => {
                logging::error(
                    "playback",
                    &format!("failed to play \"{title}\" after {attempts} attempt(s): {error}"),
                );
                state.starting_message = None;
                state.resume = self.play_ctrl.start_at.take();
                self.play_ctrl.failures += 1;
                let (mut reason, skippable) = failure_reason(&error, source, t);
                if matches!(error, Error::Offline(_))
                    && self.engine.status().state != PlaybackState::Stopped
                {
                    // The key would pause the track that is still there.
                    reason = t.fail_no_connection.into();
                }
                let reason = state.keymap.fill(&reason, t);
                let may_skip = skippable
                    && self.play_ctrl.failures < MAX_SKIPPED_FAILURES.min(state.queue.len());
                let next = if may_skip {
                    state.queue.next_manual().cloned()
                } else {
                    None
                };
                let mut toast = match error {
                    // Nothing to do with this track.
                    Error::Limited(_) => reason,
                    _ => format!("\"{title}\": {reason}"),
                };
                match next {
                    Some(next) => {
                        toast.push_str(&format!(", {}", t.fail_skipping));
                        self.start_track(state, next);
                    }
                    None => self.play_ctrl.failures = 0,
                }
                state.set_toast_for(toast, FAILURE_TOAST_DURATION);
            }
        }
    }
}

pub(super) fn limited_message(source: SourceKind, t: &i18n::Text) -> String {
    let name = match source {
        SourceKind::SoundCloud => "SoundCloud",
        _ => "YouTube",
    };
    format!("{name} {}", t.fail_limited)
}

/// Why something other than playing did not work.
pub(super) fn failure_message(what: Failure, error: &Error, t: &i18n::Text) -> String {
    let action = match what {
        Failure::Search => t.toast_search_failed,
        Failure::Album => t.toast_album_failed,
        Failure::Artist => t.toast_artist_failed,
        Failure::Scan => t.toast_scan_failed,
        Failure::Import => t.toast_import_failed,
    };
    let reason = match error {
        Error::Offline(_) => t.fail_no_connection.to_string(),
        Error::Limited(_) => t.fail_too_many.to_string(),
        Error::Unavailable(_) if what == Failure::Import => t.fail_not_public.to_string(),
        other => other.to_string(),
    };
    format!("{action}: {reason}")
}

/// Why a track could not be played, in words the user can act on, and whether
/// the next one is worth trying.
fn failure_reason(error: &Error, source: SourceKind, t: &i18n::Text) -> (String, bool) {
    match error {
        // Something on this computer: the error says what, skipping won't help.
        Error::Output(_) | Error::NoYtDlp(_) => (error.to_string(), false),
        Error::NoFfmpeg => (t.fail_ffmpeg.into(), true),
        // The next track would fail as well.
        Error::Offline(_) => (t.fail_offline.into(), false),
        Error::Limited(_) => (limited_message(source, t), false),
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
    track_ref: &TrackRef,
) -> Option<PathBuf> {
    if matches!(track_ref, TrackRef::Local(_)) {
        return None;
    }
    if let Some(cached) = state.downloaded_refs.get(track_ref) {
        if cached.is_file() {
            return Some(cached.clone());
        }
        state.downloaded_refs.remove(track_ref);
    }
    let path = library.find_downloaded_path(track_ref).ok()??;
    state
        .downloaded_refs
        .insert(track_ref.clone(), path.clone());
    Some(path)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_told_in_the_language_of_the_interface() {
        let t = i18n::text(i18n::Language::It);
        let offline = Error::Offline("youtubei: io: unreachable".into());
        assert_eq!(
            failure_message(Failure::Search, &offline, t),
            "Ricerca non riuscita: nessuna connessione"
        );
    }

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
                Error::Limited("not a bot".into()),
                "YouTube is limiting requests, try again in a moment",
                false,
            ),
            (
                Error::Output("busy".into()),
                "audio output error: busy",
                false,
            ),
        ] {
            assert_eq!(
                failure_reason(&error, SourceKind::YouTube, t),
                (reason.to_string(), skip),
                "{error}"
            );
        }
    }
}
