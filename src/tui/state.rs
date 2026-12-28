//! Pure TUI state machine (nav, tracks, album view, search, overlays, help).
//!
//! Kept free of terminal I/O and threads so navigation and transitions are
//! unit-tested directly without a real TTY.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::catalog::{AlbumWithTracks, ArtistPage, ArtistSummary};
use crate::config::SearchSource;
use crate::covers::CoverKey;
use crate::i18n::{self, HelpEntry, HelpScope, Language};
use crate::library::{AlbumInfo, LibraryTrack, PlaylistSummary};
use crate::queue::Queue;
use crate::track_details::TrackDetails;
use crate::tui::sort::{SortDir, SortKey, SortSpec};
use crate::types::{TrackInfo, TrackRef};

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

impl NavItem {}

/// Search backend selected inside the `/` search modal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchMode {
    #[default]
    BestAll,
    YouTubeMusicSongs,
    YouTubeMusicAlbums,
    YouTubeMusicArtists,
    YouTube,
    SoundCloud,
    Library,
}

impl SearchMode {
    /// Every mode in pill order (as shown in the `/` modal).
    pub const ALL: [SearchMode; 7] = [
        SearchMode::BestAll,
        SearchMode::YouTubeMusicSongs,
        SearchMode::YouTubeMusicAlbums,
        SearchMode::YouTubeMusicArtists,
        SearchMode::YouTube,
        SearchMode::SoundCloud,
        SearchMode::Library,
    ];

    pub fn from_config_default(src: SearchSource) -> Self {
        match src {
            SearchSource::YouTubeMusic => SearchMode::BestAll,
            SearchSource::YouTube => SearchMode::YouTube,
            SearchSource::SoundCloud => SearchMode::SoundCloud,
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn label(self, lang: Language) -> &'static str {
        let t = i18n::text(lang);
        match self {
            SearchMode::BestAll => t.search_best_all,
            SearchMode::YouTubeMusicSongs => t.search_ytm_songs,
            SearchMode::YouTubeMusicAlbums => t.search_ytm_albums,
            SearchMode::YouTubeMusicArtists => t.search_ytm_artists,
            SearchMode::YouTube => t.search_youtube,
            SearchMode::SoundCloud => t.search_soundcloud,
            SearchMode::Library => t.search_library,
        }
    }

    /// Compact label for the pill row in the search modal.
    pub fn pill(self, lang: Language) -> &'static str {
        let t = i18n::text(lang);
        match self {
            SearchMode::BestAll => t.pill_best,
            SearchMode::YouTubeMusicSongs => t.pill_songs,
            SearchMode::YouTubeMusicAlbums => t.pill_albums,
            SearchMode::YouTubeMusicArtists => t.pill_artists,
            SearchMode::YouTube => "YT",
            SearchMode::SoundCloud => "SC",
            SearchMode::Library => t.pill_library,
        }
    }
}

/// Maximum number of remembered search queries (most recent last).
pub const MAX_SEARCH_HISTORY: usize = 50;

/// Section of an artist page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtistSection {
    TopSongs,
    Albums,
    Singles,
}

/// A selectable row of an artist page. Section headings are drawn by the UI
/// between rows of different sections and are never selectable.
#[derive(Clone, Debug, PartialEq)]
pub enum ArtistEntry {
    Song(TrackInfo),
    Album {
        info: AlbumInfo,
        section: ArtistSection,
    },
    /// Lazy "Show all" row for a truncated shelf.
    ShowAll(ArtistSection),
}

impl ArtistEntry {
    pub fn section(&self) -> ArtistSection {
        match self {
            ArtistEntry::Song(_) => ArtistSection::TopSongs,
            ArtistEntry::Album { section, .. } | ArtistEntry::ShowAll(section) => *section,
        }
    }
}

/// Flattens an artist page into selectable rows, in section order.
pub fn artist_entries(page: &ArtistPage) -> Vec<ArtistEntry> {
    let mut entries: Vec<ArtistEntry> = page
        .top_songs
        .iter()
        .cloned()
        .map(ArtistEntry::Song)
        .collect();
    if page.more_songs.is_some() {
        entries.push(ArtistEntry::ShowAll(ArtistSection::TopSongs));
    }
    for (albums, more, section) in [
        (&page.albums, &page.more_albums, ArtistSection::Albums),
        (&page.singles, &page.more_singles, ArtistSection::Singles),
    ] {
        entries.extend(
            albums
                .iter()
                .cloned()
                .map(|info| ArtistEntry::Album { info, section }),
        );
        if more.is_some() {
            entries.push(ArtistEntry::ShowAll(section));
        }
    }
    entries
}

/// Identity of a track list: decides which actions apply (`b` on albums, `d`
/// on playlists), how the view is refreshed and which sort preference it uses.
/// Replaces fragile title-string matching.
#[derive(Clone, Debug, PartialEq)]
pub enum TrackListKind {
    Favorites,
    LocalFiles,
    RecentlyPlayed,
    MostPlayed,
    Playlist {
        id: i64,
    },
    /// An album tracklist; carries the album so `[b]` can save/unsave it.
    Album(AlbumInfo),
    /// Search results (online, best-of or library search) and imports.
    Results,
}

impl TrackListKind {
    /// Stable bucket key for persisted sort preferences (`session.toml`).
    pub fn sort_bucket(&self) -> &'static str {
        match self {
            TrackListKind::Favorites => "favorites",
            TrackListKind::LocalFiles => "local_files",
            TrackListKind::RecentlyPlayed => "recently_played",
            TrackListKind::MostPlayed => "most_played",
            TrackListKind::Playlist { .. } => "playlist",
            TrackListKind::Album(_) => "album",
            TrackListKind::Results => "results",
        }
    }
}

/// Identity of an album list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlbumListKind {
    Saved,
    Results,
}

impl AlbumListKind {
    pub fn sort_bucket(self) -> &'static str {
        match self {
            AlbumListKind::Saved => "saved_albums",
            AlbumListKind::Results => "album_results",
        }
    }
}

/// Identity of an artist list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtistListKind {
    Library,
    Results,
}

/// One row of a track list: the track plus per-row metadata that survives
/// in-memory sorting/filtering (notably the real playlist position).
#[derive(Clone, Debug, PartialEq)]
pub struct TrackRow {
    pub info: TrackInfo,
    /// Stored 0-based position inside the playlist (`Some` only in playlists).
    /// Always use this — never the visual index — to edit playlist entries.
    pub playlist_position: Option<usize>,
    pub play_count: u64,
    /// When the track was added to Favorites (Unix nanos), if known.
    pub added_at: Option<i64>,
    /// Last recorded play (Unix nanos), if known.
    pub last_played_at: Option<i64>,
}

impl TrackRow {
    /// A row with no library metadata (search results, album tracklists…).
    pub fn new(info: TrackInfo) -> Self {
        Self {
            info,
            playlist_position: None,
            play_count: 0,
            added_at: None,
            last_played_at: None,
        }
    }

    pub fn from_library(track: LibraryTrack) -> Self {
        Self {
            info: track.info,
            playlist_position: None,
            play_count: track.play_count,
            added_at: track.favorited_at,
            last_played_at: track.last_played_at,
        }
    }

    pub fn playlist_entry(position: usize, track: LibraryTrack) -> Self {
        Self {
            playlist_position: Some(position),
            ..Self::from_library(track)
        }
    }

    pub fn from_infos(infos: Vec<TrackInfo>) -> Vec<Self> {
        infos.into_iter().map(Self::new).collect()
    }

    pub fn from_library_tracks(tracks: Vec<LibraryTrack>) -> Vec<Self> {
        tracks.into_iter().map(Self::from_library).collect()
    }
}

