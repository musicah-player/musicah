//! What the interface shows: views, selection, queue and open windows.
//!
//! No terminal and no threads here, so that every change can be tested.

mod activity;
mod help;
mod imports;
mod lyrics;
mod navigation;
mod overlay;
mod search;
mod selection;
mod sort_filter;
mod update;
mod view;

pub use activity::ActivityKind;
pub use help::{HelpMode, HelpTab, HelpWindow, KeyRefused, Setting};
pub use imports::{Imports, SongChoice};
pub use lyrics::{LyricsScroll, LyricsState, LyricsText, PanesShown};
pub use overlay::Overlay;
pub use search::SearchMode;
pub use selection::PreviewTarget;
pub use update::{Opened, UpdateStep, UpdateWindow};
pub use view::{
    AlbumListKind, ArtistEntry, ArtistListKind, ArtistSection, MainView, TrackListKind, TrackRow,
};

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::config::{Config, SearchSource};
use crate::i18n::{self, Language};
use crate::keymap::Keymap;
use crate::library::{LibraryTrack, PlaylistSummary};
use crate::queue::Queue;
use crate::tui::sort::SortSpec;
use crate::types::{TrackInfo, TrackRef};

use activity::Activity;
use view::ViewSnapshot;

/// Active focus pane in the 3-column layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Library,
    Main,
    Queue,
}

impl Pane {
    pub fn next(self) -> Self {
        match self {
            Pane::Library => Pane::Main,
            Pane::Main => Pane::Queue,
            Pane::Queue => Pane::Library,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Pane::Library => Pane::Queue,
            Pane::Main => Pane::Library,
            Pane::Queue => Pane::Main,
        }
    }
}

/// Items listed in the left Library pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavItem {
    Favorites,
    SavedAlbums,
    Artists,
    LocalFiles,
    RecentlyPlayed,
    MostPlayed,
    Search,
    Playlist(PlaylistSummary),
}

/// Most removals that `u` can take back.
const MAX_UNDO: usize = 20;

const TOAST_DURATION: Duration = Duration::from_secs(4);

/// A removal that `u` can take back.
#[derive(Clone, Debug)]
pub enum UndoAction {
    QueueRemoved {
        index: usize,
        track: Box<TrackInfo>,
        was_current: bool,
    },
    /// With the playlist it followed.
    QueueCleared(Box<Queue>, Option<i64>),
    PlaylistRemoved {
        playlist_id: i64,
        position: usize,
        track: Box<TrackInfo>,
    },
}

/// Full in-memory state of the TUI.
pub struct AppState {
    pub language: Language,
    pub pane: Pane,
    pub nav_items: Vec<NavItem>,
    pub nav_selected: usize,
    pub main_view: MainView,
    pub main_selected: usize,
    /// Drill-down history of main views (e.g. Search → Album), newest last.
    /// Root views (Library sections, search results) clear it.
    pub nav_stack: Vec<ViewSnapshot>,
    /// Per-view sort specifications persisted in `session.toml`.
    pub view_sorts: HashMap<String, SortSpec>,
    /// Live case-insensitive substring filter applied to the current Main view.
    pub view_filter: String,
    /// When `true`, track lists only show local files or verified downloads.
    pub offline_only: bool,
    /// Submitted search queries for this session, oldest first, de-duplicated.
    pub search_history: Vec<String>,
    pub queue: Queue,
    pub queue_selected: usize,
    /// Removals that can be undone, newest last.
    pub undo: Vec<UndoAction>,
    /// Where the current queue entry was left in the previous session, until
    /// something plays.
    pub resume: Option<Duration>,
    pub show_meters: bool,
    /// Only queue and cover, as long as the queue is the focused pane.
    pub compact: bool,
    pub lyrics: LyricsState,
    pub panes_shown: Cell<PanesShown>,
    pub keymap: Keymap,
    /// The settings as they are now, also those good from the next start.
    pub settings: Config,
    /// Audio outputs to choose from, read when the settings are opened.
    pub outputs: Vec<String>,
    /// Local music folder as shown to the user.
    pub music_dir: String,
    /// Largest useful scroll of the open window, measured while drawing.
    pub window_max_scroll: Cell<u16>,
    pub playlists: Vec<PlaylistSummary>,
    pub imports: Imports,
    /// Playlist still being imported that the queue was made from: it grows with
    /// it.
    pub queue_follows: Option<i64>,
    /// The queue came to its end before the next song of that playlist.
    pub queue_waits: bool,
    pub favorite_refs: HashSet<TrackRef>,
    /// Online tracks that have a verified downloaded copy on disk.
    pub downloaded_refs: HashMap<TrackRef, PathBuf>,
    /// Online tracks currently queued or downloading in the background pool.
    pub pending_downloads: HashSet<TrackRef>,
    pub download_batch_total: usize,
    pub download_batch_done: usize,
    pub download_batch_failed: usize,
    pub overlay: Overlay,
    pub default_search_mode: SearchMode,
    /// Number of the SoundCloud search in progress, and title of the results it
    /// adds to.
    pub awaiting_soundcloud: Option<(u64, String)>,
    activities: Vec<Activity>,
    last_activity: u64,
    /// Track being fetched or retried.
    pub starting: Option<Box<TrackInfo>>,
    /// What is going on with `starting`.
    pub starting_message: Option<String>,
    pub toast: Option<String>,
    /// It says that something is missing, in red.
    pub toast_is_alert: bool,
    toast_until: Option<Instant>,
    /// This copy can install a new version of musicah.
    pub updates_itself: bool,
    pub should_quit: bool,
}

