//! Playback engine: one engine thread (source → decoder → ring) and the
//! output's real-time callback (ring → device).
//!
//! Clients (CLI, TUI, MPRIS) only use [`Engine`]: they send [`Command`]s,
//! receive [`Event`]s and read a [`Status`] snapshot.

mod decoder;
pub mod output;
pub mod render;
pub mod ring;

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::dsp::gain::Normalization;
use crate::source::{Download, NetSource, StreamRefresh};
use crate::types::{GainInfo, MediaRequest, StreamFormat, TrackInfo, TrackRef};
use output::OutputBackend;
pub use render::AudioMeters;
use render::Controls;
use ring::RingShared;

/// Length of the PCM ring between decoder and callback. Small on purpose:
/// pause, seek and volume act within this time. Network buffering happens
/// before the decoder, on compressed bytes.
pub const RING_DURATION: Duration = Duration::from_millis(200);

/// Requests to the engine.
#[derive(Clone, Debug)]
pub enum Command {
    /// Replaces the current track. With `paused`, it is loaded but silent.
    /// If it is the preloaded track, it starts at once. Any other preload is
    /// discarded: send `Preload` again for the new successor. `id` comes
    /// back in [`Event::LoadFailed`].
    Load {
        id: u64,
        request: Box<MediaRequest>,
        paused: bool,
    },
    /// Opens the next track in the background (download, probe, decoder) so
    /// it starts without waiting: gapless when its sample rate and channels
    /// match the current track, otherwise right after it. Replaces any
    /// previous preload. The engine then advances by itself
    /// ([`Event::Advanced`]) instead of sending [`Event::Ended`].
    Preload(Box<MediaRequest>),
    /// Forgets the preloaded track: nothing follows the current one.
    ClearPreload,
    Play,
    Pause,
    TogglePause,
    /// Stops and releases the output device.
    Stop,
    /// Absolute position from the start of the track.
    Seek(Duration),
    /// Microseconds from the current position, or from where the last seek is
    /// going. While a track opens, from its start.
    SeekBy(i64),
    /// Linear volume `0.0..=1.0`.
    SetVolume(f32),
    SetNormalization(Normalization),
    Shutdown,
}

/// Notifications from the engine.
#[derive(Debug)]
pub enum Event {
    /// The track of `Command::Load { id, .. }` plays.
    Loaded {
        id: u64,
        playing: Box<Playing>,
    },
    /// The track of `Command::Load { id, .. }` could not be started.
    LoadFailed {
        id: u64,
        error: crate::Error,
    },
    /// Seek done; the position is the one requested (sample-accurate).
    Seeked(Duration),
    /// The track cannot be moved there. It goes on, if it still can.
    SeekFailed(String),
    /// The stream URL of `track_ref` expired. Playback continues from the
    /// buffer and then waits: resolve the track again and call
    /// `refresh.refresh(new_stream)` (from any thread) to resume at the same
    /// byte, keeping what was already downloaded, or `refresh.give_up(..)`.
    StreamExpired {
        track_ref: TrackRef,
        refresh: StreamRefresh,
    },
    /// The engine moved on to the preloaded track by itself (sent when its
    /// first sample is heard). The previous track ended normally.
    Advanced(Box<Playing>),
    /// The preloaded track could not be opened; it can still be loaded
    /// normally when the current one ends.
    PreloadFailed {
        track_ref: TrackRef,
        error: crate::Error,
    },
    /// Loudness measured (EBU R128) over a whole play of a track that had
    /// none: store it, so the next play is normalized accurately.
    LoudnessMeasured {
        track_ref: TrackRef,
        gain: GainInfo,
    },
    /// The track played to its end and nothing was preloaded.
    Ended,
    Stopped,
    /// Playback of the current track failed. The engine moves on by itself,
    /// unless it is the output that cannot be opened: then it stops.
    Error(String),
}

/// A track, and how it is played.
#[derive(Clone, Debug)]
pub struct Playing {
    pub info: TrackInfo,
    pub format: StreamFormat,
    pub duration: Option<Duration>,
    /// Normalization gain, in dB (0 = none).
    pub gain_db: f32,
    /// The audio in memory, for online tracks.
    pub audio: Option<Download>,
}