/// What the main (center-bottom) panel is currently showing.
#[derive(Clone, Debug)]
pub enum MainView {
    TrackList {
        title: String,
        kind: TrackListKind,
        /// Unfiltered rows in their source order.
        all_rows: Vec<TrackRow>,
        /// Visible rows after active filters and sort.
        rows: Vec<TrackRow>,
    },
    AlbumList {
        title: String,
        kind: AlbumListKind,
        /// Unfiltered albums in their source order.
        all_albums: Vec<AlbumSummary>,
        /// Visible albums after active filter and sort.
        albums: Vec<AlbumSummary>,
    },
    /// Artist search results or Library Artists view.
    ArtistList {
        title: String,
        kind: ArtistListKind,
        all_artists: Vec<ArtistSummary>,
        artists: Vec<ArtistSummary>,
    },
    /// An online or local-library artist page (top songs, albums, singles & EPs).
    Artist {
        page: Box<ArtistPage>,
        entries: Vec<ArtistEntry>,
        /// Section whose "Show all" expansion is in flight.
        loading: Option<ArtistSection>,
    },
}

impl MainView {
    pub fn track_list(title: impl Into<String>, kind: TrackListKind, rows: Vec<TrackRow>) -> Self {
        MainView::TrackList {
            title: title.into(),
            kind,
            all_rows: rows.clone(),
            rows,
        }
    }

    pub fn album_list(
        title: impl Into<String>,
        kind: AlbumListKind,
        albums: Vec<AlbumSummary>,
    ) -> Self {
        MainView::AlbumList {
            title: title.into(),
            kind,
            all_albums: albums.clone(),
            albums,
        }
    }

    pub fn artist_list(
        title: impl Into<String>,
        kind: ArtistListKind,
        artists: Vec<ArtistSummary>,
    ) -> Self {
        MainView::ArtistList {
            title: title.into(),
            kind,
            all_artists: artists.clone(),
            artists,
        }
    }

