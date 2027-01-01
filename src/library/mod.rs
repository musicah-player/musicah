//! Persistent personal library (tracks, favorites, albums, playlists).
//!
//! The library stores stable references to tracks and their metadata. It never
//! stores transient stream URLs: online tracks are identified by their
//! YouTube id / SoundCloud URL, local tracks by their absolute path.

mod albums;
mod artists;
mod cleanup;
mod imports;
mod playlists;
mod rows;
mod scan;
mod schema;
mod stats;
mod tracks;

use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::types::TrackInfo;
use crate::{Error, Result};

pub use imports::{Import, ImportReport};

use schema::migrate;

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

/// Totals over the whole library (see [`Library::stats`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryStats {
    pub favorites: usize,
    pub playlists: usize,
    /// Saved albums.
    pub albums: usize,
    pub plays: usize,
    /// Length of every track played. An estimate: a play counts from the start,
    /// even when the track is skipped later.
    pub listened: Duration,
    /// Most played artist and title, with their plays.
    pub top_artist: Option<(String, usize)>,
    pub top_track: Option<(String, usize)>,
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

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        Error::Io(io::Error::other(err.to_string()))
    }
}

/// Persistent SQLite library.
pub struct Library {
    conn: Connection,
}

impl Library {
    /// Open (or create) the library database at `path`.
    ///
    /// Missing parent directories are created automatically. On-disk databases
    /// use WAL journaling; both on-disk and in-memory databases enforce foreign
    /// keys and run the idempotent schema migrations.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(path)?;
        Self::from_connection(conn, true)
    }

    /// Open a library that only lives in memory.
    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn, false)
    }

    fn from_connection(conn: Connection, wal: bool) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        // Other connections (e.g. a background scan) may hold the write lock
        // briefly: wait instead of failing with SQLITE_BUSY.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        if wal {
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
                row.get::<_, String>(0)
            })?;
        }
        migrate(&conn)?;
        Ok(Self { conn })
    }
}

/// Starts a transaction that will write. Taking the lock at once means waiting
/// for the others, while a reader that becomes a writer just fails.
fn begin_write(conn: &Connection) -> Result<Transaction<'_>> {
    Ok(Transaction::new_unchecked(
        conn,
        TransactionBehavior::Immediate,
    )?)
}

fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_nanos().min(i64::MAX as u128) as i64
        })
}

#[cfg(test)]
mod tests;