/// Messages to the engine thread: client commands, and the results of the
/// background threads (so that a finished one wakes the engine at once).
enum Msg {
    Cmd(Command),
    Opened {
        token: u64,
        result: crate::Result<Box<decoder::OpenedTrack>>,
    },
    Sought {
        token: u64,
        outcome: decoder::SeekOutcome,
    },
}

/// A gapless switch written to the ring but not yet heard.
#[derive(Debug)]
struct PendingSwitch {
    /// Ring index of the first sample of the new track.
    sample: u64,
    playing: Playing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Loading,
    Playing,
    Paused,
}

/// Snapshot of the engine state, cheap to take (for the UI refresh).
#[derive(Clone, Debug)]
pub struct Status {
    pub state: PlaybackState,
    pub track: Option<TrackInfo>,
    pub format: Option<StreamFormat>,
    /// Position of what is being heard (ring latency included).
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    /// Normalization gain applied to the current track, in dB (0 = none).
    pub gain_db: f32,
    pub underruns: u64,
    pub output_errors: u64,
}

/// Maps ring sample indices to track positions across seeks.
#[derive(Debug, Default)]
struct Timeline {
    /// `(first sample index, track frame at that sample)`, oldest first.
    marks: VecDeque<(u64, u64)>,
}

impl Timeline {
    fn reset(&mut self, sample: u64, frame: u64) {
        self.marks.clear();
        self.marks.push_back((sample, frame));
    }

    fn mark(&mut self, sample: u64, frame: u64) {
        // A new mark at the same index replaces the previous one (repeated seeks).
        while self.marks.back().is_some_and(|m| m.0 >= sample) {
            self.marks.pop_back();
        }
        self.marks.push_back((sample, frame));
        while self.marks.len() > 8 {
            self.marks.pop_front();
        }
    }

    /// Track frame of the sample at index `read` (next to be played).
    fn frame_at(&self, read: u64, channels: u64) -> u64 {
        match self.marks.iter().rev().find(|m| m.0 <= read) {
            Some(&(sample, frame)) => frame + (read - sample) / channels.max(1),
            None => self.marks.front().map_or(0, |m| m.1),
        }
    }
}

/// State shared between the engine thread and the [`Engine`] handle.
/// Never touched by the real-time callback.
struct Shared {
    state: PlaybackState,
    playing: Option<Playing>,
    ring: Option<Arc<RingShared>>,
    timeline: Timeline,
    underruns_before: u64,
    output_errors_before: u64,
    pending_switch: Option<PendingSwitch>,
    /// Download of the track being decoded, to interrupt a blocked read.
    net: Option<Arc<dyn NetSource>>,
}

impl Shared {
    fn new() -> Self {
        Shared {
            state: PlaybackState::Stopped,
            playing: None,
            ring: None,
            timeline: Timeline::default(),
            underruns_before: 0,
            output_errors_before: 0,
            pending_switch: None,
            net: None,
        }
    }

    /// Position of what is being heard, plus the ring counters.
    fn position(&self) -> (Duration, u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        match (&self.ring, &self.playing) {
            (Some(ring), Some(Playing { format, .. })) => {
                let frame = self
                    .timeline
                    .frame_at(ring.next_heard(), u64::from(format.channels));
                (
                    Duration::from_secs_f64(frame as f64 / f64::from(format.sample_rate)),
                    ring.underruns.load(Relaxed),
                    ring.output_errors.load(Relaxed),
                )
            }
            _ => (Duration::ZERO, 0, 0),
        }
    }

    /// Replaces the ring, keeping the totals of the old one.
    fn set_ring(&mut self, ring: Option<Arc<RingShared>>) {
        if let Some(old) = self.ring.take() {
            self.underruns_before += old.underruns.load(std::sync::atomic::Ordering::Relaxed);
            self.output_errors_before +=
                old.output_errors.load(std::sync::atomic::Ordering::Relaxed);
        }
        self.ring = ring;
    }
}

