//! Windows over the main view.

use std::collections::HashSet;

use crate::track_details::TrackDetails;
use crate::types::TrackInfo;

use super::search::SearchMode;
use super::{AppState, HelpWindow};

/// Active modal popup over the 3-column layout.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Overlay {
    #[default]
    None,
    Search {
        query: String,
        mode: SearchMode,
        /// Position while browsing [`AppState::search_history`] with ↑/↓.
        history_pos: Option<usize>,
    },
    NewPlaylist {
        name: String,
        /// Track to put in the playlist as soon as it exists.
        add_track: Option<Box<TrackInfo>>,
    },
    RenamePlaylist {
        id: i64,
        name: String,
    },
    SaveQueueAsPlaylist {
        name: String,
    },
    FilterList {
        query: String,
        /// Filter value active before opening the dialog (restored on Esc).
        previous: String,
    },
    ImportPlaylist {
        path: String,
    },
    AddToPlaylist {
        track: Box<TrackInfo>,
        selected: usize,
        /// Playlist IDs that already contain `track` (shown with a `✓` marker).
        existing_playlists: HashSet<i64>,
    },
    TrackInfo {
        track: Box<TrackInfo>,
        play_count: u64,
        is_favorite: bool,
        details: Option<Box<TrackDetails>>,
        loading: bool,
        error: Option<String>,
        scroll: u16,
    },
    Help(HelpWindow),
    /// Asks before deleting a playlist (`y`/`Enter` confirm, `n`/`Esc` cancel).
    ConfirmDeletePlaylist {
        id: i64,
        name: String,
        track_count: usize,
    },
}

impl AppState {
    pub fn open_search(&mut self) {
        self.overlay = Overlay::Search {
            query: String::new(),
            mode: self.default_search_mode,
            history_pos: None,
        };
    }

    pub fn open_track_info(&mut self, track: TrackInfo, play_count: u64, is_favorite: bool) {
        self.overlay = Overlay::TrackInfo {
            track: Box::new(track),
            play_count,
            is_favorite,
            details: None,
            loading: true,
            error: None,
            scroll: 0,
        };
    }
}
