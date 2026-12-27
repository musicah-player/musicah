//! Desktop media controls for systems without an implementation yet: same
//! interface as the Linux one, but nothing is published or received.

use std::time::Duration;

use crate::engine::{PlaybackState, Status};
use crate::types::TrackInfo;

/// Incoming control action triggered by a D-Bus MPRIS client (`playerctl`,
/// `waybar`, hardware media keys).
#[derive(Clone, Debug, PartialEq)]
pub enum MprisAction {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// Relative seek offset in microseconds (may be negative).
    Seek(i64),
    /// Absolute target position.
    SetPosition(Duration),
    /// Linear volume clamped to `0.0..=1.0`.
    SetVolume(f32),
    Quit,
}

/// Snapshot of player state published over MPRIS.
#[derive(Clone, Debug, PartialEq)]
pub struct MprisSnapshot {
    pub state: PlaybackState,
    pub track: Option<TrackInfo>,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    pub can_go_next: bool,
    pub can_go_previous: bool,
}

impl Default for MprisSnapshot {
    fn default() -> Self {
        Self {
            state: PlaybackState::Stopped,
            track: None,
            position: Duration::ZERO,
            duration: None,
            volume: 0.85,
            can_go_next: false,
            can_go_previous: false,
        }
    }
}

impl MprisSnapshot {
    pub fn from_status(status: &Status, can_go_next: bool, can_go_previous: bool) -> Self {
        Self {
            state: status.state,
            track: status.track.clone(),
            position: status.position,
            duration: status.duration,
            volume: status.volume,
            can_go_next,
            can_go_previous,
        }
    }
}

/// Placeholder with the interface of the Linux MPRIS service.
pub struct MprisHandle;

impl MprisHandle {
    pub fn spawn() -> Self {
        Self
    }

    pub fn update(&self, _snapshot: MprisSnapshot) {}

    pub fn try_recv(&self) -> Option<MprisAction> {
        None
    }
}