/// Handle to the playback engine. Dropping it shuts the engine down.
pub struct Engine {
    tx: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    controls: Arc<Controls>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    /// Starts the engine thread on the given output.
    pub fn spawn(backend: Box<dyn OutputBackend>) -> (Engine, Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let (events_tx, events_rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::new()));
        let controls = Arc::new(Controls::default());
        let thread = {
            let shared = shared.clone();
            let controls = controls.clone();
            let inbox = tx.clone();
            thread::Builder::new()
                .name("musicah-engine".into())
                .spawn(move || decoder::run(rx, inbox, events_tx, backend, shared, controls))
                .expect("spawn engine thread")
        };
        (
            Engine {
                tx,
                shared,
                controls,
                thread: Some(thread),
            },
            events_rx,
        )
    }

    /// Sends a command; ignored if the engine has stopped.
    pub fn send(&self, command: Command) {
        // These end the current track: do not wait for its network.
        let net = match command {
            Command::Load { .. } | Command::Stop | Command::Shutdown => {
                self.shared.lock().unwrap().net.take()
            }
            _ => None,
        };
        let _ = self.tx.send(Msg::Cmd(command));
        if let Some(net) = net {
            net.close();
        }
    }

    pub fn load(&self, request: MediaRequest) {
        self.send(Command::Load {
            id: 0,
            request: Box::new(request),
            paused: false,
        });
    }

    /// Moves inside the current track.
    pub fn seek_to(&self, target: Duration) {
        self.send(Command::Seek(inside_track(target, self.status().duration)));
    }

    /// Moves back or forward from the current position.
    pub fn seek_by(&self, seconds: i64) {
        self.seek_by_micros(seconds * 1_000_000);
    }

    pub fn seek_by_micros(&self, offset: i64) {
        // Only the engine knows what it is opening, or where it is going.
        self.send(Command::SeekBy(offset));
    }

    /// Changes the volume by `delta` hundredths.
    pub fn step_volume(&self, delta: i32) {
        self.send(Command::SetVolume(stepped_volume(
            self.controls.volume(),
            delta,
        )));
    }

    pub fn meters(&self) -> AudioMeters {
        self.controls.meters()
    }

    pub fn status(&self) -> Status {
        let s = self.shared.lock().unwrap();
        let playing = s.playing.as_ref();
        let (position, underruns, output_errors) = s.position();
        Status {
            state: s.state,
            track: playing.map(|p| p.info.clone()),
            format: playing.map(|p| p.format.clone()),
            position,
            duration: playing.and_then(|p| p.duration),
            volume: self.controls.volume(),
            gain_db: playing.map_or(0.0, |p| p.gain_db),
            underruns: s.underruns_before + underruns,
            output_errors: s.output_errors_before + output_errors,
        }
    }
}

fn moved(position: Duration, offset: i64) -> Duration {
    let distance = Duration::from_micros(offset.unsigned_abs());
    if offset < 0 {
        position.saturating_sub(distance)
    } else {
        position.saturating_add(distance)
    }
}

/// The last second of a track always plays: going past the end moves on to the
/// next track instead of failing.
fn inside_track(target: Duration, duration: Option<Duration>) -> Duration {
    duration.map_or(target, |total| {
        target.min(total.saturating_sub(Duration::from_secs(1)))
    })
}

/// Goes through integer percentages, so that 100% is exactly `1.0`.
fn stepped_volume(volume: f32, delta: i32) -> f32 {
    let percent = (volume * 100.0).round() as i32;
    (percent + delta).clamp(0, 100) as f32 / 100.0
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Timeline, inside_track, stepped_volume};
    use std::time::Duration;

    #[test]
    fn seeks_stay_inside_the_track() {
        let secs = Duration::from_secs;
        assert_eq!(inside_track(secs(500), Some(secs(200))), secs(199));
        assert_eq!(inside_track(secs(20), Some(secs(200))), secs(20));
        assert_eq!(inside_track(secs(20), None), secs(20));
    }

    #[test]
    fn volume_steps_stay_on_integer_percentages() {
        assert_eq!(stepped_volume(1.0, 5), 1.0);
        assert_eq!(stepped_volume(0.85, 5), 0.9);
        assert_eq!(stepped_volume(0.85, -5), 0.8);
        assert_eq!(stepped_volume(0.0, -5), 0.0);
        assert_eq!(stepped_volume(0.97, 5), 1.0);
    }

    #[test]
    fn timeline_follows_seeks() {
        let mut t = Timeline::default();
        t.reset(0, 0);
        assert_eq!(t.frame_at(200, 2), 100);
        // Seek: samples from index 400 are frame 48_000 onwards.
        t.mark(400, 48_000);
        assert_eq!(t.frame_at(300, 2), 150, "still hearing pre-seek audio");
        assert_eq!(t.frame_at(410, 2), 48_005);
        // Repeated seek before any new sample was written.
        t.mark(400, 96_000);
        assert_eq!(t.frame_at(400, 2), 96_000);
    }
}
