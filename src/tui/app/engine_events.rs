//! What the engine reports about playback.

use std::time::Instant;

use crate::Error;
use crate::engine::{Command, Event, Playing};
use crate::logging;
use crate::source::StreamRefresh;
use crate::source::ytdlp;
use crate::tui::play_control::AfterAdvance;
use crate::tui::worker::Job;
use crate::types::{GainInfo, TrackRef};

use super::{App, MID_STREAM_REFRESH_RESET};

impl App {
    pub(super) fn on_engine_event(&mut self, event: Event) {
        match event {
            Event::Loaded { id, playing } => {
                self.now_playing_changed(&playing);
                self.on_loaded(id);
            }
            Event::Advanced(playing) => {
                self.now_playing_changed(&playing);
                self.on_advanced(&playing.info.track_ref);
            }
            Event::LoudnessMeasured { track_ref, gain } => self.on_loudness(&track_ref, gain),
            Event::PreloadFailed { track_ref, error } => {
                // Not fatal: drop any stale cached URL so the track fetches
                // a fresh one when its turn comes.
                self.forget_stream(&track_ref, matches!(error, Error::StreamExpired));
                logging::warn("engine", &format!("preload failed: {error}"));
            }
            Event::Ended => {
                if let Some(next) = self.play_ctrl.after_end(&mut self.state.queue) {
                    self.start_track(next);
                } else {
                    let state = &mut self.state;
                    state.queue_waits = state.queue_follows.is_some()
                        && self.play_ctrl.pending.is_none()
                        && state.queue.peek_next().is_none();
                }
            }
            Event::StreamExpired { track_ref, refresh } => {
                self.on_stream_expired(track_ref, refresh);
            }
            Event::LoadFailed { id, error } => {
                let refused = matches!(error, Error::StreamExpired);
                match self.play_ctrl.on_load_failed(id, error, Instant::now()) {
                    Some((track_ref, outcome)) => {
                        self.forget_stream(&track_ref, refused);
                        self.on_play_failure(outcome);
                    }
                    None => logging::warn("engine", "a track no longer wanted did not load"),
                }
            }
            Event::Error(message) => self.on_engine_error(&message),
            Event::SeekFailed(message) => {
                logging::warn("engine", &format!("seek failed: {message}"));
            }
            Event::Seeked(_) | Event::Stopped => {}
        }
    }

    /// Another track plays, whoever started it.
    fn now_playing_changed(&mut self, playing: &Playing) {
        let info = &playing.info;
        self.worker.now_playing(playing);
        let _ = self.library.upsert_track(info);
        let _ = self.library.record_play(&info.track_ref);
        self.active_ref = Some(info.track_ref.clone());
        self.mid_refreshes = 0;
        self.last_mid_refresh = None;
        // The preload was used, or the engine dropped it.
        self.preload_for = None;
    }

    fn on_loaded(&mut self, id: u64) {
        if self.play_ctrl.on_loaded(id) {
            self.state.starting_message = None;
            if let Some(position) = self.play_ctrl.start_at.take() {
                self.engine.send(Command::Seek(position));
                self.engine.send(Command::Play);
            }
        }
    }

    /// The engine moved on to the preloaded track by itself (gapless when the
    /// format matches).
    fn on_advanced(&mut self, track_ref: &TrackRef) {
        let was_pending = self.play_ctrl.pending.is_some();
        match self
            .play_ctrl
            .after_advance(track_ref, &mut self.state.queue)
        {
            AfterAdvance::Continue => {}
            AfterAdvance::Play(track) => {
                self.start_track(*track);
            }
            AfterAdvance::Stop => self.engine.send(Command::Stop),
        }
        if was_pending && self.play_ctrl.pending.is_none() {
            self.state.starting_message = None;
        }
    }

    /// Accurate normalization from the next play on, also for the downloaded
    /// file of the same track.
    fn on_loudness(&mut self, track_ref: &TrackRef, gain: GainInfo) {
        if let Err(err) = self.library.update_gain(track_ref, gain) {
            logging::warn("library", &format!("cannot store loudness: {err}"));
        }
        if let Some(local_path) = self.state.downloaded_refs.get(track_ref) {
            let _ = self
                .library
                .update_gain(&TrackRef::Local(local_path.clone()), gain);
        }
    }

    /// The URL of a track did not work.
    fn forget_stream(&self, track_ref: &TrackRef, refused: bool) {
        self.worker.invalidate_cache(track_ref);
        if refused {
            ytdlp::audio_refused(track_ref);
        }
    }

    fn on_stream_expired(&mut self, track_ref: TrackRef, refresh: StreamRefresh) {
        let t = self.text();
        if self
            .last_mid_refresh
            .is_some_and(|t0| t0.elapsed() >= MID_STREAM_REFRESH_RESET)
        {
            self.mid_refreshes = 0;
        }
        if self.mid_refreshes < self.config.stream_resolve_attempts {
            self.mid_refreshes += 1;
            self.last_mid_refresh = Some(Instant::now());
            // The first time is routine, and there is audio left meanwhile.
            if self.mid_refreshes > 1 {
                self.state.set_toast(t.toast_refreshing_stream);
            }
            self.worker.send(Job::RefreshExpired {
                generation: self.play_ctrl.generation,
                track_ref,
                refresh,
                max_attempts: self.config.stream_resolve_attempts,
            });
        } else {
            refresh.give_up(t.toast_refresh_failed);
        }
    }

    fn on_engine_error(&mut self, message: &str) {
        logging::error("engine", message);
        self.play_ctrl.broken = true;
        if let Some(track_ref) = &self.active_ref {
            self.worker.invalidate_cache(track_ref);
        }
        if self.play_ctrl.pending.is_none() {
            let msg = format!("{}: {message}", self.text().toast_audio_error);
            self.state.set_toast(msg);
        }
    }
}
