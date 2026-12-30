//! Guesses the track about to be played, so that its stream is ready by the
//! time Enter is pressed: the one the user stopped on.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::Error;
use crate::tui::playback::resolve_local_override;
use crate::tui::state::Overlay;
use crate::types::{SourceKind, TrackRef};

use super::App;

/// How long the selection stays still before its track is looked up: scrolling
/// through a list must not ask for every row.
const REST: Duration = Duration::from_millis(400);

/// No guesses for a while from a source that refused one.
const PAUSE: Duration = Duration::from_secs(60);

/// And for longer after it said that there are too many requests.
const LONG_PAUSE: Duration = Duration::from_secs(600);

pub(super) struct Guess {
    track: Option<TrackRef>,
    since: Instant,
    asked: bool,
    paused_until: HashMap<SourceKind, Instant>,
}

impl Guess {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            track: None,
            since: now,
            asked: false,
            paused_until: HashMap::new(),
        }
    }

    /// Follows the selection. Returns a track once, when it is time to look
    /// it up.
    fn follow(&mut self, selected: Option<&TrackRef>, now: Instant) -> Option<TrackRef> {
        if self.track.as_ref() != selected {
            self.track = selected.cloned();
            self.since = now;
            self.asked = false;
        }
        let paused = selected
            .and_then(|track_ref| self.paused_until.get(&track_ref.kind()))
            .is_some_and(|until| now < *until);
        if self.asked || paused || now.duration_since(self.since) < REST {
            return None;
        }
        self.asked = true;
        self.track.clone()
    }

    pub(super) fn failed(&mut self, source: SourceKind, error: &Error, now: Instant) {
        let pause = match error {
            // Those are about the track, not about asking too much.
            Error::AgeRestricted | Error::Protected | Error::Unavailable(_) => return,
            Error::Limited(_) => LONG_PAUSE,
            _ => PAUSE,
        };
        let until = self.paused_until.entry(source).or_insert(now);
        *until = (*until).max(now + pause);
    }
}

impl App {
    /// Looks up the track the user stopped on, if it has to come from the
    /// network.
    pub(super) fn sync_guess(&mut self) {
        let busy = self.state.overlay != Overlay::None || self.play_ctrl.pending.is_some();
        let selected = self
            .state
            .selected_track()
            .map(|track| &track.track_ref)
            .filter(|track_ref| !busy && self.active_ref.as_ref() != Some(*track_ref));
        if let Some(track_ref) = self.guess.follow(selected, Instant::now()) {
            self.look_ahead(&track_ref);
        }
    }

    /// After a refused request.
    pub(super) fn pause_guesses(&mut self, source: SourceKind, error: &Error) {
        self.guess.failed(source, error, Instant::now());
    }

    pub(super) fn look_ahead(&mut self, track_ref: &TrackRef) {
        if matches!(track_ref, TrackRef::YouTube(_) | TrackRef::SoundCloud(_))
            && resolve_local_override(&self.library, &mut self.state, track_ref).is_none()
        {
            self.worker.look_ahead(track_ref);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> TrackRef {
        TrackRef::YouTube(id.into())
    }

    #[test]
    fn asks_once_for_the_track_the_user_stops_on() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let (a, b) = (track("aaaaaaaaaaa"), track("bbbbbbbbbbb"));
        let mut guess = Guess::new(start);
        assert_eq!(guess.follow(Some(&a), at(0)), None);
        // Moving on starts the wait again.
        assert_eq!(guess.follow(Some(&b), at(300)), None);
        assert_eq!(guess.follow(Some(&b), at(600)), None);
        assert_eq!(guess.follow(Some(&b), at(700)), Some(b.clone()));
        assert_eq!(guess.follow(Some(&b), at(5000)), None);
        assert_eq!(guess.follow(None, at(5100)), None);
        assert_eq!(guess.follow(None, at(6000)), None);
    }

    #[test]
    fn stops_guessing_for_a_while_when_refused() {
        let start = Instant::now();
        let (a, b) = (track("aaaaaaaaaaa"), track("bbbbbbbbbbb"));
        let mut guess = Guess::new(start);
        guess.failed(SourceKind::YouTube, &Error::AgeRestricted, start);
        guess.follow(Some(&a), start);
        assert_eq!(guess.follow(Some(&a), start + REST), Some(a));
        guess.failed(SourceKind::YouTube, &Error::YtDlp("refused".into()), start);
        // The other source did nothing wrong.
        let elsewhere = TrackRef::soundcloud("https://soundcloud.com/a/b");
        guess.follow(Some(&elsewhere), start);
        assert_eq!(
            guess.follow(Some(&elsewhere), start + REST),
            Some(elsewhere)
        );
        guess.follow(Some(&b), start + REST);
        assert_eq!(guess.follow(Some(&b), start + PAUSE / 2), None);
        assert_eq!(guess.follow(Some(&b), start + PAUSE), Some(b.clone()));

        let mut guess = Guess::new(start);
        guess.failed(
            SourceKind::YouTube,
            &Error::Limited("not a bot".into()),
            start,
        );
        // A lesser refusal does not shorten the pause.
        guess.failed(SourceKind::YouTube, &Error::YtDlp("refused".into()), start);
        guess.follow(Some(&b), start);
        assert_eq!(guess.follow(Some(&b), start + PAUSE), None);
        assert_eq!(guess.follow(Some(&b), start + LONG_PAUSE), Some(b));
    }
}