    pub fn artist(page: ArtistPage) -> Self {
        let entries = artist_entries(&page);
        MainView::Artist {
            page: Box::new(page),
            entries,
            loading: None,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            MainView::TrackList { rows, .. } => rows.len(),
            MainView::AlbumList { albums, .. } => albums.len(),
            MainView::ArtistList { artists, .. } => artists.len(),
            MainView::Artist { entries, .. } => entries.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A main view saved on the navigation stack together with its selection and
/// filter, so `Backspace`/`Esc` restores exactly where the user was.
#[derive(Clone, Debug)]
pub struct ViewSnapshot {
    pub view: MainView,
    pub selected: usize,
    pub filter: String,
}

/// Upper bound on drill-down depth; the oldest entries are dropped beyond it.
pub const MAX_NAV_DEPTH: usize = 32;

/// An album entry shown in an album list (saved albums or search results).
#[derive(Clone, Debug)]
pub struct AlbumSummary {
    pub info: AlbumInfo,
    /// Full tracklist if already fetched (e.g. from search results).
    pub tracks: Option<Vec<TrackInfo>>,
}

impl From<AlbumWithTracks> for AlbumSummary {
    fn from(value: AlbumWithTracks) -> Self {
        Self {
            info: value.album,
            tracks: Some(value.tracks),
        }
    }
}

/// What cover artwork should be previewed in the bottom-right panel under Queue.
#[derive(Clone, Debug)]
pub enum PreviewTarget {
    Track(Box<TrackInfo>),
    Album {
        title: String,
        artist: Option<String>,
        cover_url: String,
    },
}

impl PreviewTarget {
    pub fn key(&self) -> CoverKey {
        match self {
            PreviewTarget::Track(track) => CoverKey::Track(track.track_ref.clone()),
            PreviewTarget::Album { cover_url, .. } => CoverKey::Url(cover_url.clone()),
        }
    }

    pub fn caption_parts(&self) -> (String, String) {
        match self {
            PreviewTarget::Track(track) => {
                let sub = match (&track.artist, &track.album) {
                    (Some(a), Some(al)) if !al.eq_ignore_ascii_case(&track.title) => {
                        format!("{a} · {al}")
                    }
                    (Some(a), _) => a.clone(),
                    (None, Some(al)) => al.clone(),
                    (None, None) => String::new(),
                };
                (track.title.clone(), sub)
            }
            PreviewTarget::Album { title, artist, .. } => {
                (title.clone(), artist.clone().unwrap_or_default())
            }
        }
    }
}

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

/// Most removals that `u` can take back.
const MAX_UNDO: usize = 20;

const TOAST_DURATION: Duration = Duration::from_secs(4);

/// What happens to a background activity, and to its result, when the user
/// opens another view in the meantime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    /// Its result is a new view: moving elsewhere means giving up on it.
    Page,
    /// A change to the library: it always completes, and its result is shown
    /// only if the user is still waiting for it.
    Library,
    /// Its result is played: playing something else means giving up on it.
    Play,
    /// Never changes the view.
    Background,
}

/// Something running in the background, announced on screen.
#[derive(Clone, Debug)]
struct Activity {
    id: u64,
    kind: ActivityKind,
    message: String,
}

/// A removal that `u` can take back.
#[derive(Clone, Debug)]
pub enum UndoAction {
    QueueRemoved {
        index: usize,
        track: Box<TrackInfo>,
        was_current: bool,
    },
    QueueCleared(Box<Queue>),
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
    /// Local music folder as shown to the user.
    pub music_dir: String,
    /// Largest useful help scroll, measured while drawing.
    pub help_max_scroll: Cell<usize>,
    /// The same for the Track Info modal.
    pub track_info_max_scroll: Cell<u16>,
    pub playlists: Vec<PlaylistSummary>,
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
    activities: Vec<Activity>,
    last_activity: u64,
    /// Track being fetched or retried.
    pub starting: Option<Box<TrackInfo>>,
    /// What is going on with `starting`.
    pub starting_message: Option<String>,
    pub toast: Option<String>,
    toast_until: Option<Instant>,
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
            music_dir: "~/Music".into(),
            help_max_scroll: Cell::new(0),
            track_info_max_scroll: Cell::new(0),
            playlists: Vec::new(),
            favorite_refs: HashSet::new(),
            downloaded_refs: HashMap::new(),
            pending_downloads: HashSet::new(),
            download_batch_total: 0,
            download_batch_done: 0,
            download_batch_failed: 0,
            overlay: Overlay::None,
            default_search_mode: SearchMode::from_config_default(default_source),
            activities: Vec::new(),
            last_activity: 0,
            starting_message: None,
            starting: None,
            toast: None,
            toast_until: None,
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

    /// Announces a background activity. The returned id goes with its job.
    pub fn begin_activity(&mut self, kind: ActivityKind, message: String) -> u64 {
        match kind {
            ActivityKind::Page => self.abandon_page(),
            ActivityKind::Play => self.abandon_play(),
            ActivityKind::Library | ActivityKind::Background => {}
        }
        self.last_activity += 1;
        self.activities.push(Activity {
            id: self.last_activity,
            kind,
            message,
        });
        self.last_activity
    }

    /// Ends an activity. `None` if the user gave up on it.
    pub fn finish_activity(&mut self, id: u64) -> Option<ActivityKind> {
        let index = self
            .activities
            .iter()
            .position(|activity| activity.id == id)?;
        Some(self.activities.remove(index).kind)
    }

    /// The user moved on: nothing in progress may change the view any more.
    pub fn abandon_page(&mut self) {
        self.activities
            .retain(|activity| activity.kind != ActivityKind::Page);
        for activity in &mut self.activities {
            if activity.kind == ActivityKind::Library {
                activity.kind = ActivityKind::Background;
            }
        }
    }

    /// The user chose what to play: nothing in progress may replace it.
    pub fn abandon_play(&mut self) {
        self.activities
            .retain(|activity| activity.kind != ActivityKind::Play);
    }

    pub fn set_toast(&mut self, message: impl Into<String>) {
        self.set_toast_for(message, TOAST_DURATION);
    }

    pub fn set_toast_for(&mut self, message: impl Into<String>, duration: Duration) {
        self.toast = Some(message.into());
        self.toast_until = Some(Instant::now() + duration);
    }

    /// Hides the toast when its time is over.
    pub fn expire_toast(&mut self, now: Instant) {
        if self.toast_until.is_some_and(|until| now >= until) {
            self.toast = None;
            self.toast_until = None;
        }
    }

    /// The latest activity in progress.
    pub fn busy_message(&self) -> Option<&str> {
        self.activities
            .last()
            .map(|activity| activity.message.as_str())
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
        self.queue_selected = self.queue.current_index().unwrap_or(0);
        first
    }

    /// Like [`Self::replace_queue`], in random order.
    pub fn replace_queue_shuffled(&mut self, tracks: Vec<TrackInfo>) -> Option<TrackInfo> {
        self.forget_queue_undo();
        self.abandon_play();
        let first = self.queue.set_tracks_shuffled(tracks).cloned();
        self.queue_selected = self.queue.current_index().unwrap_or(0);
        first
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

    pub fn selected_nav(&self) -> Option<&NavItem> {
        self.nav_items.get(self.nav_selected)
    }

    /// Shows a root view: clears the drill-down history and active filter,
    /// then applies any persisted sort and offline filter, landing on row 0.
    pub fn set_root_view(&mut self, view: MainView) {
        self.abandon_page();
        self.nav_stack.clear();
        self.view_filter.clear();
        self.main_view = view;
        if let Some(index) = self.nav_index_of_view() {
            self.nav_selected = index;
        }
        self.apply_view_transform_with(None);
        self.main_selected = 0;
    }

    /// The Library entry the current main view belongs to, so the sidebar
    /// always tells where the user is.
    fn nav_index_of_view(&self) -> Option<usize> {
        let target = match &self.main_view {
            MainView::TrackList { kind, .. } => match kind {
                TrackListKind::Favorites => NavItem::Favorites,
                TrackListKind::LocalFiles => NavItem::LocalFiles,
                TrackListKind::RecentlyPlayed => NavItem::RecentlyPlayed,
                TrackListKind::MostPlayed => NavItem::MostPlayed,
                TrackListKind::Playlist { id } => {
                    return self
                        .nav_items
                        .iter()
                        .position(|item| matches!(item, NavItem::Playlist(p) if p.id == *id));
                }
                TrackListKind::Album(_) | TrackListKind::Results => NavItem::Search,
            },
            MainView::AlbumList {
                kind: AlbumListKind::Saved,
                ..
            } => NavItem::SavedAlbums,
            MainView::ArtistList {
                kind: ArtistListKind::Library,
                ..
            } => NavItem::Artists,
            MainView::AlbumList { .. } | MainView::ArtistList { .. } | MainView::Artist { .. } => {
                NavItem::Search
            }
        };
        self.nav_items.iter().position(|item| *item == target)
    }

    /// Drills into `view`, remembering the current view, selection and filter.
    pub fn push_view(&mut self, view: MainView) {
        self.abandon_page();
        let previous = std::mem::replace(&mut self.main_view, view);
        let prev_filter = std::mem::take(&mut self.view_filter);
        self.nav_stack.push(ViewSnapshot {
            view: previous,
            selected: self.main_selected,
            filter: prev_filter,
        });
        if self.nav_stack.len() > MAX_NAV_DEPTH {
            let excess = self.nav_stack.len() - MAX_NAV_DEPTH;
            self.nav_stack.drain(..excess);
        }
        self.apply_view_transform_with(None);
        self.main_selected = 0;
    }

    /// Returns to the previous view on the stack. `false` if already at root.
    pub fn pop_view(&mut self) -> bool {
        let Some(snapshot) = self.nav_stack.pop() else {
            return false;
        };
        self.abandon_page();
        self.main_view = snapshot.view;
        self.view_filter = snapshot.filter;
        self.apply_view_transform_with(None);
        self.main_selected = snapshot.selected.min(self.main_len().saturating_sub(1));
        true
    }

    /// Replaces the current view with fresh contents of the same view (e.g.
    /// after removing a row), keeping history, active filter/sort and
    /// anchoring on the previously visible row (falling back to a clamped
    /// visual index if that row was removed).
    pub fn refresh_view(&mut self, view: MainView) {
        let anchor = self.current_anchor();
        self.main_view = view;
        self.apply_view_transform_with(anchor);
        self.main_selected = self.main_selected.min(self.main_len().saturating_sub(1));
    }

    /// Selects the row of `track_ref` closest to the current selection, if any.
    pub fn select_nearest(&mut self, track_ref: &TrackRef) {
        let MainView::TrackList { rows, .. } = &self.main_view else {
            return;
        };
        let selected = self.main_selected;
        if let Some((index, _)) = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.info.track_ref == *track_ref)
            .min_by_key(|(index, _)| index.abs_diff(selected))
        {
            self.main_selected = index;
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.nav_stack.is_empty()
    }

    /// Active sort specification for the current view (if sortable).
    pub fn current_sort(&self) -> Option<SortSpec> {
        let bucket = match &self.main_view {
            MainView::TrackList { kind, .. } => kind.sort_bucket(),
            MainView::AlbumList { kind, .. } => kind.sort_bucket(),
            MainView::ArtistList { .. } | MainView::Artist { .. } => return None,
        };
        Some(self.view_sorts.get(bucket).copied().unwrap_or_default())
    }

    /// Cycles the sort key for the current view, applying its sensible default
    /// direction, and re-sorts the view in place.
    pub fn cycle_sort(&mut self) -> Option<SortSpec> {
        let (bucket, next_key) = match &self.main_view {
            MainView::TrackList { kind, .. } => {
                let b = kind.sort_bucket();
                let cur = self.view_sorts.get(b).copied().unwrap_or_default();
                (b, cur.key.next_for_tracks())
            }
            MainView::AlbumList { kind, .. } => {
                let b = kind.sort_bucket();
                let cur = self.view_sorts.get(b).copied().unwrap_or_default();
                (b, cur.key.next_for_albums())
            }
            MainView::ArtistList { .. } | MainView::Artist { .. } => return None,
        };
        let spec = SortSpec {
            key: next_key,
            dir: next_key.default_dir(),
        };
        if spec.key == SortKey::Default {
            self.view_sorts.remove(bucket);
        } else {
            self.view_sorts.insert(bucket.to_string(), spec);
        }
        self.apply_view_transform();
        Some(spec)
    }

    /// Toggles ascending/descending sort direction on the current view.
    /// If the view is currently on `Default`, switches to `Title Desc`.
    pub fn invert_sort(&mut self) -> Option<SortSpec> {
        let bucket = match &self.main_view {
            MainView::TrackList { kind, .. } => kind.sort_bucket(),
            MainView::AlbumList { kind, .. } => kind.sort_bucket(),
            MainView::ArtistList { .. } | MainView::Artist { .. } => return None,
        };
        let cur = self.view_sorts.get(bucket).copied().unwrap_or_default();
        let spec = if cur.key == SortKey::Default {
            SortSpec {
                key: SortKey::Title,
                dir: SortDir::Desc,
            }
        } else {
            SortSpec {
                key: cur.key,
                dir: cur.dir.toggle(),
            }
        };
        self.view_sorts.insert(bucket.to_string(), spec);
        self.apply_view_transform();
        Some(spec)
    }

    /// Updates the live view filter and re-filters the current view.
    pub fn set_view_filter(&mut self, query: String) {
        self.view_filter = query;
        self.apply_view_transform();
    }

    /// Clears the live view filter. Returns `true` if one was active.
    pub fn clear_view_filter(&mut self) -> bool {
        if self.view_filter.is_empty() {
            return false;
        }
        self.view_filter.clear();
        self.apply_view_transform();
        true
    }

    /// Toggles the offline-only filter (`F`) and refreshes visible rows.
    pub fn toggle_offline_only(&mut self) -> bool {
        self.offline_only = !self.offline_only;
        self.apply_view_transform();
        self.offline_only
    }

    /// Whether the current view can be limited to downloaded tracks.
    pub fn supports_offline_filter(&self) -> bool {
        matches!(
            self.main_view,
            MainView::TrackList { .. } | MainView::Artist { .. }
        )
    }

    /// True when a playlist view is showing its unmodified SQL order (required
    /// before manual `J`/`K` reordering).
    pub fn is_natural_playlist_order(&self) -> bool {
        if !self.view_filter.is_empty() || self.offline_only {
            return false;
        }
        let Some(TrackListKind::Playlist { .. }) = self.track_list_kind() else {
            return false;
        };
        self.view_sorts
            .get(TrackListKind::Playlist { id: 0 }.sort_bucket())
            .is_none_or(|s| s.key == SortKey::Default)
    }

    fn current_anchor(&self) -> Option<ViewAnchor> {
        match &self.main_view {
            MainView::TrackList { rows, .. } => rows
                .get(self.main_selected)
                .map(|r| ViewAnchor::Track(r.info.track_ref.clone(), r.playlist_position)),
            MainView::AlbumList { albums, .. } => albums
                .get(self.main_selected)
                .map(|a| ViewAnchor::Album(a.info.id.clone())),
            MainView::ArtistList { artists, .. } => artists
                .get(self.main_selected)
                .map(|a| ViewAnchor::Artist(a.id.clone())),
            MainView::Artist { .. } => None,
        }
    }

    /// Recomputes visible rows/albums/artists from the unfiltered source slice
    /// using `offline_only`, `view_filter`, and `view_sorts`, preserving the
    /// currently visible highlighted item when possible.
    pub fn apply_view_transform(&mut self) {
        let anchor = self.current_anchor();
        self.apply_view_transform_with(anchor);
    }

    fn apply_view_transform_with(&mut self, anchor: Option<ViewAnchor>) {
        let needle = self.view_filter.trim().to_lowercase();
        let offline_only = self.offline_only;
        let downloaded = &self.downloaded_refs;

        match &mut self.main_view {
            MainView::TrackList {
                kind,
                all_rows,
                rows,
                ..
            } => {
                let spec = self
                    .view_sorts
                    .get(kind.sort_bucket())
                    .copied()
                    .unwrap_or_default();

                let mut filtered: Vec<TrackRow> = all_rows
                    .iter()
                    .filter(|row| {
                        if offline_only
                            && !matches!(row.info.track_ref, TrackRef::Local(_))
                            && !downloaded.contains_key(&row.info.track_ref)
                        {
                            return false;
                        }
                        if needle.is_empty() {
                            return true;
                        }
                        row.info.title.to_lowercase().contains(&needle)
                            || row
                                .info
                                .artist
                                .as_deref()
                                .is_some_and(|a| a.to_lowercase().contains(&needle))
                            || row
                                .info
                                .album
                                .as_deref()
                                .is_some_and(|al| al.to_lowercase().contains(&needle))
                    })
                    .cloned()
                    .collect();

                sort_track_rows(&mut filtered, spec);
                *rows = filtered;

                if let Some(ViewAnchor::Track(ref_prev, pos_prev)) = anchor
                    && let Some(idx) = rows.iter().position(|r| {
                        r.info.track_ref == ref_prev && r.playlist_position == pos_prev
                    })
                {
                    self.main_selected = idx;
                } else {
                    self.main_selected = self.main_selected.min(rows.len().saturating_sub(1));
                }
            }
            MainView::AlbumList {
                kind,
                all_albums,
                albums,
                ..
            } => {
                let spec = self
                    .view_sorts
                    .get(kind.sort_bucket())
                    .copied()
                    .unwrap_or_default();

                let mut filtered: Vec<AlbumSummary> = all_albums
                    .iter()
                    .filter(|al| {
                        if needle.is_empty() {
                            return true;
                        }
                        al.info.title.to_lowercase().contains(&needle)
                            || al
                                .info
                                .artist
                                .as_deref()
                                .is_some_and(|a| a.to_lowercase().contains(&needle))
                            || al
                                .info
                                .year
                                .is_some_and(|y| y.to_string().contains(&needle))
                    })
                    .cloned()
                    .collect();

                sort_album_summaries(&mut filtered, spec);
                *albums = filtered;

                if let Some(ViewAnchor::Album(id_prev)) = anchor
                    && let Some(idx) = albums.iter().position(|a| a.info.id == id_prev)
                {
                    self.main_selected = idx;
                } else {
                    self.main_selected = self.main_selected.min(albums.len().saturating_sub(1));
                }
            }
            MainView::ArtistList {
                all_artists,
                artists,
                ..
            } => {
                let filtered: Vec<ArtistSummary> = all_artists
                    .iter()
                    .filter(|a| {
                        needle.is_empty()
                            || a.name.to_lowercase().contains(&needle)
                            || a.subtitle
                                .as_deref()
                                .is_some_and(|s| s.to_lowercase().contains(&needle))
                    })
                    .cloned()
                    .collect();
                *artists = filtered;

                if let Some(ViewAnchor::Artist(id_prev)) = anchor
                    && let Some(idx) = artists.iter().position(|a| a.id == id_prev)
                {
                    self.main_selected = idx;
                } else {
                    self.main_selected = self.main_selected.min(artists.len().saturating_sub(1));
                }
            }
            MainView::Artist { page, entries, .. } => {
                *entries = artist_entries(page);
                if offline_only {
                    entries.retain(|entry| match entry {
                        ArtistEntry::Song(track) => {
                            matches!(track.track_ref, TrackRef::Local(_))
                                || downloaded.contains_key(&track.track_ref)
                        }
                        _ => true,
                    });
                }
                self.main_selected = self.main_selected.min(entries.len().saturating_sub(1));
            }
        }
    }

    pub fn show_tracks(
        &mut self,
        title: impl Into<String>,
        kind: TrackListKind,
        rows: Vec<TrackRow>,
    ) {
        if kind == TrackListKind::Results {
            // Every search starts in relevance order.
            self.view_sorts.remove(kind.sort_bucket());
        }
        self.set_root_view(MainView::track_list(title, kind, rows));
    }

    pub fn show_albums(
        &mut self,
        title: impl Into<String>,
        kind: AlbumListKind,
        albums: Vec<AlbumSummary>,
    ) {
        if kind == AlbumListKind::Results {
            self.view_sorts.remove(kind.sort_bucket());
        }
        self.set_root_view(MainView::album_list(title, kind, albums));
    }

    pub fn show_artists(
        &mut self,
        title: impl Into<String>,
        kind: ArtistListKind,
        artists: Vec<ArtistSummary>,
    ) {
        self.set_root_view(MainView::artist_list(title, kind, artists));
    }

    /// Opens an album's tracklist on top of the current view (`Backspace`
    /// returns to it).
    pub fn enter_album(&mut self, album: AlbumInfo, tracks: Vec<TrackInfo>) {
        let heading = match &album.artist {
            Some(artist) => format!("Album · {} — {artist}", album.title),
            None => format!("Album · {}", album.title),
        };
        self.push_view(MainView::track_list(
            heading,
            TrackListKind::Album(album),
            TrackRow::from_infos(tracks),
        ));
        self.pane = Pane::Main;
    }

    pub fn track_list_kind(&self) -> Option<&TrackListKind> {
        match &self.main_view {
            MainView::TrackList { kind, .. } => Some(kind),
            _ => None,
        }
    }

    /// The highlighted album of an album list in the Main pane, if any.
    pub fn selected_album_summary(&self) -> Option<&AlbumSummary> {
        match (&self.pane, &self.main_view) {
            (Pane::Main, MainView::AlbumList { albums, .. }) => albums.get(self.main_selected),
            _ => None,
        }
    }

    /// The highlighted artist-page row in the Main pane, if any.
    pub fn selected_artist_entry(&self) -> Option<&ArtistEntry> {
        match (&self.pane, &self.main_view) {
            (Pane::Main, MainView::Artist { entries, .. }) => entries.get(self.main_selected),
            _ => None,
        }
    }

    /// The album highlighted in an album list or on an artist page, with its
    /// tracklist when already known in memory.
    pub fn highlighted_album(&self) -> Option<(AlbumInfo, Option<Vec<TrackInfo>>)> {
        if let Some(summary) = self.selected_album_summary() {
            return Some((summary.info.clone(), summary.tracks.clone()));
        }
        match self.selected_artist_entry() {
            Some(ArtistEntry::Album { info, .. }) => Some((info.clone(), None)),
            _ => None,
        }
    }

    /// Records a submitted query (moved to the end if already present).
    pub fn remember_search(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        self.search_history.retain(|q| q != query);
        self.search_history.push(query.to_string());
        if self.search_history.len() > MAX_SEARCH_HISTORY {
            let excess = self.search_history.len() - MAX_SEARCH_HISTORY;
            self.search_history.drain(..excess);
        }
    }

    /// ↑ (`older = true`) / ↓ in the search modal: walks the history and
    /// replaces the query. ↓ past the newest entry clears the field.
    pub fn browse_search_history(&mut self, older: bool) {
        let len = self.search_history.len();
        let Overlay::Search {
            query, history_pos, ..
        } = &mut self.overlay
        else {
            return;
        };
        if len == 0 {
            return;
        }
        let next = match (*history_pos, older) {
            (None, true) => Some(len - 1),
            (None, false) => None,
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) if i + 1 < len => Some(i + 1),
            (Some(_), false) => None,
        };
        *history_pos = next;
        *query = next.map_or_else(String::new, |i| self.search_history[i].clone());
    }

    /// Completes the "Show all" of an artist page, on screen or in the
    /// history. On screen, the selection stays on the first new row.
    pub fn update_artist_page(
        &mut self,
        artist_id: &str,
        section: ArtistSection,
        update: impl FnOnce(&mut ArtistPage),
    ) {
        let history = self
            .nav_stack
            .iter_mut()
            .rev()
            .map(|snapshot| &mut snapshot.view);
        let page = std::iter::once(&mut self.main_view)
            .chain(history)
            .find_map(|view| match view {
                MainView::Artist { page, loading, .. }
                    if page.artist.id == artist_id && *loading == Some(section) =>
                {
                    *loading = None;
                    Some(page)
                }
                _ => None,
            });
        if let Some(page) = page {
            update(page);
            self.apply_view_transform_with(None);
        }
    }

    /// Playlist id when the main view is a user playlist.
    pub fn current_playlist_id(&self) -> Option<i64> {
        match self.track_list_kind() {
            Some(TrackListKind::Playlist { id }) => Some(*id),
            _ => None,
        }
    }

    /// Plain track list of the current view (queue building).
    pub fn current_track_infos(&self) -> Vec<TrackInfo> {
        match &self.main_view {
            MainView::TrackList { rows, .. } => rows.iter().map(|r| r.info.clone()).collect(),
            MainView::Artist { entries, .. } => entries
                .iter()
                .filter_map(|e| match e {
                    ArtistEntry::Song(t) => Some(t.clone()),
                    _ => None,
                })
                .collect(),
            MainView::AlbumList { .. } | MainView::ArtistList { .. } => Vec::new(),
        }
    }

    /// Re-labels standard section titles (Favorites, Local Files, Saved
    /// Albums, Artists, Recent, Top Played) after a language switch, including
    /// views on the stack.
    pub fn retitle_standard_views(&mut self) {
        let t = i18n::text(self.language);
        let retitle = |view: &mut MainView| match view {
            MainView::TrackList {
                title,
                kind: TrackListKind::Favorites,
                ..
            } => *title = t.nav_favorites.to_string(),
            MainView::TrackList {
                title,
                kind: TrackListKind::LocalFiles,
                ..
            } => *title = t.nav_local_files.to_string(),
            MainView::TrackList {
                title,
                kind: TrackListKind::RecentlyPlayed,
                ..
            } => *title = t.nav_recently_played.to_string(),
            MainView::TrackList {
                title,
                kind: TrackListKind::MostPlayed,
                ..
            } => *title = t.nav_most_played.to_string(),
            MainView::AlbumList {
                title,
                kind: AlbumListKind::Saved,
                ..
            } => *title = t.nav_saved_albums.to_string(),
            MainView::ArtistList {
                title,
                kind: ArtistListKind::Library,
                ..
            } => *title = t.nav_artists.to_string(),
            _ => {}
        };
        retitle(&mut self.main_view);
        for snapshot in &mut self.nav_stack {
            retitle(&mut snapshot.view);
        }
    }

    /// Updates any visible or stacked view title for a renamed playlist.
    pub fn retitle_playlist(&mut self, playlist_id: i64, new_title: &str) {
        let update = |view: &mut MainView| {
            if let MainView::TrackList {
                title,
                kind: TrackListKind::Playlist { id },
                ..
            } = view
                && *id == playlist_id
            {
                *title = new_title.to_string();
            }
        };
        update(&mut self.main_view);
        for snapshot in &mut self.nav_stack {
            update(&mut snapshot.view);
        }
    }

    pub fn main_len(&self) -> usize {
        self.main_view.len()
    }

    /// The highlighted row of a track list in the Main pane.
    pub fn selected_row(&self) -> Option<&TrackRow> {
        match (&self.pane, &self.main_view) {
            (Pane::Main, MainView::TrackList { rows, .. }) => rows.get(self.main_selected),
            _ => None,
        }
    }

    pub fn selected_track(&self) -> Option<&TrackInfo> {
        match self.pane {
            Pane::Main => match &self.main_view {
                MainView::TrackList { rows, .. } => rows.get(self.main_selected).map(|r| &r.info),
                MainView::Artist { entries, .. } => match entries.get(self.main_selected) {
                    Some(ArtistEntry::Song(track)) => Some(track),
                    _ => None,
                },
                MainView::AlbumList { .. } | MainView::ArtistList { .. } => None,
            },
            Pane::Queue => self.queue.items().get(self.queue_selected),
            Pane::Library => None,
        }
    }

    /// Returns the track that should be inspected by the Track Info (`i`) modal:
    /// the highlighted track in Main/Queue, falling back to the playing track.
    pub fn inspectable_track<'a>(
        &'a self,
        playing: Option<&'a TrackInfo>,
    ) -> Option<&'a TrackInfo> {
        self.selected_track().or(playing)
    }

