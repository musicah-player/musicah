//! The lyrics of the playing track, and where they are shown.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use crate::lyrics::Lyrics;
use crate::types::TrackRef;

use super::{AppState, Pane};

/// How long "no lyrics" stays on screen.
const ALERT_DURATION: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum LyricsText {
    /// Nothing is playing, or nobody asked for them yet.
    #[default]
    None,
    Loading,
    Found(Arc<Lyrics>),
    Missing,
}

#[derive(Debug, Default)]
pub struct LyricsState {
    /// In the place of the queue.
    pub beside: bool,
    /// Also while the queue is the focused pane, until it is used.
    pub over_queue: bool,
    /// On the whole window with a large cover, as long as the focused pane is
    /// the queue.
    pub full: bool,
    /// The track they were asked for.
    pub track: Option<TrackRef>,
    pub text: LyricsText,
    /// The collection did not answer the last time, and the user knows.
    pub unreachable: bool,
    /// Kept while drawing.
    pub scroll: Cell<LyricsScroll>,
}

/// The first row shown, which moves towards the line being sung.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LyricsScroll {
    pub first_row: i32,
    /// The width the rows were cut for; 0 when nothing was drawn yet.
    pub width: u16,
    pub moving: bool,
}

/// How many panes fit in the window, measured while drawing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanesShown {
    One,
    Two,
    #[default]
    Three,
}

impl LyricsState {
    pub fn is_on(&self) -> bool {
        self.beside || self.full
    }

    /// Without lyrics the queue stays where it is.
    fn has_text(&self) -> bool {
        self.is_on() && matches!(self.text, LyricsText::Loading | LyricsText::Found(_))
    }

    /// The lyrics being followed, if there are any.
    pub fn found(&self) -> Option<&Lyrics> {
        match &self.text {
            LyricsText::Found(lyrics) if self.is_on() => Some(lyrics),
            _ => None,
        }
    }
}

impl AppState {
    /// Whether the queue is shown without the other panes.
    fn queue_alone(&self) -> bool {
        self.compact || self.lyrics.full || self.panes_shown.get() == PanesShown::One
    }

    /// Whether lyrics take the place of the queue. Next to other panes, the
    /// queue comes back when it is used: nobody should change it without seeing
    /// it.
    pub fn lyrics_replace_queue(&self) -> bool {
        let free = self.pane != Pane::Queue || self.lyrics.over_queue;
        self.lyrics.has_text() && (free || self.queue_alone())
    }

    /// Shows again the queue that is about to be used. `false` when there is no
    /// place for it.
    pub fn uncover_queue(&mut self) -> bool {
        self.lyrics.over_queue = false;
        !self.queue_hidden()
    }

    /// Whether the focused pane is a queue that lyrics are hiding.
    pub fn queue_hidden(&self) -> bool {
        self.pane == Pane::Queue && self.lyrics_replace_queue()
    }

    /// Whether the user has the lyrics in front, or would if there were any.
    fn lyrics_in_view(&self) -> bool {
        self.lyrics.full
            || self.lyrics.beside
                && match (self.queue_alone(), self.panes_shown.get()) {
                    (true, _) => self.pane == Pane::Queue,
                    (_, PanesShown::Two) if self.pane == Pane::Library => false,
                    _ => self.pane != Pane::Queue || self.lyrics.over_queue,
                }
    }

    /// Shows the lyrics in the place of the queue, or the queue again. Returns
    /// whether they are on.
    pub fn toggle_lyrics(&mut self) -> bool {
        let show = self.lyrics.full || !self.lyrics_in_view();
        let was_full = std::mem::take(&mut self.lyrics.full);
        self.lyrics.beside = show;
        self.lyrics.over_queue = show && !was_full && self.pane == Pane::Queue;
        if was_full {
            self.leave_full_lyrics();
        } else if show {
            match self.panes_shown.get() {
                PanesShown::One => self.pane = Pane::Queue,
                PanesShown::Two if self.pane == Pane::Library => self.pane = Pane::Main,
                _ => {}
            }
        }
        if show {
            self.ask_lyrics_again();
        }
        show
    }

    /// Shows the lyrics on the whole window, or goes back.
    pub fn toggle_full_lyrics(&mut self) {
        if self.lyrics.full {
            self.close_full_lyrics();
        } else {
            self.lyrics.full = true;
            self.pane = Pane::Queue;
            self.ask_lyrics_again();
        }
    }

    pub fn close_full_lyrics(&mut self) {
        self.lyrics.full = false;
        self.leave_full_lyrics();
    }

    fn leave_full_lyrics(&mut self) {
        let to_queue = self.compact || self.lyrics.beside && self.queue_alone();
        self.pane = if to_queue { Pane::Queue } else { Pane::Main };
    }

    /// Who opens them wants to know that they are missing, also a second time.
    fn ask_lyrics_again(&mut self) {
        if self.lyrics.text == LyricsText::Missing {
            self.lyrics.track = None;
            self.lyrics.unreachable = false;
        }
    }

    /// Says in red, for a while, why there are no lyrics.
    pub fn lyrics_missing(&mut self, why: &str) {
        self.lyrics.text = LyricsText::Missing;
        self.set_toast_for(why, ALERT_DURATION);
        self.toast_is_alert = true;
    }

    /// Says it once: without a network, it would come back at every track.
    pub fn lyrics_unreachable(&mut self, why: &str) {
        if self.lyrics.unreachable {
            self.lyrics.text = LyricsText::Missing;
        } else {
            self.lyrics.unreachable = true;
            self.lyrics_missing(why);
        }
    }

    pub fn lyrics_found(&mut self, lyrics: Arc<Lyrics>) {
        self.lyrics.text = LyricsText::Found(lyrics);
        self.lyrics.unreachable = false;
        self.lyrics.scroll.set(LyricsScroll::default());
    }
}
