//! For the systems without media controls yet: nothing is published or received.

use super::{MediaAction, MediaSnapshot};

pub struct MediaControls;

impl MediaControls {
    pub fn spawn() -> Self {
        Self
    }

    pub fn update(&self, _snapshot: MediaSnapshot) {}

    pub fn try_recv(&self) -> Option<MediaAction> {
        None
    }
}
