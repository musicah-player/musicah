//! What the main pane can show.

use crate::catalog::{AlbumWithTracks, ArtistPage, ArtistSummary};
use crate::library::{AlbumInfo, LibraryTrack};
use crate::types::TrackInfo;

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
