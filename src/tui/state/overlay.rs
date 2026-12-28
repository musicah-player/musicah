//! Windows over the main view.

use std::collections::HashSet;

use crate::i18n::{self, HelpEntry, HelpScope, Language};
use crate::track_details::TrackDetails;
use crate::types::TrackInfo;

use super::search::SearchMode;
use super::{AppState, Pane};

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
    Help {
        filter: String,
        scroll: usize,
    },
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

    pub fn open_help(&mut self) {
        self.overlay = Overlay::Help {
            filter: String::new(),
            scroll: 0,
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

    /// Help rows matching `filter`, grouped by section with the sections about
    /// the focused pane first.
    pub fn filtered_help(lang: Language, filter: &str, pane: Pane) -> Vec<&'static HelpEntry> {
        use HelpScope::{General, List, Navigation, Playback, Playlist, Queue, Search, Track};
        let order = match pane {
            Pane::Library => [
                Navigation, Playlist, Search, Playback, Track, List, Queue, General,
            ],
            Pane::Main => [
                Track, List, Search, Playback, Navigation, Playlist, Queue, General,
            ],
            Pane::Queue => [
                Queue, Track, Playback, Search, Navigation, List, Playlist, General,
            ],
        };
        let text = i18n::text(lang);
        let needle = filter.trim().to_lowercase();
        let mut entries: Vec<&'static HelpEntry> = text
            .help
            .iter()
            .filter(|e| {
                needle.is_empty()
                    || e.keys.to_lowercase().contains(&needle)
                    || e.action.to_lowercase().contains(&needle)
                    || e.scope.label(text).to_lowercase().contains(&needle)
            })
            .collect();
        entries.sort_by_key(|e| order.iter().position(|scope| *scope == e.scope));
        entries
    }
}
