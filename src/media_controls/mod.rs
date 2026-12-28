//! Media keys and desktop panels.
//!
//! Every system has its own `MediaControls`, with the same functions.

#[cfg(target_os = "linux")]
mod mpris;
#[cfg(target_os = "linux")]
pub use mpris::MediaControls;

#[cfg(not(target_os = "linux"))]
mod unsupported;
#[cfg(not(target_os = "linux"))]
pub use unsupported::MediaControls;

use std::time::Duration;

use crate::engine::{PlaybackState, Status};
use crate::types::TrackInfo;

/// What a media key or a desktop panel asks for.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq)]
pub enum MediaAction {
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

/// What the desktop shows about the player.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaSnapshot {
    pub state: PlaybackState,
    pub track: Option<TrackInfo>,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    pub can_go_next: bool,
    pub can_go_previous: bool,
}

impl Default for MediaSnapshot {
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

impl MediaSnapshot {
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
