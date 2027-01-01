//! A new version of musicah, offered and then installed while the music plays.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// A window that opens by itself ignores the keys pressed for what was there.
const TOO_SOON: Duration = Duration::from_millis(700);

/// When a window that opened by itself appeared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened(Instant);

impl Opened {
    pub fn now() -> Self {
        Self(Instant::now())
    }

    pub fn shown_for(self) -> Duration {
        self.0.elapsed()
    }

    pub fn takes_keys(self) -> bool {
        self.shown_for() >= TOO_SOON
    }

    #[cfg(test)]
    pub fn a_while_ago() -> Self {
        Self(Instant::now() - TOO_SOON)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateWindow {
    pub version: String,
    pub step: UpdateStep,
    /// The second of the two answers is selected.
    pub later: bool,
    pub opened: Opened,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStep {
    Offer,
    /// How much was downloaded, in hundredths.
    Working(u8),
    /// Installed: this program starts as soon as the downloads are over.
    Ready(PathBuf),
    /// Why it did not work.
    Failed(String),
}

impl UpdateWindow {
    pub fn new(version: String) -> Self {
        Self {
            version,
            step: UpdateStep::Offer,
            later: false,
            opened: Opened::now(),
        }
    }

    /// Whether there is something to answer.
    pub fn asks(&self) -> bool {
        matches!(self.step, UpdateStep::Offer | UpdateStep::Failed(_))
    }
}
