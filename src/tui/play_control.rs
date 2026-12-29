//! Which track is starting, and what to do when it fails or ends.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::Error;
use crate::queue::Queue;
use crate::source::ytdlp::{
    MAX_OFFLINE_ATTEMPTS, stream_retry_backoff, use_fallback_format_for_attempt,
};
use crate::types::{SourceKind, TrackInfo, TrackRef};

use super::worker::Job;

/// Unplayable tracks skipped in a row before giving up.
pub(super) const MAX_SKIPPED_FAILURES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PendingStage {
    /// Worker is resolving the stream URL via `yt-dlp`.
    Resolving,
    /// `engine.load(...)` was sent; waiting for `Event::Loaded` or `Event::LoadFailed`.
    Loading,
    /// Waiting briefly before dispatching the next fresh resolve attempt.
    WaitingRetry { until: Instant },
}

#[derive(Clone, Debug)]
pub(super) struct PendingPlay {
    pub(super) track: TrackInfo,
    pub(super) local_override: Option<PathBuf>,
    pub(super) attempt: u32,
    pub(super) max_attempts: u32,
    /// Attempts that found no network.
    pub(super) offline: u32,
    pub(super) stage: PendingStage,
}

#[derive(Debug)]
pub(super) enum FailureOutcome {
    ScheduledRetry {
        attempt: u32,
        max_attempts: u32,
        title: String,
        error: Error,
    },
    Exhausted {
        attempts: u32,
        title: String,
        source: SourceKind,
        error: Error,
    },
}

/// Coordinates track start attempts so online streams keep re-fetching a fresh
/// URL until playback actually starts (`Event::Loaded`), up to `max_attempts`.
#[derive(Debug)]
pub(super) struct PlayControl {
    pub(super) generation: u64,
    pub(super) pending: Option<PendingPlay>,
    pub(super) max_attempts: u32,
    /// Position to start the pending track from (resumed session).
    pub(super) start_at: Option<Duration>,
    /// Tracks in a row that could not be played.
    pub(super) failures: usize,
    /// The playing track met an error.
    pub(super) broken: bool,
    /// Tracks in a row that ended because of an error.
    pub(super) broken_in_a_row: usize,
}

impl PlayControl {
    pub(super) fn new(max_attempts: u32) -> Self {
        Self {
            generation: 0,
            pending: None,
            max_attempts: max_attempts.max(1),
            start_at: None,
            failures: 0,
            broken: false,
            broken_in_a_row: 0,
        }
    }