    /// Returns the item whose cover is shown in the bottom-right square artwork
    /// box below the Queue: the playing track, or the highlighted item when
    /// nothing plays.
    pub fn preview_target(&self, playing: Option<&TrackInfo>) -> Option<PreviewTarget> {
        if let Some(track) = playing {
            return Some(PreviewTarget::Track(Box::new(track.clone())));
        }
        match self.pane {
            Pane::Queue => self
                .queue
                .items()
                .get(self.queue_selected)
                .map(|t| PreviewTarget::Track(Box::new(t.clone()))),
            Pane::Main | Pane::Library => match &self.main_view {
                MainView::TrackList { rows, .. } => rows
                    .get(self.main_selected)
                    .map(|r| PreviewTarget::Track(Box::new(r.info.clone()))),
                MainView::AlbumList { albums, .. } => {
                    albums.get(self.main_selected).and_then(|a| {
                        a.info.cover.as_ref().map(|url| PreviewTarget::Album {
                            title: a.info.title.clone(),
                            artist: a.info.artist.clone(),
                            cover_url: url.clone(),
                        })
                    })
                }
                MainView::ArtistList { artists, .. } => {
                    artists.get(self.main_selected).and_then(|a| {
                        a.cover.as_ref().map(|url| PreviewTarget::Album {
                            title: a.name.clone(),
                            artist: a.subtitle.clone(),
                            cover_url: url.clone(),
                        })
                    })
                }
                MainView::Artist { page, entries, .. } => {
                    let from_entry = match entries.get(self.main_selected) {
                        Some(ArtistEntry::Song(t)) => {
                            Some(PreviewTarget::Track(Box::new(t.clone())))
                        }
                        Some(ArtistEntry::Album { info, .. }) => {
                            info.cover.as_ref().map(|url| PreviewTarget::Album {
                                title: info.title.clone(),
                                artist: info.artist.clone(),
                                cover_url: url.clone(),
                            })
                        }
                        _ => None,
                    };
                    from_entry.or_else(|| {
                        page.artist.cover.as_ref().map(|url| PreviewTarget::Album {
                            title: page.artist.name.clone(),
                            artist: page.artist.subtitle.clone(),
                            cover_url: url.clone(),
                        })
                    })
                }
            },
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let (index, len) = match self.pane {
            Pane::Library => (&mut self.nav_selected, self.nav_items.len()),
            Pane::Main => {
                let len = self.main_len();
                (&mut self.main_selected, len)
            }
            Pane::Queue => (&mut self.queue_selected, self.queue.len()),
        };
        if len == 0 {
            *index = 0;
            return;
        }
        let next = (*index as isize + delta).clamp(0, (len - 1) as isize) as usize;
        *index = next;
    }

    pub fn jump_top(&mut self) {
        match self.pane {
            Pane::Library => self.nav_selected = 0,
            Pane::Main => self.main_selected = 0,
            Pane::Queue => self.queue_selected = 0,
        }
    }

    pub fn jump_bottom(&mut self) {
        match self.pane {
            Pane::Library => self.nav_selected = self.nav_items.len().saturating_sub(1),
            Pane::Main => self.main_selected = self.main_len().saturating_sub(1),
            Pane::Queue => self.queue_selected = self.queue.len().saturating_sub(1),
        }
    }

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

enum ViewAnchor {
    Track(TrackRef, Option<usize>),
    Album(String),
    Artist(String),
}

fn sort_track_rows(rows: &mut [TrackRow], spec: SortSpec) {
    if spec.key == SortKey::Default {
        return;
    }
    rows.sort_by(|a, b| {
        let ord = match spec.key {
            SortKey::Default => std::cmp::Ordering::Equal,
            SortKey::Title => cmp_ci(&a.info.title, &b.info.title)
                .then_with(|| cmp_opt_ci(a.info.artist.as_deref(), b.info.artist.as_deref())),
            SortKey::Artist => cmp_opt_ci(a.info.artist.as_deref(), b.info.artist.as_deref())
                .then_with(|| cmp_opt_ci(a.info.album.as_deref(), b.info.album.as_deref()))
                .then_with(|| a.info.track_number.cmp(&b.info.track_number))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            SortKey::Album => cmp_opt_ci(a.info.album.as_deref(), b.info.album.as_deref())
                .then_with(|| a.info.track_number.cmp(&b.info.track_number))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            SortKey::Duration => match (a.info.duration, b.info.duration) {
                (Some(da), Some(db)) => da.cmp(&db),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => cmp_ci(&a.info.title, &b.info.title),
            },
            SortKey::PlayCount => a
                .play_count
                .cmp(&b.play_count)
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            SortKey::Recent => a
                .last_played_at
                .or(a.added_at)
                .unwrap_or(0)
                .cmp(&b.last_played_at.or(b.added_at).unwrap_or(0))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
        };
        match spec.dir {
            SortDir::Asc => ord,
            SortDir::Desc => ord.reverse(),
        }
    });
}

fn sort_album_summaries(albums: &mut [AlbumSummary], spec: SortSpec) {
    if spec.key == SortKey::Default {
        return;
    }
    albums.sort_by(|a, b| {
        let ord = match spec.key {
            SortKey::Title => cmp_ci(&a.info.title, &b.info.title)
                .then_with(|| cmp_opt_ci(a.info.artist.as_deref(), b.info.artist.as_deref())),
            SortKey::Artist => cmp_opt_ci(a.info.artist.as_deref(), b.info.artist.as_deref())
                .then_with(|| a.info.year.cmp(&b.info.year))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            SortKey::Recent => a
                .info
                .year
                .unwrap_or(0)
                .cmp(&b.info.year.unwrap_or(0))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            _ => std::cmp::Ordering::Equal,
        };
        match spec.dir {
            SortDir::Asc => ord,
            SortDir::Desc => ord.reverse(),
        }
    });
}

fn cmp_ci(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

fn cmp_opt_ci(a: Option<&str>, b: Option<&str>) -> std::cmp::Ordering {
    match (a.filter(|s| !s.is_empty()), b.filter(|s| !s.is_empty())) {
        (Some(x), Some(y)) => cmp_ci(x, y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str) -> TrackInfo {
        TrackInfo::new(TrackRef::YouTube(id.to_string()), title)
    }

    #[test]
    fn pane_and_search_mode_cycle_cleanly() {
        assert_eq!(Pane::Library.next(), Pane::Main);
        assert_eq!(Pane::Main.next(), Pane::Queue);
        assert_eq!(Pane::Queue.next(), Pane::Library);
        assert_eq!(Pane::Library.prev(), Pane::Queue);

        let mut mode = SearchMode::BestAll;
        let mut seen = Vec::new();
        for _ in 0..7 {
            seen.push(mode);
            mode = mode.next();
        }
        assert_eq!(mode, SearchMode::BestAll);
        assert_eq!(seen.len(), 7);
    }

    #[test]
    fn album_drill_down_and_leave_restores_selection() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let a1 = AlbumInfo {
            id: "ytm:A1".into(),
            title: "Around the Fur".into(),
            artist: Some("Deftones".into()),
            year: Some(1997),
            cover: None,
            saved: false,
        };
        let a2 = AlbumInfo {
            id: "ytm:A2".into(),
            title: "White Pony".into(),
            artist: Some("Deftones".into()),
            year: Some(2000),
            cover: None,
            saved: false,
        };
        state.show_albums(
            "Albums",
            AlbumListKind::Results,
            vec![
                AlbumSummary {
                    info: a1,
                    tracks: Some(vec![]),
                },
                AlbumSummary {
                    info: a2.clone(),
                    tracks: Some(vec![track("hzRltUL5M3k", "Change")]),
                },
            ],
        );
        state.pane = Pane::Main;
        state.move_selection(1);
        assert_eq!(state.main_selected, 1);

        state.enter_album(a2, vec![track("hzRltUL5M3k", "Change")]);
        assert!(matches!(
            state.main_view,
            MainView::TrackList {
                kind: TrackListKind::Album(_),
                ..
            }
        ));
        assert_eq!(state.selected_track().unwrap().title, "Change");
        assert!(state.can_go_back());

        assert!(state.pop_view());
        assert!(matches!(state.main_view, MainView::AlbumList { .. }));
        assert_eq!(state.main_selected, 1);
        assert!(!state.pop_view(), "already at root");
    }

    fn rows(titles: &[&str]) -> Vec<TrackRow> {
        titles
            .iter()
            .enumerate()
            .map(|(i, title)| TrackRow::new(track(&format!("id{i:09}"), title)))
            .collect()
    }

    #[test]
    fn nav_stack_supports_multiple_levels_and_root_views_reset_it() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.pane = Pane::Main;
        state.show_tracks("Results", TrackListKind::Results, rows(&["a", "b", "c"]));
        state.move_selection(2);

        state.push_view(MainView::track_list(
            "Level 1",
            TrackListKind::Results,
            rows(&["x", "y"]),
        ));
        state.move_selection(1);
        state.push_view(MainView::album_list(
            "Level 2",
            AlbumListKind::Results,
            Vec::new(),
        ));
        assert_eq!(state.nav_stack.len(), 2);
        assert_eq!(state.main_selected, 0);

        assert!(state.pop_view());
        assert_eq!(state.selected_track().unwrap().title, "y");
        assert!(state.pop_view());
        assert_eq!(state.selected_track().unwrap().title, "c");
        assert!(!state.pop_view());

        // A root view (e.g. opening Favorites) discards the history.
        state.push_view(MainView::track_list(
            "Deep",
            TrackListKind::Results,
            rows(&["z"]),
        ));
        state.show_tracks("Favorites", TrackListKind::Favorites, rows(&["f"]));
        assert!(!state.can_go_back());
    }

    #[test]
    fn nav_stack_is_bounded() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        for i in 0..(MAX_NAV_DEPTH + 10) {
            state.push_view(MainView::track_list(
                format!("v{i}"),
                TrackListKind::Results,
                Vec::new(),
            ));
        }
        assert_eq!(state.nav_stack.len(), MAX_NAV_DEPTH);
    }

    #[test]
    fn refresh_view_keeps_history_and_clamps_selection() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.pane = Pane::Main;
        state.show_tracks("Root", TrackListKind::Results, rows(&["r"]));
        state.push_view(MainView::track_list(
            "Playlist",
            TrackListKind::Playlist { id: 7 },
            rows(&["a", "b", "c"]),
        ));
        state.move_selection(2);
        state.refresh_view(MainView::track_list(
            "Playlist",
            TrackListKind::Playlist { id: 7 },
            rows(&["a", "b"]),
        ));
        assert_eq!(state.main_selected, 1);
        assert!(state.can_go_back());
        assert_eq!(state.current_playlist_id(), Some(7));
    }

