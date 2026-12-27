//! Persistent personal library (tracks, favorites, albums, playlists).
//!
//! The library stores stable references to tracks and clean metadata. It never
//! stores transient stream URLs: online tracks are identified by their
//! YouTube id / SoundCloud URL, local tracks by their absolute path.

pub mod db;

pub use db::Library;

use crate::types::TrackInfo;

/// A saved or cached album with its stable identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumInfo {
    /// Stable album identifier, e.g. `ytm:MPREb_...` or `local:Artist::Album`.
    pub id: String,
    pub title: String,
    pub artist: Option<String>,
    pub year: Option<u32>,
    pub cover: Option<String>,
    pub saved: bool,
}

/// Compact description of a custom playlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistSummary {
    pub id: i64,
    pub name: String,
    pub track_count: usize,
}

/// Aggregated artist entry built from saved/local tracks and saved albums.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryArtistSummary {
    pub name: String,
    pub track_count: usize,
    pub album_count: usize,
    pub cover: Option<String>,
}

/// A track as stored in the library, with its personal state.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryTrack {
    pub id: i64,
    pub info: TrackInfo,
    pub favorite: bool,
    pub play_count: u64,
    /// Unix-nanos timestamp of when the track was last added to Favorites.
    pub favorited_at: Option<i64>,
    /// Unix-nanos timestamp of the last recorded play.
    pub last_played_at: Option<i64>,
}