impl AppState {
    pub fn new(default_source: SearchSource, language: Language) -> Self {
        let t = i18n::text(language);
        let mut state = Self {
            language,
            pane: Pane::Library,
            nav_items: Vec::new(),
            nav_selected: 0,
            main_view: MainView::track_list(t.nav_favorites, TrackListKind::Favorites, Vec::new()),
            main_selected: 0,
            nav_stack: Vec::new(),
            view_sorts: HashMap::new(),
            view_filter: String::new(),
            offline_only: false,
            search_history: Vec::new(),
            queue: Queue::new(),
            queue_selected: 0,
            undo: Vec::new(),
            resume: None,
            show_meters: true,
            compact: false,
            lyrics: LyricsState::default(),
            panes_shown: Cell::default(),
            keymap: Keymap::default(),
            settings: Config::default(),
            outputs: Vec::new(),
            music_dir: "~/Music".into(),
            window_max_scroll: Cell::new(0),
            imports: Imports::default(),
            queue_follows: None,
            queue_waits: false,
            playlists: Vec::new(),
            favorite_refs: HashSet::new(),
            downloaded_refs: HashMap::new(),
            pending_downloads: HashSet::new(),
            download_batch_total: 0,
            download_batch_done: 0,
            download_batch_failed: 0,
            overlay: Overlay::None,
            default_search_mode: SearchMode::from_config_default(default_source),
            awaiting_soundcloud: None,
            activities: Vec::new(),
            last_activity: 0,
            starting_message: None,
            starting: None,
            toast: None,
            toast_is_alert: false,
            toast_until: None,
            updates_itself: false,
            should_quit: false,
        };
        state.rebuild_nav();
        state
    }

    pub fn rebuild_nav(&mut self) {
        let mut items = vec![
            NavItem::Favorites,
            NavItem::SavedAlbums,
            NavItem::Artists,
            NavItem::LocalFiles,
            NavItem::RecentlyPlayed,
            NavItem::MostPlayed,
            NavItem::Search,
        ];
        for playlist in &self.playlists {
            items.push(NavItem::Playlist(playlist.clone()));
        }
        let selected = self.nav_items.get(self.nav_selected).and_then(|selected| {
            items.iter().position(|item| match (item, selected) {
                (NavItem::Playlist(a), NavItem::Playlist(b)) => a.id == b.id,
                (item, selected) => item == selected,
            })
        });
        self.nav_items = items;
        self.nav_selected = selected
            .unwrap_or(self.nav_selected)
            .min(self.nav_items.len() - 1);
    }

    pub fn set_toast(&mut self, message: impl Into<String>) {
        self.set_toast_for(message, TOAST_DURATION);
    }

    pub fn set_toast_for(&mut self, message: impl Into<String>, duration: Duration) {
        self.toast = Some(message.into());
        self.toast_is_alert = false;
        self.toast_until = Some(Instant::now() + duration);
    }

    pub fn show_db_error(&mut self, err: &crate::Error) {
        let t = i18n::text(self.language);
        self.set_toast(format!("{}: {err}", t.toast_db_error));
    }