    pub(super) fn begin(&mut self, track: TrackInfo, local_override: Option<PathBuf>) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.start_at = None;
        let max_attempts = if is_retryable_online_track(&track, local_override.as_deref()) {
            self.max_attempts
        } else {
            1
        };
        self.pending = Some(PendingPlay {
            track,
            local_override,
            attempt: 1,
            max_attempts,
            offline: 0,
            stage: PendingStage::Resolving,
        });
        self.generation
    }

    pub(super) fn cancel(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
        self.start_at = None;
        self.generation
    }

    /// Marks the currently pending play as handed to the engine when the
    /// resolved generation matches.
    pub(super) fn on_resolved(&mut self, generation: u64) -> bool {
        match &mut self.pending {
            Some(p) if generation == self.generation && p.stage == PendingStage::Resolving => {
                p.stage = PendingStage::Loading;
                true
            }
            _ => false,
        }
    }

    /// Handles `Event::Loaded`. Returns `false` if another track was chosen in
    /// the meantime.
    pub(super) fn on_loaded(&mut self, generation: u64) -> bool {
        if self.pending.is_some() && generation != self.generation {
            return false;
        }
        self.pending = None;
        self.failures = 0;
        true
    }

    /// Records a resolve failure for `generation`. Returns `None` if the error
    /// belonged to an already-superseded attempt.
    pub(super) fn on_resolve_error(
        &mut self,
        generation: u64,
        error: Error,
        now: Instant,
    ) -> Option<(TrackRef, FailureOutcome)> {
        self.is_at(generation, PendingStage::Resolving)
            .then(|| self.fail_pending(error, now))
    }

    /// Records an `Event::LoadFailed` from the engine. Returns `None` if it
    /// belongs to a track that is no longer wanted.
    pub(super) fn on_load_failed(
        &mut self,
        generation: u64,
        error: Error,
        now: Instant,
    ) -> Option<(TrackRef, FailureOutcome)> {
        self.is_at(generation, PendingStage::Loading)
            .then(|| self.fail_pending(error, now))
    }

    fn is_at(&self, generation: u64, stage: PendingStage) -> bool {
        generation == self.generation && self.pending.as_ref().is_some_and(|p| p.stage == stage)
    }

    /// Whether the track that just ended is the last of many broken ones. With
    /// repeat on they would follow each other forever.
    fn count_broken_track(&mut self) -> bool {
        self.broken_in_a_row = if std::mem::take(&mut self.broken) {
            self.broken_in_a_row + 1
        } else {
            0
        };
        let nothing_plays = self.broken_in_a_row >= MAX_SKIPPED_FAILURES;
        if nothing_plays {
            self.broken_in_a_row = 0;
        }
        nothing_plays
    }

    /// What follows a track that played to its end. While another one is on
    /// its way the queue already points at it, and must not move again.
    pub(super) fn after_end(&mut self, queue: &mut Queue) -> Option<TrackInfo> {
        if self.count_broken_track() || self.pending.is_some() {
            return None;
        }
        queue.advance_auto().cloned()
    }

    /// The engine moved on to the preloaded `track_ref` by itself: brings the
    /// queue in step with it.
    pub(super) fn after_advance(
        &mut self,
        track_ref: &TrackRef,
        queue: &mut Queue,
    ) -> AfterAdvance {
        let nothing_plays = self.count_broken_track();
        if let Some(pending) = &self.pending {
            if pending.track.track_ref == *track_ref {
                self.pending = None;
            }
            return AfterAdvance::Continue;
        }
        if nothing_plays {
            return AfterAdvance::Stop;
        }
        match queue.advance_auto() {
            Some(expected) if expected.track_ref == *track_ref => AfterAdvance::Continue,
            // The queue changed after the preload: play what it says.
            Some(expected) => AfterAdvance::Play(Box::new(expected.clone())),
            None => AfterAdvance::Stop,
        }
    }

    fn fail_pending(&mut self, error: Error, now: Instant) -> (TrackRef, FailureOutcome) {
        let p = self.pending.as_mut().expect("checked pending");
        let track_ref = p.track.track_ref.clone();
        p.offline += u32::from(matches!(error, Error::Offline(_)));
        if p.attempt < p.max_attempts && p.offline < MAX_OFFLINE_ATTEMPTS && error.is_retryable() {
            p.attempt += 1;
            let delay = stream_retry_backoff(p.attempt);
            p.stage = PendingStage::WaitingRetry { until: now + delay };
            let outcome = FailureOutcome::ScheduledRetry {
                attempt: p.attempt,
                max_attempts: p.max_attempts,
                title: p.track.title.clone(),
                error,
            };
            (track_ref, outcome)
        } else {
            let p = self.pending.take().expect("checked pending");
            let outcome = FailureOutcome::Exhausted {
                attempts: p.attempt,
                source: track_ref.kind(),
                title: p.track.title,
                error,
            };
            (track_ref, outcome)
        }
    }

    /// If a retry backoff timer has elapsed, advances to `Resolving` and
    /// returns the next `Job::ResolveAndPlay` to dispatch.
    pub(super) fn take_due_retry(&mut self, now: Instant) -> Option<Job> {
        let p = self.pending.as_mut()?;
        let PendingStage::WaitingRetry { until } = p.stage else {
            return None;
        };
        if now < until {
            return None;
        }
        p.stage = PendingStage::Resolving;
        Some(Job::ResolveAndPlay {
            generation: self.generation,
            track: p.track.clone(),
            local_override: p.local_override.clone(),
            force_refresh: true,
            use_fallback_format: use_fallback_format_for_attempt(p.attempt, p.max_attempts),
        })
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum AfterAdvance {
    Continue,
    Play(Box<TrackInfo>),
    Stop,
}

fn is_retryable_online_track(track: &TrackInfo, local_override: Option<&Path>) -> bool {
    if local_override.is_some_and(Path::is_file) {
        return false;
    }
    matches!(
        track.track_ref,
        TrackRef::YouTube(_) | TrackRef::SoundCloud(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::RepeatMode;

    fn yt_track(id: &str, title: &str) -> TrackInfo {
        TrackInfo::new(TrackRef::YouTube(id.into()), title)
    }

    #[test]
    fn online_track_retries_resolve_and_open_errors_until_loaded() {
        let mut ctrl = PlayControl::new(5);
        let track = yt_track("vid00000001", "Test Song");
        let now = Instant::now();

        let generation = ctrl.begin(track.clone(), None);

        // Attempt 1: resolve succeeds, engine fails on open ("stream URL expired").
        assert!(ctrl.on_resolved(generation));
        let failure = ctrl.on_load_failed(generation, Error::StreamExpired, now);
        assert!(matches!(
            failure,
            Some((
                _,
                FailureOutcome::ScheduledRetry {
                    attempt: 2,
                    max_attempts: 5,
                    ..
                }
            ))
        ));

        // Before backoff elapses, no retry is dispatched yet.
        assert!(ctrl.take_due_retry(now).is_none());

        // Once backoff elapses, attempt 2 forces a fresh resolve (primary format).
        let job = ctrl
            .take_due_retry(now + Duration::from_secs(1))
            .expect("retry due");
        assert!(matches!(
            job,
            Job::ResolveAndPlay {
                force_refresh: true,
                use_fallback_format: false,
                ..
            }
        ));

        // Attempt 2: yt-dlp resolve itself fails -> schedules attempt 3.
        let (_, outcome) = ctrl
            .on_resolve_error(
                generation,
                Error::Offline("yt-dlp timed out".into()),
                now + Duration::from_secs(1),
            )
            .expect("matching generation");
        assert!(matches!(
            outcome,
            FailureOutcome::ScheduledRetry {
                attempt: 3,
                max_attempts: 5,
                ..
            }
        ));

        // Attempt 3: resolve ok, engine fails -> schedules attempt 4 (fallback format).
        let _ = ctrl
            .take_due_retry(now + Duration::from_secs(5))
            .expect("attempt 3 due");
        assert!(ctrl.on_resolved(generation));
        let _ = ctrl.on_load_failed(
            generation,
            Error::StreamExpired,
            now + Duration::from_secs(5),
        );
        let job = ctrl
            .take_due_retry(now + Duration::from_secs(10))
            .expect("attempt 4 due");
        assert!(matches!(
            job,
            Job::ResolveAndPlay {
                force_refresh: true,
                use_fallback_format: true,
                ..
            }
        ));

        // Attempt 4 succeeds -> Event::Loaded clears pending state.
        assert!(ctrl.on_resolved(generation));
        assert!(ctrl.on_loaded(generation));
        assert!(ctrl.pending.is_none());
    }

    #[test]
    fn a_missing_network_is_reported_at_the_second_attempt() {
        let mut ctrl = PlayControl::new(5);
        let now = Instant::now();
        let generation = ctrl.begin(yt_track("vid00000001", "Test Song"), None);
        let offline = || Error::Offline("network is unreachable".into());

        let first = ctrl.on_resolve_error(generation, offline(), now);
        assert!(matches!(
            first,
            Some((_, FailureOutcome::ScheduledRetry { attempt: 2, .. }))
        ));
        assert!(ctrl.take_due_retry(now + Duration::from_secs(1)).is_some());
        let second = ctrl.on_resolve_error(generation, offline(), now);
        assert!(matches!(
            second,
            Some((_, FailureOutcome::Exhausted { attempts: 2, .. }))
        ));
    }

    #[test]
    fn a_refusal_for_too_many_requests_is_not_insisted_on() {
        let mut ctrl = PlayControl::new(5);
        let generation = ctrl.begin(yt_track("vid00000001", "Test Song"), None);
        let refused = Error::Limited("not a bot".into());
        assert!(matches!(
            ctrl.on_resolve_error(generation, refused, Instant::now()),
            Some((_, FailureOutcome::Exhausted { attempts: 1, .. }))
        ));
    }

    #[test]
    fn online_track_exhausts_after_max_attempts_and_reports_warning() {
        let mut ctrl = PlayControl::new(3);
        let track = yt_track("vid00000002", "Broken Song");
        let mut now = Instant::now();
        let generation = ctrl.begin(track, None);

        // Attempt 1 fails -> schedules attempt 2.
        assert!(ctrl.on_resolved(generation));
        assert!(matches!(
            ctrl.on_load_failed(generation, Error::StreamExpired, now),
            Some((_, FailureOutcome::ScheduledRetry { attempt: 2, .. }))
        ));

        // Attempt 2 fails -> schedules attempt 3.
        now += Duration::from_secs(5);
        assert!(ctrl.take_due_retry(now).is_some());
        assert!(ctrl.on_resolved(generation));
        assert!(matches!(
            ctrl.on_load_failed(generation, Error::StreamExpired, now),
            Some((_, FailureOutcome::ScheduledRetry { attempt: 3, .. }))
        ));

        // Attempt 3 fails -> exhausted!
        now += Duration::from_secs(5);
        assert!(ctrl.take_due_retry(now).is_some());
        assert!(ctrl.on_resolved(generation));
        match ctrl.on_load_failed(generation, Error::StreamExpired, now) {
            Some((
                _,
                FailureOutcome::Exhausted {
                    attempts,
                    title,
                    error,
                    ..
                },
            )) => {
                assert_eq!(attempts, 3);
                assert_eq!(title, "Broken Song");
                assert!(matches!(error, Error::StreamExpired));
            }
            other => panic!("expected Exhausted, got {other:?}"),
        }
        assert!(ctrl.pending.is_none());
    }

    #[test]
    fn local_track_and_non_retryable_errors_do_not_retry() {
        let mut ctrl = PlayControl::new(5);
        let local = TrackInfo::new(TrackRef::Local(PathBuf::from("/tmp/missing.flac")), "Local");
        let now = Instant::now();
        let generation = ctrl.begin(local, None);
        assert!(ctrl.on_resolved(generation));
        match ctrl.on_load_failed(
            generation,
            Error::Io(std::io::ErrorKind::NotFound.into()),
            now,
        ) {
            Some((_, FailureOutcome::Exhausted { attempts: 1, .. })) => {}
            other => panic!("expected immediate failure, got {other:?}"),
        }

        // Audio output error on online track also fails immediately without retrying URL fetch.
        let yt = yt_track("vid00000003", "Online");
        let gen2 = ctrl.begin(yt, None);
        assert!(ctrl.on_resolved(gen2));
        match ctrl.on_load_failed(gen2, Error::Output("device busy".into()), now) {
            Some((_, FailureOutcome::Exhausted { attempts: 1, .. })) => {}
            other => panic!("expected immediate failure on audio output error, got {other:?}"),
        }
    }

    #[test]
    fn switching_tracks_ignores_errors_from_superseded_load() {
        let mut ctrl = PlayControl::new(5);
        let now = Instant::now();

        let track_a = yt_track("vidA0000000", "Track A");
        let track_b = yt_track("vidB0000000", "Track B");

        let gen_a = ctrl.begin(track_a, None);
        assert!(ctrl.on_resolved(gen_a));

        // The user chooses B before A fails: A's error changes nothing,
        // whatever stage B has reached.
        let gen_b = ctrl.begin(track_b.clone(), None);
        assert!(
            ctrl.on_load_failed(gen_a, Error::StreamExpired, now)
                .is_none()
        );
        assert!(ctrl.on_resolved(gen_b));
        assert!(
            ctrl.on_load_failed(gen_a, Error::StreamExpired, now)
                .is_none()
        );
        assert!(ctrl.pending.is_some());

        assert!(!ctrl.on_loaded(gen_a), "A started while B was on its way");
        assert!(ctrl.pending.is_some());
        assert!(ctrl.on_loaded(gen_b));
        assert!(ctrl.pending.is_none());
    }

    fn queue_of(titles: &[&str], start: usize) -> Queue {
        let mut queue = Queue::new();
        queue.set_tracks(
            titles.iter().map(|title| yt_track(title, title)).collect(),
            start,
        );
        queue
    }

    #[test]
    fn a_track_ending_while_another_starts_does_not_move_the_queue() {
        let mut ctrl = PlayControl::new(5);
        let mut queue = queue_of(&["a", "b", "c", "d"], 0);
        let chosen = queue.select(2).unwrap().clone();
        ctrl.begin(chosen, None);

        assert_eq!(ctrl.after_end(&mut queue), None);
        let preloaded = TrackRef::YouTube("b".into());
        assert_eq!(
            ctrl.after_advance(&preloaded, &mut queue),
            AfterAdvance::Continue
        );
        assert_eq!(queue.current_index(), Some(2));
        assert!(
            ctrl.pending.is_some(),
            "the chosen track is still on its way"
        );

        let chosen = TrackRef::YouTube("c".into());
        assert_eq!(
            ctrl.after_advance(&chosen, &mut queue),
            AfterAdvance::Continue
        );
        assert_eq!(queue.current_index(), Some(2));
        assert!(ctrl.pending.is_none(), "it started without waiting");
    }

    #[test]
    fn the_queue_follows_the_preloaded_track() {
        let mut ctrl = PlayControl::new(5);
        let mut queue = queue_of(&["a", "b"], 0);
        let b = TrackRef::YouTube("b".into());
        assert_eq!(ctrl.after_advance(&b, &mut queue), AfterAdvance::Continue);
        assert_eq!(queue.current_index(), Some(1));
        assert_eq!(ctrl.after_advance(&b, &mut queue), AfterAdvance::Stop);

        let mut changed = queue_of(&["a", "x"], 0);
        assert!(matches!(
            ctrl.after_advance(&b, &mut changed),
            AfterAdvance::Play(_)
        ));
    }

    #[test]
    fn a_resumed_track_chosen_again_starts() {
        let mut ctrl = PlayControl::new(5);
        let track = yt_track("vid00000001", "Song");
        let resumed = ctrl.begin(track.clone(), None);
        ctrl.start_at = Some(Duration::from_secs(60));
        assert!(ctrl.on_resolved(resumed));
        let chosen = ctrl.begin(track, None);
        assert!(
            !ctrl.on_loaded(resumed),
            "the paused load is not the one wanted"
        );
        assert!(ctrl.on_resolved(chosen));
        assert!(ctrl.on_loaded(chosen));
    }

    #[test]
    fn repeating_broken_tracks_ends() {
        let mut ctrl = PlayControl::new(5);
        let mut queue = queue_of(&["a"], 0);
        while queue.repeat() != RepeatMode::One {
            queue.cycle_repeat();
        }
        let mut plays = 0;
        while ctrl.after_end(&mut queue).is_some() {
            plays += 1;
            assert!(plays < 100, "it never ends");
            ctrl.broken = true;
        }
        for _ in 0..100 {
            assert!(ctrl.after_end(&mut queue).is_some(), "a good track repeats");
        }
    }
}
