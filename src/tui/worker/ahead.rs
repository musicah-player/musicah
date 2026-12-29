//! Tracks looked up before the user asks for them, one at a time.

use std::sync::{Condvar, Mutex, MutexGuard};

use crate::types::TrackRef;

/// What the look-ahead thread is doing, for the others to see.
#[derive(Default)]
pub(super) struct Ahead {
    state: Mutex<State>,
    finished: Condvar,
}

#[derive(Default)]
struct State {
    /// The last track asked for: those before it are skipped.
    wanted: Option<TrackRef>,
    running: Option<TrackRef>,
}

impl Ahead {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn want(&self, track_ref: &TrackRef) {
        self.lock().wanted = Some(track_ref.clone());
    }

    /// `false` if another track was asked for in the meantime.
    pub(super) fn begin(&self, track_ref: &TrackRef) -> bool {
        let mut state = self.lock();
        let wanted = state.wanted.as_ref() == Some(track_ref);
        if wanted {
            state.running = Some(track_ref.clone());
        }
        wanted
    }

    pub(super) fn end(&self) {
        self.lock().running = None;
        self.finished.notify_all();
    }

    /// The caller is about to look up this track: if that is being done already,
    /// waits for it, and if it was still to be done, cancels it.
    pub(super) fn wait_for(&self, track_ref: &TrackRef) {
        let mut state = self.lock();
        while state.running.as_ref() == Some(track_ref) {
            state = self.finished.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.wanted.take_if(|wanted| wanted == track_ref);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_track_about_to_play_is_not_looked_up_ahead_too() {
        let (a, b) = (
            TrackRef::YouTube("aaaaaaaaaaa".into()),
            TrackRef::YouTube("bbbbbbbbbbb".into()),
        );
        let ahead = Ahead::default();
        ahead.want(&a);
        assert!(ahead.begin(&a));
        ahead.want(&b);
        ahead.wait_for(&b);
        ahead.end();
        assert!(!ahead.begin(&b));
    }

    #[test]
    fn only_the_last_track_runs_and_only_its_player_waits() {
        let (a, b) = (
            TrackRef::YouTube("aaaaaaaaaaa".into()),
            TrackRef::YouTube("bbbbbbbbbbb".into()),
        );
        let ahead = Arc::new(Ahead::default());
        ahead.want(&a);
        ahead.want(&b);
        assert!(!ahead.begin(&a));
        assert!(ahead.begin(&b));
        ahead.wait_for(&a);

        let ended = Arc::new(AtomicBool::new(false));
        let player = {
            let (ahead, ended) = (ahead.clone(), ended.clone());
            thread::spawn(move || {
                ahead.wait_for(&b);
                assert!(ended.load(Ordering::SeqCst), "did not wait");
            })
        };
        thread::sleep(Duration::from_millis(50));
        ended.store(true, Ordering::SeqCst);
        ahead.end();
        player.join().unwrap();
    }
}