    /// Hides the toast when its time is over.
    pub fn expire_toast(&mut self, now: Instant) {
        if self.toast_until.is_some_and(|until| now >= until) {
            self.toast = None;
            self.toast_until = None;
        }
    }

    pub fn set_playlists(&mut self, playlists: Vec<PlaylistSummary>) {
        if let Overlay::AddToPlaylist { selected, .. } = &mut self.overlay {
            // Stay on the same playlist, or on the last row, "new playlist".
            *selected = self
                .playlists
                .get(*selected)
                .and_then(|chosen| {
                    playlists
                        .iter()
                        .position(|playlist| playlist.id == chosen.id)
                })
                .unwrap_or(playlists.len());
        }
        self.playlists = playlists;
        self.rebuild_nav();
    }

    /// Plays a new track list from `start`; queue removals can no longer be
    /// undone. Returns the track to start.
    pub fn replace_queue(&mut self, tracks: Vec<TrackInfo>, start: usize) -> Option<TrackInfo> {
        self.forget_queue_undo();
        self.abandon_play();
        let first = self.queue.set_tracks(tracks, start).cloned();
        self.queue_follows = None;
        self.queue_selected = self.queue.current_index().unwrap_or(0);
        first
    }

    /// Like [`Self::replace_queue`], in random order.
    pub fn replace_queue_shuffled(&mut self, tracks: Vec<TrackInfo>) -> Option<TrackInfo> {
        self.forget_queue_undo();
        self.abandon_play();
        let first = self.queue.set_tracks_shuffled(tracks).cloned();
        self.queue_follows = None;
        self.queue_selected = self.queue.current_index().unwrap_or(0);
        first
    }

    /// The queue, just made from this playlist, grows with it as long as songs are
    /// to come.
    pub fn let_queue_follow(&mut self, playlist_id: Option<i64>) {
        self.queue_follows = playlist_id.filter(|id| self.imports.pending(*id).is_some());
    }

    /// The playlist on screen, unless only a part of it is shown.
    pub fn whole_playlist_shown(&self) -> Option<i64> {
        let whole = self.view_filter.trim().is_empty();
        self.current_playlist_id().filter(|_| whole)
    }

    /// A song of a playlist being imported was found: it goes to the queue that
    /// follows the playlist. Returns it if the music was waiting for it.
    pub fn follow_import(&mut self, playlist_id: i64, track: TrackInfo) -> Option<TrackInfo> {
        let wanted = !self.offline_only || self.is_downloaded(&track.track_ref);
        if self.queue_follows != Some(playlist_id) || !wanted {
            return None;
        }
        self.queue.push(track);
        std::mem::take(&mut self.queue_waits).then(|| self.queue.advance_auto().cloned())?
    }

    fn forget_queue_undo(&mut self) {
        self.undo
            .retain(|action| matches!(action, UndoAction::PlaylistRemoved { .. }));
    }

    pub fn push_undo(&mut self, action: UndoAction) {
        if self.undo.len() == MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(action);
    }

    pub fn set_favorites_cache(&mut self, tracks: &[LibraryTrack]) {
        self.favorite_refs = tracks.iter().map(|t| t.info.track_ref.clone()).collect();
    }

    pub fn is_favorite(&self, track_ref: &TrackRef) -> bool {
        self.favorite_refs.contains(track_ref)
    }

    pub fn is_downloaded(&self, track_ref: &TrackRef) -> bool {
        self.downloaded_refs.contains_key(track_ref)
    }

    pub fn is_downloading(&self, track_ref: &TrackRef) -> bool {
        self.pending_downloads.contains(track_ref)
    }

    /// Returns `(completed, total)` while a download batch is active.
    pub fn download_progress(&self) -> Option<(usize, usize)> {
        if self.pending_downloads.is_empty() || self.download_batch_total == 0 {
            None
        } else {
            Some((
                self.download_batch_done + self.download_batch_failed,
                self.download_batch_total,
            ))
        }
    }

    pub fn modal_open(&self) -> bool {
        self.overlay != Overlay::None
    }

    pub fn selected_nav(&self) -> Option<&NavItem> {
        self.nav_items.get(self.nav_selected)
    }
}

#[cfg(test)]
mod tests;