    #[test]
    fn selected_row_exposes_real_playlist_position() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.pane = Pane::Main;
        // Rows deliberately out of stored order (as after an in-memory sort).
        let mut r = rows(&["third", "first"]);
        r[0].playlist_position = Some(2);
        r[1].playlist_position = Some(0);
        state.show_tracks("☰ Mix", TrackListKind::Playlist { id: 1 }, r);
        assert_eq!(state.selected_row().unwrap().playlist_position, Some(2));
        state.move_selection(1);
        assert_eq!(state.selected_row().unwrap().playlist_position, Some(0));
        state.pane = Pane::Library;
        assert!(state.selected_row().is_none());
    }

    #[test]
    fn language_switch_retitles_standard_views_on_the_stack_too() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.show_albums("Saved Albums", AlbumListKind::Saved, Vec::new());
        state.push_view(MainView::track_list(
            "Album · X",
            TrackListKind::Results,
            Vec::new(),
        ));
        state.language = Language::It;
        state.retitle_standard_views();
        let MainView::AlbumList { title, .. } = &state.nav_stack[0].view else {
            panic!("expected album list on the stack");
        };
        assert_eq!(title, i18n::text(Language::It).nav_saved_albums);
        let MainView::TrackList { title, .. } = &state.main_view else {
            panic!("expected track list");
        };
        assert_eq!(title, "Album · X", "non-standard titles are untouched");
    }

    #[test]
    fn search_modes_cycle_both_ways_and_have_pills() {
        for mode in SearchMode::ALL {
            assert_eq!(mode.next().prev(), mode);
            for lang in [Language::En, Language::It] {
                assert!(!mode.pill(lang).is_empty());
                assert!(!mode.label(lang).is_empty());
            }
        }
        assert_eq!(SearchMode::BestAll.prev(), SearchMode::Library);
        assert_eq!(
            SearchMode::YouTubeMusicAlbums.next(),
            SearchMode::YouTubeMusicArtists
        );
    }

    #[test]
    fn search_history_dedups_and_browses_with_arrows() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.remember_search("deftones");
        state.remember_search("tool");
        state.remember_search("deftones");
        state.remember_search("   ");
        assert_eq!(state.search_history, ["tool", "deftones"]);

        state.open_search();
        let query = |s: &AppState| match &s.overlay {
            Overlay::Search { query, mode, .. } => (query.clone(), *mode),
            _ => panic!("search closed"),
        };
        // The modal always opens on the default source.
        assert_eq!(query(&state).1, state.default_search_mode);
        state.browse_search_history(true);
        assert_eq!(query(&state).0, "deftones");
        state.browse_search_history(true);
        assert_eq!(query(&state).0, "tool");
        state.browse_search_history(true);
        assert_eq!(query(&state).0, "tool", "stops at the oldest entry");
        state.browse_search_history(false);
        assert_eq!(query(&state).0, "deftones");
        state.browse_search_history(false);
        assert_eq!(
            query(&state).0,
            "",
            "past the newest entry clears the field"
        );
    }

    #[test]
    fn search_history_is_bounded() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        for i in 0..(MAX_SEARCH_HISTORY + 5) {
            state.remember_search(&format!("q{i}"));
        }
        assert_eq!(state.search_history.len(), MAX_SEARCH_HISTORY);
        assert_eq!(state.search_history[0], "q5");
    }

    fn page() -> ArtistPage {
        use crate::catalog::ArtistMoreRef;
        let album = |id: &str| AlbumInfo {
            id: id.into(),
            title: id.into(),
            artist: Some("Deftones".into()),
            year: None,
            cover: None,
            saved: false,
        };
        ArtistPage {
            artist: ArtistSummary {
                id: "ytm:UC1".into(),
                name: "Deftones".into(),
                subtitle: None,
                cover: None,
            },
            top_songs: vec![
                track("aaaaaaaaaaa", "Change"),
                track("bbbbbbbbbbb", "Be Quiet"),
            ],
            albums: vec![album("ytm:A1")],
            singles: vec![album("ytm:S1")],
            more_songs: Some(ArtistMoreRef {
                browse_id: "VL1".into(),
                params: None,
            }),
            more_albums: None,
            more_singles: Some(ArtistMoreRef {
                browse_id: "MPAD1".into(),
                params: Some("p".into()),
            }),
        }
    }

    #[test]
    fn artist_page_flattens_sections_with_show_all_rows() {
        let entries = artist_entries(&page());
        let sections: Vec<ArtistSection> = entries.iter().map(ArtistEntry::section).collect();
        assert_eq!(
            sections,
            [
                ArtistSection::TopSongs,
                ArtistSection::TopSongs,
                ArtistSection::TopSongs,
                ArtistSection::Albums,
                ArtistSection::Singles,
                ArtistSection::Singles,
            ]
        );
        assert_eq!(entries[2], ArtistEntry::ShowAll(ArtistSection::TopSongs));
        assert_eq!(entries[5], ArtistEntry::ShowAll(ArtistSection::Singles));
    }

    #[test]
    fn artist_page_selection_queue_and_expansion() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.pane = Pane::Main;
        state.push_view(MainView::artist(page()));
        assert_eq!(state.selected_track().unwrap().title, "Change");
        assert_eq!(state.current_track_infos().len(), 2);

        state.main_selected = 2; // "Show all" row
        expand(&mut state);
        assert!(state.selected_track().is_none());
        state.update_artist_page("ytm:UC1", ArtistSection::TopSongs, |p| {
            p.top_songs.push(track("ccccccccccc", "Digital Bath"));
            p.more_songs = None;
        });
        // The row under the cursor is now the first newly revealed song.
        assert_eq!(state.selected_track().unwrap().title, "Digital Bath");
        assert_eq!(state.current_track_infos().len(), 3);

        // Results for another artist are ignored.
        expand(&mut state);
        let section = ArtistSection::TopSongs;
        state.update_artist_page("ytm:other", section, |p| p.top_songs.clear());
        assert_eq!(state.current_track_infos().len(), 3);
    }

    /// As `Enter` on "Show all" does.
    fn expand(state: &mut AppState) {
        let MainView::Artist { loading, .. } = &mut state.main_view else {
            panic!("not an artist page");
        };
        *loading = Some(ArtistSection::TopSongs);
    }

    #[test]
    fn show_all_completes_while_another_view_is_open() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.push_view(MainView::artist(page()));
        expand(&mut state);
        state.push_view(MainView::album_list(
            "Albums",
            AlbumListKind::Results,
            Vec::new(),
        ));
        state.update_artist_page("ytm:UC1", ArtistSection::TopSongs, |p| {
            p.top_songs.push(track("ccccccccccc", "Digital Bath"));
        });
        assert!(state.pop_view());
        assert_eq!(state.current_track_infos().len(), 3);
        assert!(matches!(
            state.main_view,
            MainView::Artist { loading: None, .. }
        ));
    }

    #[test]
    fn moving_elsewhere_gives_up_on_pages_but_not_on_library_changes() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let old = state.begin_activity(ActivityKind::Page, "first search".into());
        let new = state.begin_activity(ActivityKind::Page, "second search".into());
        assert_eq!(
            state.finish_activity(old),
            None,
            "replaced by the second one"
        );
        assert_eq!(state.busy_message(), Some("second search"));

        state.push_view(MainView::artist(page()));
        assert_eq!(state.finish_activity(new), None);
        assert_eq!(state.busy_message(), None);

        let scan = state.begin_activity(ActivityKind::Library, "scan".into());
        state.pop_view();
        assert_eq!(state.busy_message(), Some("scan"), "still running");
        assert_eq!(state.finish_activity(scan), Some(ActivityKind::Background));

        let import = state.begin_activity(ActivityKind::Library, "import".into());
        assert_eq!(state.finish_activity(import), Some(ActivityKind::Library));
    }

    #[test]
    fn sidebar_keeps_its_playlist_when_the_order_changes() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let playlist = |id, name: &str| PlaylistSummary {
            id,
            name: name.into(),
            track_count: 0,
        };
        state.set_playlists(vec![playlist(1, "A"), playlist(2, "B")]);
        state.nav_selected = state.nav_items.len() - 2;
        state.set_playlists(vec![playlist(2, "B"), playlist(1, "Z")]);
        let selected = &state.nav_items[state.nav_selected];
        assert!(matches!(selected, NavItem::Playlist(p) if p.id == 1));
    }

    #[test]
    fn help_filter_matches_keywords_in_both_languages() {
        for lang in [Language::En, Language::It] {
            let all = AppState::filtered_help(lang, "", Pane::Main);
            assert_eq!(all.len(), i18n::text(lang).help.len());
            let album = AppState::filtered_help(lang, "album", Pane::Main);
            assert!(album.len() >= 2);
            assert!(AppState::filtered_help(lang, "zzzz-none", Pane::Main).is_empty());
        }
    }

    #[test]
    fn sort_filter_and_offline_only_transform_rows_while_preserving_original_positions() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.pane = Pane::Main;

        let mut t1 = track("aaaaaaaaaaa", "Zulu");
        t1.artist = Some("Beta".into());
        let mut r1 = TrackRow::new(t1);
        r1.playlist_position = Some(0);
        r1.play_count = 1;

        let mut t2 = TrackInfo::new(TrackRef::Local(PathBuf::from("/music/a.flac")), "Alpha");
        t2.artist = Some("Gamma".into());
        let mut r2 = TrackRow::new(t2);
        r2.playlist_position = Some(1);
        r2.play_count = 10;

        let mut t3 = track("ccccccccccc", "Middle");
        t3.artist = Some("Alpha Band".into());
        let mut r3 = TrackRow::new(t3);
        r3.playlist_position = Some(2);
        r3.play_count = 5;

        state.show_tracks("☰ Mix", TrackListKind::Playlist { id: 1 }, vec![r1, r2, r3]);
        assert!(state.is_natural_playlist_order());

        // Cycle to Title Asc.
        let spec = state.cycle_sort().unwrap();
        assert_eq!(spec.key, SortKey::Title);
        assert_eq!(spec.dir, SortDir::Asc);
        assert!(!state.is_natural_playlist_order());
        let titles: Vec<String> = state
            .current_track_infos()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, ["Alpha", "Middle", "Zulu"]);
        // Selection stays on "Zulu" (moved to index 2) and keeps its real SQL position.
        assert_eq!(state.main_selected, 2);
        assert_eq!(state.selected_row().unwrap().playlist_position, Some(0));
        // Jumping to top selects "Alpha", whose real SQL position is 1.
        state.jump_top();
        assert_eq!(state.selected_row().unwrap().playlist_position, Some(1));

        // Invert to Title Desc.
        let inv = state.invert_sort().unwrap();
        assert_eq!(inv.dir, SortDir::Desc);
        let titles: Vec<String> = state
            .current_track_infos()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, ["Zulu", "Middle", "Alpha"]);

        // Live filter narrows rows.
        state.set_view_filter("alpha".into());
        assert_eq!(state.main_len(), 2); // "Alpha" title + "Alpha Band" artist
        assert!(state.clear_view_filter());
        assert_eq!(state.main_len(), 3);

        // Offline-only keeps only Local or downloaded online refs.
        assert!(state.toggle_offline_only());
        assert_eq!(state.main_len(), 1);
        assert_eq!(state.selected_track().unwrap().title, "Alpha");
        assert!(!state.toggle_offline_only());
        assert_eq!(state.main_len(), 3);
    }

    #[test]
    fn opening_and_refreshing_sorted_view_keeps_selection_accurate() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.pane = Pane::Main;
        state.view_sorts.insert(
            "favorites".into(),
            SortSpec {
                key: SortKey::Title,
                dir: SortDir::Asc,
            },
        );

        // Opening a view with an active sort must land on visual row 0 ("Alpha"),
        // not jump to where source row 0 ("Zulu") landed after sorting.
        state.show_tracks(
            "♥ Favorites",
            TrackListKind::Favorites,
            rows(&["Zulu", "Alpha", "Mike"]),
        );
        assert_eq!(state.main_selected, 0);
        assert_eq!(state.selected_track().unwrap().title, "Alpha");

        // Removing the selected top row ("Alpha") and refreshing must keep the
        // cursor at visual row 0 ("Mike"), not jump to the bottom ("Zulu").
        state.refresh_view(MainView::track_list(
            "♥ Favorites",
            TrackListKind::Favorites,
            rows(&["Zulu", "Mike"]),
        ));
        assert_eq!(state.main_selected, 0);
        assert_eq!(state.selected_track().unwrap().title, "Mike");

        // Refreshing when the highlighted row ("Mike") still exists keeps it anchored.
        state.main_selected = 1; // "Zulu"
        state.refresh_view(MainView::track_list(
            "♥ Favorites",
            TrackListKind::Favorites,
            rows(&["Zulu", "Bravo", "Mike"]),
        ));
        assert_eq!(state.selected_track().unwrap().title, "Zulu");
        assert_eq!(state.main_selected, 2);
    }

    #[test]
    fn help_starts_with_the_focused_pane() {
        for (pane, scope) in [
            (Pane::Library, HelpScope::Navigation),
            (Pane::Main, HelpScope::Track),
            (Pane::Queue, HelpScope::Queue),
        ] {
            let entries = AppState::filtered_help(Language::En, "", pane);
            assert_eq!(entries[0].scope, scope);
            assert_eq!(entries.len(), i18n::text(Language::En).help.len());
        }
    }

    #[test]
    fn sidebar_follows_the_view_and_searches_start_unsorted() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let kind = TrackListKind::Results;
        state
            .view_sorts
            .insert(kind.sort_bucket().to_string(), Default::default());
        let bucket = kind.sort_bucket();
        state.show_tracks("Results", kind, Vec::new());
        assert!(!state.view_sorts.contains_key(bucket));
        assert!(matches!(state.selected_nav(), Some(NavItem::Search)));
        state.show_tracks("Local", TrackListKind::LocalFiles, Vec::new());
        assert!(matches!(state.selected_nav(), Some(NavItem::LocalFiles)));
    }

    #[test]
    fn cover_belongs_to_the_playing_track() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let track = |id: &str| TrackInfo::new(TrackRef::YouTube(id.into()), id);
        state.queue.push(track("queued"));
        state.pane = Pane::Queue;
        let key = |target: Option<PreviewTarget>| target.unwrap().key();
        let playing = track("playing");
        assert_eq!(
            key(state.preview_target(Some(&playing))),
            PreviewTarget::Track(Box::new(playing.clone())).key()
        );
        assert_eq!(
            key(state.preview_target(None)),
            PreviewTarget::Track(Box::new(track("queued"))).key()
        );
    }

    #[test]
    fn choosing_a_track_gives_up_on_the_album_to_shuffle() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let tracks = || vec![TrackInfo::new(TrackRef::YouTube("a".into()), "A")];
        let album = state.begin_activity(ActivityKind::Play, "album".into());
        state.abandon_page();
        assert_eq!(
            state.finish_activity(album),
            Some(ActivityKind::Play),
            "only the view changed"
        );
        let album = state.begin_activity(ActivityKind::Play, "album".into());
        state.replace_queue(tracks(), 0);
        assert_eq!(state.finish_activity(album), None);
    }

    #[test]
    fn a_new_playlist_does_not_move_the_choice() {
        let playlist = |id, name: &str| PlaylistSummary {
            id,
            name: name.into(),
            track_count: 0,
        };
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        state.set_playlists(vec![playlist(1, "B"), playlist(2, "C")]);
        let mut choose = |row: usize, playlists| {
            state.overlay = Overlay::AddToPlaylist {
                track: Box::new(TrackInfo::new(TrackRef::YouTube("a".into()), "A")),
                selected: row,
                existing_playlists: Default::default(),
            };
            state.set_playlists(playlists);
            match &state.overlay {
                Overlay::AddToPlaylist { selected, .. } => *selected,
                _ => unreachable!(),
            }
        };
        let more = || vec![playlist(3, "A"), playlist(1, "B"), playlist(2, "C")];
        assert_eq!(choose(1, more()), 2);
        assert_eq!(choose(3, more()), 3, "the row for a new playlist");
    }
}
