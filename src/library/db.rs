//! SQLite-backed implementation of the personal library.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::types::{GainInfo, GainOrigin, SourceKind, TrackInfo, TrackRef};
use crate::{Error, Result};

use super::{AlbumInfo, LibraryArtistSummary, LibraryStats, LibraryTrack, PlaylistSummary};

const SCHEMA_VERSION: i64 = 3;

/// Tracks written together by a scan, and the pause that lets others write.
const SCAN_BATCH: usize = 200;
const SCAN_BATCH_PAUSE: Duration = Duration::from_millis(20);

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS tracks (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    source_kind    TEXT    NOT NULL,
    ref_value      TEXT    NOT NULL,
    title          TEXT    NOT NULL,
    artist         TEXT,
    album          TEXT,
    track_number   INTEGER,
    duration_nanos INTEGER,
    cover          TEXT,
    favorite       INTEGER NOT NULL DEFAULT 0,
    play_count     INTEGER NOT NULL DEFAULT 0,
    last_played_at INTEGER,
    favorited_at   INTEGER,
    lufs           REAL,
    peak           REAL,
    gain_origin    TEXT    NOT NULL DEFAULT 'unknown',
    origin_kind    TEXT,
    origin_ref     TEXT,
    missing        INTEGER NOT NULL DEFAULT 0,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    UNIQUE (source_kind, ref_value)
);

CREATE INDEX IF NOT EXISTS idx_tracks_origin
    ON tracks (origin_kind, origin_ref);

CREATE TABLE IF NOT EXISTS albums (
    id         TEXT    PRIMARY KEY,
    title      TEXT    NOT NULL,
    artist     TEXT,
    year       INTEGER,
    cover      TEXT,
    saved      INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS album_tracks (
    album_id TEXT    NOT NULL REFERENCES albums (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    track_id INTEGER NOT NULL REFERENCES tracks (id) ON DELETE CASCADE,
    PRIMARY KEY (album_id, position)
);

CREATE INDEX IF NOT EXISTS idx_album_tracks_track
    ON album_tracks (track_id);

CREATE TABLE IF NOT EXISTS playlists (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT    NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS playlist_tracks (
    playlist_id INTEGER NOT NULL REFERENCES playlists (id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    track_id    INTEGER NOT NULL REFERENCES tracks (id) ON DELETE CASCADE,
    PRIMARY KEY (playlist_id, position)
);

CREATE INDEX IF NOT EXISTS idx_playlist_tracks_track
    ON playlist_tracks (track_id);
"#;

/// Columns selected by every track query (the table is always aliased as `t`).
const TRACK_COLUMNS: &str = "t.id, t.source_kind, t.ref_value, t.title, t.artist, \
     t.album, t.track_number, t.duration_nanos, t.cover, t.lufs, t.peak, \
     t.gain_origin, t.favorite, t.play_count, t.favorited_at, t.last_played_at";

/// What belongs to the library of the user, unlike tracks seen while browsing.
const IN_LIBRARY: &str = "(t.favorite <> 0 \
     OR (t.source_kind = 'local' AND t.missing = 0) \
     OR EXISTS (SELECT 1 FROM playlist_tracks pt WHERE pt.track_id = t.id))";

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

    // ---------------------------------------------------------------------
    // Tracks, favorites and loudness cache
    // ---------------------------------------------------------------------

    /// Insert a track or update its metadata, keyed by `(source_kind, ref)`.
    ///
    /// Personal state (`favorite`, `play_count`, `last_played_at`) is always
    /// preserved. Cached loudness is preserved when the incoming gain has
    /// [`GainOrigin::Unknown`], so re-fetching search metadata never wipes a
    /// measured EBU R128 value.
    pub fn upsert_track(&self, info: &TrackInfo) -> Result<i64> {
        upsert_track_conn(&self.conn, info, true)
    }

    /// Stores the result of a folder scan, and marks the local tracks whose
    /// file is no longer there. They come back when the file does (think of
    /// an external drive), with their favorites and playlists.
    ///
    /// `untagged` tracks are named after the file.
    pub fn record_scan(&self, tracks: &[TrackInfo], untagged: &HashSet<TrackRef>) -> Result<()> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}, t.missing FROM tracks t WHERE t.source_kind = 'local'"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut stored = stmt
            .query_map([], |row| Ok((row_to_track(row)?, row.get(16)?)))?
            .map(|row| row.map(|(track, missing)| (track.info.track_ref.clone(), (track, missing))))
            .collect::<rusqlite::Result<HashMap<TrackRef, (LibraryTrack, bool)>>>()?;

        let mut changed: Vec<(&TrackInfo, bool)> = Vec::new();
        for track in tracks {
            let has_title = !untagged.contains(&track.track_ref);
            let known = stored.remove(&track.track_ref);
            if !known.is_some_and(|(known, missing)| {
                !missing && is_up_to_date(&known.info, track, has_title)
            }) {
                changed.push((track, has_title));
            }
        }
        // A few at a time, so that who writes in the meantime waits little.
        for batch in changed.chunks(SCAN_BATCH) {
            let tx = begin_write(&self.conn)?;
            for (track, has_title) in batch {
                let id = upsert_track_conn(&tx, track, *has_title)?;
                tx.execute("UPDATE tracks SET missing = 0 WHERE id = ?1", params![id])?;
            }
            tx.commit()?;
            std::thread::sleep(SCAN_BATCH_PAUSE);
        }

        // What the scan did not find may still exist: unreadable, or elsewhere.
        let mut moved = Vec::new();
        for (track_ref, (track, was_missing)) in stored {
            let missing = !matches!(&track_ref, TrackRef::Local(path) if path.is_file());
            if missing != was_missing {
                moved.push((track.id, missing));
            }
        }
        let tx = begin_write(&self.conn)?;
        for (id, missing) in moved {
            tx.execute(
                "UPDATE tracks SET missing = ?1 WHERE id = ?2",
                params![missing, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Register a locally downloaded file and link it to its online origin
    /// (`origin_kind` / `origin_ref`, schema v2).
    pub fn upsert_downloaded_track(
        &self,
        local_info: &TrackInfo,
        origin: &TrackRef,
    ) -> Result<i64> {
        let mut info = local_info.clone();
        if info.gain.origin == GainOrigin::Unknown
            && let Ok(Some(origin_row)) = self.get_track(origin)
            && origin_row.info.gain.origin != GainOrigin::Unknown
        {
            info.gain = origin_row.info.gain;
        }

        let tx = begin_write(&self.conn)?;
        let id = upsert_track_conn(&tx, &info, true)?;
        tx.execute("UPDATE tracks SET missing = 0 WHERE id = ?1", params![id])?;
        if !matches!(origin, TrackRef::Local(_)) {
            let (origin_kind, origin_ref) = track_ref_parts(origin);
            tx.execute(
                "UPDATE tracks \
                 SET origin_kind = ?1, origin_ref = ?2, updated_at = ?3 \
                 WHERE id = ?4",
                params![origin_kind, origin_ref, now_nanos(), id],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Return the local file path downloaded for `origin`, if registered and
    /// still present on disk.
    pub fn find_downloaded_path(&self, origin: &TrackRef) -> Result<Option<PathBuf>> {
        if matches!(origin, TrackRef::Local(_)) {
            return Ok(None);
        }
        let (origin_kind, origin_ref) = track_ref_parts(origin);
        let mut stmt = self.conn.prepare(
            "SELECT ref_value FROM tracks \
             WHERE source_kind = 'local' AND origin_kind = ?1 AND origin_ref = ?2 \
             ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![origin_kind, origin_ref], |row| {
            row.get::<_, String>(0)
        })?;
        for path_str in rows {
            let path = PathBuf::from(path_str?);
            if path.is_file() {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    /// Return a map of all downloaded online references to their existing local
    /// file paths (verifying each file still exists on disk).
    pub fn downloaded_refs(&self) -> Result<HashMap<TrackRef, PathBuf>> {
        let mut stmt = self.conn.prepare(
            "SELECT origin_kind, origin_ref, ref_value FROM tracks \
             WHERE source_kind = 'local' \
               AND origin_kind IS NOT NULL \
               AND origin_ref IS NOT NULL \
             ORDER BY updated_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (kind_str, ref_val, local_path) = row?;
            let path = PathBuf::from(local_path);
            if !path.is_file() {
                continue;
            }
            if let Some(origin) = build_online_ref(&kind_str, ref_val) {
                map.insert(origin, path);
            }
        }
        Ok(map)
    }

    /// Fetch a track by its stable reference.
    pub fn get_track(&self, track_ref: &TrackRef) -> Result<Option<LibraryTrack>> {
        let (source_kind, ref_value) = track_ref_parts(track_ref);
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM tracks t \
             WHERE t.source_kind = ?1 AND t.ref_value = ?2"
        );
        self.conn
            .query_row(&sql, params![source_kind, ref_value], row_to_track)
            .optional()
            .map_err(Error::from)
    }

    /// Insert the track if needed, toggle its favorite flag and return the new
    /// state.
    pub fn toggle_favorite(&self, info: &TrackInfo) -> Result<bool> {
        let id = self.upsert_track(info)?;
        let now = now_nanos();
        self.conn.execute(
            "UPDATE tracks \
             SET favorite = CASE WHEN favorite <> 0 THEN 0 ELSE 1 END, \
                 favorited_at = CASE WHEN favorite <> 0 THEN NULL ELSE ?1 END, \
                 updated_at = ?1 \
             WHERE id = ?2",
            params![now, id],
        )?;
        let favorite: i64 = self.conn.query_row(
            "SELECT favorite FROM tracks WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        Ok(favorite != 0)
    }

    /// List favorite tracks, most recently favorited first.
    pub fn list_favorites(&self) -> Result<Vec<LibraryTrack>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM tracks t \
             WHERE t.favorite <> 0 \
             ORDER BY COALESCE(t.favorited_at, t.updated_at) DESC, \
                      t.title COLLATE NOCASE ASC, t.id ASC"
        );
        query_tracks(&self.conn, &sql, [])
    }

    /// List local tracks ordered by artist, album, track number and title.
    pub fn list_local_tracks(&self) -> Result<Vec<LibraryTrack>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM tracks t \
             WHERE t.source_kind = 'local' AND t.missing = 0 \
             ORDER BY COALESCE(t.artist, '') COLLATE NOCASE ASC, \
                      COALESCE(t.album, '') COLLATE NOCASE ASC, \
                      COALESCE(t.track_number, 0) ASC, \
                      t.title COLLATE NOCASE ASC, t.id ASC"
        );
        query_tracks(&self.conn, &sql, [])
    }

    /// Increment the play counter and record the last play time. A local file
    /// that plays is certainly there.
    pub fn record_play(&self, track_ref: &TrackRef) -> Result<()> {
        let (source_kind, ref_value) = track_ref_parts(track_ref);
        let now = now_nanos();
        self.conn.execute(
            "UPDATE tracks \
             SET play_count = play_count + 1, last_played_at = ?1, updated_at = ?1, \
                 missing = 0 \
             WHERE source_kind = ?2 AND ref_value = ?3",
            params![now, source_kind, ref_value],
        )?;
        Ok(())
    }

    /// Update the cached loudness information of an existing track.
    pub fn update_gain(&self, track_ref: &TrackRef, gain: GainInfo) -> Result<()> {
        let (source_kind, ref_value) = track_ref_parts(track_ref);
        self.conn.execute(
            "UPDATE tracks \
             SET lufs = ?1, peak = ?2, gain_origin = ?3, updated_at = ?4 \
             WHERE source_kind = ?5 AND ref_value = ?6",
            params![
                gain.track_lufs,
                gain.track_peak,
                gain_origin_key(gain.origin),
                now_nanos(),
                source_kind,
                ref_value
            ],
        )?;
        Ok(())
    }

    /// Search title, artist and album with a case-insensitive substring match
    /// among the tracks of the library, saved albums and played tracks.
    pub fn search_tracks(&self, query: &str, limit: usize) -> Result<Vec<LibraryTrack>> {
        let needle = query.to_lowercase();
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM tracks t \
             WHERE {IN_LIBRARY} OR (t.play_count > 0 AND t.missing = 0) \
                OR EXISTS (SELECT 1 FROM album_tracks at JOIN albums a ON a.id = at.album_id \
                           WHERE at.track_id = t.id AND a.saved <> 0) \
             ORDER BY t.title COLLATE NOCASE ASC, t.id ASC"
        );
        let tracks = query_tracks(&self.conn, &sql, [])?;
        Ok(tracks
            .into_iter()
            .filter(|track| {
                let info = &track.info;
                info.title.to_lowercase().contains(&needle)
                    || info
                        .artist
                        .as_deref()
                        .is_some_and(|value| value.to_lowercase().contains(&needle))
                    || info
                        .album
                        .as_deref()
                        .is_some_and(|value| value.to_lowercase().contains(&needle))
            })
            .take(limit)
            .collect())
    }

    // ---------------------------------------------------------------------
    // Albums
    // ---------------------------------------------------------------------

    /// Insert or update an album and replace its ordered tracklist.
    ///
    /// An incoming unsaved album never clears an existing saved flag.
    pub fn upsert_album(&self, album: &AlbumInfo, tracks: &[TrackInfo]) -> Result<()> {
        let tx = begin_write(&self.conn)?;
        let now = now_nanos();
        tx.execute(
            "INSERT INTO albums \
                 (id, title, artist, year, cover, saved, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7) \
             ON CONFLICT (id) DO UPDATE SET \
                 title = excluded.title, \
                 artist = excluded.artist, \
                 year = excluded.year, \
                 cover = excluded.cover, \
                 saved = CASE WHEN excluded.saved = 0 \
                              THEN albums.saved ELSE excluded.saved END, \
                 updated_at = excluded.updated_at",
            params![
                album.id,
                album.title,
                album.artist,
                album.year.map(i64::from),
                album.cover,
                album.saved as i64,
                now
            ],
        )?;

        tx.execute(
            "DELETE FROM album_tracks WHERE album_id = ?1",
            params![album.id],
        )?;
        for (index, info) in tracks.iter().enumerate() {
            let track_id = upsert_track_conn(&tx, info, true)?;
            let position = i64::try_from(index).unwrap_or(i64::MAX).saturating_add(1);
            tx.execute(
                "INSERT INTO album_tracks (album_id, position, track_id) \
                 VALUES (?1, ?2, ?3)",
                params![album.id, position, track_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Set the saved flag of an album. Returns `true` when it existed.
    pub fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<bool> {
        let updated = self.conn.execute(
            "UPDATE albums SET saved = ?1, updated_at = ?2 WHERE id = ?3",
            params![saved as i64, now_nanos(), album_id],
        )?;
        Ok(updated > 0)
    }

    /// Fetch an album with its ordered tracklist.
    pub fn get_album(&self, album_id: &str) -> Result<Option<(AlbumInfo, Vec<LibraryTrack>)>> {
        let album = self
            .conn
            .query_row(
                "SELECT id, title, artist, year, cover, saved \
                 FROM albums WHERE id = ?1",
                params![album_id],
                row_to_album,
            )
            .optional()?;
        let Some(album) = album else {
            return Ok(None);
        };

        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM album_tracks at \
             JOIN tracks t ON t.id = at.track_id \
             WHERE at.album_id = ?1 \
             ORDER BY at.position ASC"
        );
        let tracks = query_tracks(&self.conn, &sql, params![album_id])?;
        Ok(Some((album, tracks)))
    }

    /// List saved albums in deterministic display order.
    pub fn list_saved_albums(&self) -> Result<Vec<AlbumInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, artist, year, cover, saved \
             FROM albums WHERE saved <> 0 \
             ORDER BY COALESCE(artist, '') COLLATE NOCASE ASC, \
                      COALESCE(year, 0) ASC, title COLLATE NOCASE ASC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_album)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Search saved albums by title or artist (case-insensitive substring match).
    pub fn search_albums(&self, query: &str, limit: usize) -> Result<Vec<AlbumInfo>> {
        let needle = query.to_lowercase();
        let albums = self.list_saved_albums()?;
        Ok(albums
            .into_iter()
            .filter(|album| {
                album.title.to_lowercase().contains(&needle)
                    || album
                        .artist
                        .as_deref()
                        .is_some_and(|a| a.to_lowercase().contains(&needle))
            })
            .take(limit)
            .collect())
    }

    /// List recently played tracks, most recent first.
    pub fn list_recently_played(&self, limit: usize) -> Result<Vec<LibraryTrack>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM tracks t \
             WHERE t.last_played_at IS NOT NULL \
             ORDER BY t.last_played_at DESC, t.id ASC \
             LIMIT ?1"
        );
        query_tracks(&self.conn, &sql, params![limit])
    }

    /// List most played tracks, highest play count first.
    pub fn list_most_played(&self, limit: usize) -> Result<Vec<LibraryTrack>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM tracks t \
             WHERE t.play_count > 0 \
             ORDER BY t.play_count DESC, \
                      COALESCE(t.last_played_at, t.updated_at) DESC, \
                      t.title COLLATE NOCASE ASC, t.id ASC \
             LIMIT ?1"
        );
        query_tracks(&self.conn, &sql, params![limit])
    }

    /// Totals for the information screen.
    pub fn stats(&self) -> Result<LibraryStats> {
        let mut stats = self.conn.query_row(
            "SELECT COUNT(CASE WHEN favorite <> 0 THEN 1 END), \
                    COALESCE(SUM(play_count), 0), \
                    COALESCE(SUM(play_count * (COALESCE(duration_nanos, 0) / 1000000)), 0), \
                    (SELECT COUNT(*) FROM playlists), \
                    (SELECT COUNT(*) FROM albums WHERE saved <> 0) \
             FROM tracks",
            [],
            |row| {
                Ok(LibraryStats {
                    favorites: row.get::<_, i64>(0)?.max(0) as usize,
                    plays: row.get::<_, i64>(1)?.max(0) as usize,
                    listened: Duration::from_millis(row.get::<_, i64>(2)?.max(0) as u64),
                    playlists: row.get::<_, i64>(3)?.max(0) as usize,
                    albums: row.get::<_, i64>(4)?.max(0) as usize,
                    ..LibraryStats::default()
                })
            },
        )?;
        let count = |row: &Row<'_>| Ok((row.get(0)?, row.get::<_, i64>(1)?.max(0) as usize));
        stats.top_artist = self
            .conn
            .query_row(
                "SELECT TRIM(artist), SUM(play_count) AS plays FROM tracks \
                 WHERE TRIM(COALESCE(artist, '')) <> '' AND play_count > 0 \
                 GROUP BY LOWER(TRIM(artist)) ORDER BY plays DESC, MAX(last_played_at) DESC LIMIT 1",
                [],
                count,
            )
            .optional()?;
        stats.top_track = self
            .conn
            .query_row(
                "SELECT title, play_count FROM tracks WHERE play_count > 0 \
                 ORDER BY play_count DESC, last_played_at DESC LIMIT 1",
                [],
                count,
            )
            .optional()?;
        Ok(stats)
    }

    /// Group library artists (from favorites, local files, playlists, and saved
    /// albums) case-insensitively, returning track and saved-album counts.
    pub fn list_library_artists(&self) -> Result<Vec<LibraryArtistSummary>> {
        let mut by_key: HashMap<String, LibraryArtistSummary> = HashMap::new();

        let mut track_stmt = self.conn.prepare(&format!(
            "SELECT t.artist, t.cover FROM tracks t \
             WHERE t.artist IS NOT NULL AND TRIM(t.artist) <> '' AND {IN_LIBRARY} \
             ORDER BY t.updated_at DESC, t.id ASC"
        ))?;
        let track_rows = track_stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        for row in track_rows {
            let (raw_artist, cover) = row?;
            let trimmed = raw_artist.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_lowercase();
            let entry = by_key.entry(key).or_insert_with(|| LibraryArtistSummary {
                name: trimmed.to_string(),
                track_count: 0,
                album_count: 0,
                cover: None,
            });
            entry.track_count += 1;
            if entry.cover.is_none()
                && let Some(c) = cover.filter(|s| !s.trim().is_empty())
            {
                entry.cover = Some(c);
            }
        }

        let mut album_stmt = self.conn.prepare(
            "SELECT artist, cover FROM albums \
             WHERE saved <> 0 AND artist IS NOT NULL AND TRIM(artist) <> '' \
             ORDER BY updated_at DESC, id ASC",
        )?;
        let album_rows = album_stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        for row in album_rows {
            let (raw_artist, cover) = row?;
            let trimmed = raw_artist.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_lowercase();
            let entry = by_key.entry(key).or_insert_with(|| LibraryArtistSummary {
                name: trimmed.to_string(),
                track_count: 0,
                album_count: 0,
                cover: None,
            });
            entry.album_count += 1;
            if entry.cover.is_none()
                && let Some(c) = cover.filter(|s| !s.trim().is_empty())
            {
                entry.cover = Some(c);
            }
        }

        let mut artists: Vec<LibraryArtistSummary> = by_key.into_values().collect();
        artists.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(artists)
    }

    /// List library tracks (favorites, local, or in any playlist) matching
    /// `artist` case-insensitively.
    pub fn list_tracks_by_artist(&self, artist: &str) -> Result<Vec<LibraryTrack>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM tracks t \
             WHERE {IN_LIBRARY} \
             ORDER BY COALESCE(t.album, '') COLLATE NOCASE ASC, \
                      COALESCE(t.track_number, 0) ASC, \
                      t.title COLLATE NOCASE ASC, t.id ASC"
        );
        let mut tracks = query_tracks(&self.conn, &sql, [])?;
        tracks.retain(|track| is_artist(track.info.artist.as_deref(), artist));
        Ok(tracks)
    }

    /// List saved albums matching `artist` case-insensitively.
    pub fn list_albums_by_artist(&self, artist: &str) -> Result<Vec<AlbumInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, artist, year, cover, saved \
             FROM albums WHERE saved <> 0 \
             ORDER BY COALESCE(year, 0) ASC, title COLLATE NOCASE ASC, id ASC",
        )?;
        let mut albums = stmt
            .query_map([], row_to_album)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        albums.retain(|album| is_artist(album.artist.as_deref(), artist));
        Ok(albums)
    }

    // ---------------------------------------------------------------------
    // Playlists
    // ---------------------------------------------------------------------

    /// Create a playlist and return its id. The name is trimmed.
    pub fn create_playlist(&self, name: &str) -> Result<i64> {
        let name = validated_playlist_name(name)?;
        let now = now_nanos();
        self.conn.execute(
            "INSERT INTO playlists (name, created_at, updated_at) \
             VALUES (?1, ?2, ?2)",
            params![name, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Rename a playlist. Returns `true` when it existed.
    pub fn rename_playlist(&self, id: i64, new_name: &str) -> Result<bool> {
        let name = validated_playlist_name(new_name)?;
        let updated = self.conn.execute(
            "UPDATE playlists SET name = ?1, updated_at = ?2 WHERE id = ?3",
            params![name, now_nanos(), id],
        )?;
        Ok(updated > 0)
    }

    /// Delete a playlist (its entries cascade; tracks are kept).
    pub fn delete_playlist(&self, id: i64) -> Result<bool> {
        let deleted = self
            .conn
            .execute("DELETE FROM playlists WHERE id = ?1", params![id])?;
        Ok(deleted > 0)
    }

    /// List playlists with their entry counts.
    pub fn list_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT p.id, p.name, COUNT(pt.track_id) \
             FROM playlists p \
             LEFT JOIN playlist_tracks pt ON pt.playlist_id = p.id \
             GROUP BY p.id, p.name \
             ORDER BY p.name COLLATE NOCASE ASC, p.id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let count: i64 = row.get(2)?;
            Ok(PlaylistSummary {
                id: row.get(0)?,
                name: row.get(1)?,
                track_count: usize::try_from(count).unwrap_or(0),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Create a playlist with its tracks, or nothing at all if that fails.
    /// `untagged` tracks are named after the file.
    pub fn import_playlist(
        &self,
        name: &str,
        tracks: &[TrackInfo],
        untagged: &HashSet<TrackRef>,
    ) -> Result<i64> {
        let name = validated_playlist_name(name)?;
        let tx = begin_write(&self.conn)?;
        tx.execute(
            "INSERT INTO playlists (name, created_at, updated_at) VALUES (?1, ?2, ?2)",
            params![name, now_nanos()],
        )?;
        let id = tx.last_insert_rowid();
        for (position, track) in (0i64..).zip(tracks) {
            let track_id = upsert_track_conn(&tx, track, !untagged.contains(&track.track_ref))?;
            tx.execute(
                "INSERT INTO playlist_tracks (playlist_id, position, track_id) \
                 VALUES (?1, ?2, ?3)",
                params![id, position, track_id],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Append a track (upserted if needed) to a playlist.
    pub fn add_track_to_playlist(&self, playlist_id: i64, info: &TrackInfo) -> Result<()> {
        let tx = begin_write(&self.conn)?;
        append_entry(&tx, playlist_id, info)?;
        tx.commit()?;
        Ok(())
    }

    /// Put back a removed entry where it was, or at the end if the playlist is
    /// shorter now.
    pub fn restore_playlist_entry(
        &self,
        playlist_id: i64,
        position: usize,
        info: &TrackInfo,
    ) -> Result<()> {
        let tx = begin_write(&self.conn)?;
        let last = append_entry(&tx, playlist_id, info)?;
        if let Ok(position) = i64::try_from(position)
            && position < last
        {
            move_entry(&tx, playlist_id, last, position)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Remove the entry at a 0-based playlist position and compact the
    /// remaining positions. Returns `false`, changing nothing, when the entry
    /// there is not `expected`.
    pub fn remove_playlist_entry(
        &self,
        playlist_id: i64,
        position: usize,
        expected: &TrackRef,
    ) -> Result<bool> {
        let (source_kind, ref_value) = track_ref_parts(expected);
        let position = i64::try_from(position).map_err(|_| {
            Error::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "playlist position is too large",
            ))
        })?;

        let tx = begin_write(&self.conn)?;
        let deleted = tx.execute(
            "DELETE FROM playlist_tracks \
             WHERE playlist_id = ?1 AND position = ?2 AND track_id = \
                 (SELECT id FROM tracks WHERE source_kind = ?3 AND ref_value = ?4)",
            params![playlist_id, position, source_kind, ref_value],
        )?;
        if deleted == 0 {
            tx.commit()?;
            return Ok(false);
        }

        // Shift positions down by one without transient primary-key clashes:
        // first move the affected rows to distinct negative positions, then
        // map them back to their final non-negative values.
        tx.execute(
            "UPDATE playlist_tracks SET position = -position - 1 \
             WHERE playlist_id = ?1 AND position > ?2",
            params![playlist_id, position],
        )?;
        tx.execute(
            "UPDATE playlist_tracks SET position = -position - 2 \
             WHERE playlist_id = ?1 AND position < 0",
            params![playlist_id],
        )?;
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![now_nanos(), playlist_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// List a playlist's tracks in playlist order (duplicates included).
    pub fn list_playlist_tracks(&self, playlist_id: i64) -> Result<Vec<LibraryTrack>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM playlist_tracks pt \
             JOIN tracks t ON t.id = pt.track_id \
             WHERE pt.playlist_id = ?1 \
             ORDER BY pt.position ASC"
        );
        query_tracks(&self.conn, &sql, params![playlist_id])
    }

    /// Return `true` when `playlist_id` already contains at least one entry for
    /// `track_ref`.
    pub fn playlist_contains_track(&self, playlist_id: i64, track_ref: &TrackRef) -> Result<bool> {
        let (source_kind, ref_value) = track_ref_parts(track_ref);
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM playlist_tracks pt \
                 JOIN tracks t ON t.id = pt.track_id \
                 WHERE pt.playlist_id = ?1 AND t.source_kind = ?2 AND t.ref_value = ?3 \
                 LIMIT 1",
                params![playlist_id, source_kind, ref_value],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Move a playlist entry from 0-based `from` to 0-based `to`, shifting the
    /// entries in between while keeping positions contiguous.
    pub fn move_playlist_position(&self, playlist_id: i64, from: usize, to: usize) -> Result<bool> {
        if from == to {
            return Ok(false);
        }
        let from_i = i64::try_from(from).map_err(|_| {
            Error::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "playlist position is too large",
            ))
        })?;
        let to_i = i64::try_from(to).map_err(|_| {
            Error::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "playlist position is too large",
            ))
        })?;

        let tx = begin_write(&self.conn)?;
        let moved = move_entry(&tx, playlist_id, from_i, to_i)?;
        tx.commit()?;
        Ok(moved)
    }

    /// List a playlist's tracks in playlist order together with each entry's
    /// stored 0-based `position`, so callers can remove the right entry even
    /// after sorting or filtering the rows in memory.
    pub fn list_playlist_entries(&self, playlist_id: i64) -> Result<Vec<(usize, LibraryTrack)>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}, pt.position FROM playlist_tracks pt \
             JOIN tracks t ON t.id = pt.track_id \
             WHERE pt.playlist_id = ?1 \
             ORDER BY pt.position ASC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![playlist_id], |row| {
            let track = row_to_track(row)?;
            let position: i64 = row.get(16)?;
            Ok((usize::try_from(position).unwrap_or(usize::MAX), track))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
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

/// Adds a track at the end of a playlist and returns its position.
fn append_entry(conn: &Connection, playlist_id: i64, info: &TrackInfo) -> Result<i64> {
    let track_id = upsert_track_conn(conn, info, true)?;
    let position = conn.query_row(
        "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_tracks WHERE playlist_id = ?1",
        params![playlist_id],
        |row| row.get(0),
    )?;
    conn.execute(
        "INSERT INTO playlist_tracks (playlist_id, position, track_id) VALUES (?1, ?2, ?3)",
        params![playlist_id, position, track_id],
    )?;
    conn.execute(
        "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
        params![now_nanos(), playlist_id],
    )?;
    Ok(position)
}

/// Moves a playlist entry, shifting those in between. `false` if there is no
/// such entry.
fn move_entry(conn: &Connection, playlist_id: i64, from: i64, to: i64) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id = ?1",
        params![playlist_id],
        |row| row.get(0),
    )?;
    if from >= count || to >= count {
        return Ok(false);
    }

    // Park the moving row at -1, shift the intermediate slice through
    // negative values <= -10 to avoid transient PK collisions, then land
    // the moving row at `to`.
    let moved = conn.execute(
        "UPDATE playlist_tracks SET position = -1 \
         WHERE playlist_id = ?1 AND position = ?2",
        params![playlist_id, from],
    )?;
    if moved == 0 {
        return Ok(false);
    }

    if from < to {
        conn.execute(
            "UPDATE playlist_tracks SET position = -position - 10 \
             WHERE playlist_id = ?1 AND position > ?2 AND position <= ?3",
            params![playlist_id, from, to],
        )?;
        conn.execute(
            "UPDATE playlist_tracks SET position = -position - 11 \
             WHERE playlist_id = ?1 AND position <= -10",
            params![playlist_id],
        )?;
    } else {
        conn.execute(
            "UPDATE playlist_tracks SET position = -position - 10 \
             WHERE playlist_id = ?1 AND position >= ?2 AND position < ?3",
            params![playlist_id, to, from],
        )?;
        conn.execute(
            "UPDATE playlist_tracks SET position = -position - 9 \
             WHERE playlist_id = ?1 AND position <= -10",
            params![playlist_id],
        )?;
    }

    conn.execute(
        "UPDATE playlist_tracks SET position = ?1 \
         WHERE playlist_id = ?2 AND position = -1",
        params![to, playlist_id],
    )?;
    conn.execute(
        "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
        params![now_nanos(), playlist_id],
    )?;
    Ok(true)
}

fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 1 {
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        return Ok(());
    }
    if version < SCHEMA_VERSION {
        let tx = begin_write(conn)?;
        if !table_has_column(&tx, "tracks", "missing")? {
            tx.execute(
                "ALTER TABLE tracks ADD COLUMN missing INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        // No query could use them.
        tx.execute_batch(
            "DROP INDEX IF EXISTS idx_tracks_source;
             DROP INDEX IF EXISTS idx_tracks_favorites;
             DROP INDEX IF EXISTS idx_tracks_local_order;",
        )?;
        if !table_has_column(&tx, "tracks", "origin_kind")? {
            tx.execute("ALTER TABLE tracks ADD COLUMN origin_kind TEXT", [])?;
        }
        if !table_has_column(&tx, "tracks", "origin_ref")? {
            tx.execute("ALTER TABLE tracks ADD COLUMN origin_ref TEXT", [])?;
        }
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_tracks_origin \
             ON tracks (origin_kind, origin_ref)",
            [],
        )?;
        unify_soundcloud_refs(&tx)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
    }
    Ok(())
}

/// Older versions stored SoundCloud addresses as they were typed: brings them
/// to the one spelling of [`TrackRef::soundcloud`], merging the duplicates.
fn unify_soundcloud_refs(conn: &Connection) -> Result<()> {
    let respelled = |sql: &str| -> Result<Vec<(i64, String)>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|(id, url)| (id, track_ref_parts(&TrackRef::soundcloud(&url)).1, url))
            .filter(|(_, new, old)| new != old)
            .map(|(id, new, _)| (id, new))
            .collect())
    };
    for (id, url) in
        respelled("SELECT id, origin_ref FROM tracks WHERE origin_kind = 'soundcloud'")?
    {
        conn.execute(
            "UPDATE tracks SET origin_ref = ?1 WHERE id = ?2",
            params![url, id],
        )?;
    }
    for (id, url) in respelled("SELECT id, ref_value FROM tracks WHERE source_kind = 'soundcloud'")?
    {
        let twin: Option<i64> = conn
            .query_row(
                "SELECT id FROM tracks WHERE source_kind = 'soundcloud' AND ref_value = ?1",
                params![url],
                |row| row.get(0),
            )
            .optional()?;
        let Some(twin) = twin else {
            conn.execute(
                "UPDATE tracks SET ref_value = ?1 WHERE id = ?2",
                params![url, id],
            )?;
            continue;
        };
        for table in ["playlist_tracks", "album_tracks"] {
            conn.execute(
                &format!("UPDATE {table} SET track_id = ?1 WHERE track_id = ?2"),
                params![twin, id],
            )?;
        }
        conn.execute(
            "UPDATE tracks SET \
                 favorite = MAX(tracks.favorite, old.favorite), \
                 favorited_at = COALESCE(tracks.favorited_at, old.favorited_at), \
                 play_count = tracks.play_count + old.play_count, \
                 last_played_at = NULLIF(MAX(COALESCE(tracks.last_played_at, 0), \
                                             COALESCE(old.last_played_at, 0)), 0) \
             FROM tracks AS old WHERE tracks.id = ?1 AND old.id = ?2",
            params![twin, id],
        )?;
        conn.execute("DELETE FROM tracks WHERE id = ?1", params![id])?;
    }
    Ok(())
}

fn table_has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for name in names {
        if name?.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// SQLite only ignores the case of ASCII letters.
fn is_artist(credit: Option<&str>, artist: &str) -> bool {
    credit.is_some_and(|credit| credit.trim().to_lowercase() == artist.trim().to_lowercase())
}

/// Whether [`upsert_track_conn`] would leave `stored` as it is.
fn is_up_to_date(stored: &TrackInfo, info: &TrackInfo, overwrite_title: bool) -> bool {
    fn same<T: PartialEq>(stored: &Option<T>, new: &Option<T>) -> bool {
        new.is_none() || new == stored
    }
    (!overwrite_title || info.has_placeholder_title() || info.title == stored.title)
        && same(&stored.artist, &info.artist)
        && same(&stored.album, &info.album)
        && same(&stored.track_number, &info.track_number)
        && same(&stored.duration, &info.duration)
        && same(&stored.cover, &info.cover)
        && (info.gain.origin == GainOrigin::Unknown || info.gain == stored.gain)
}

fn upsert_track_conn(conn: &Connection, info: &TrackInfo, overwrite_title: bool) -> Result<i64> {
    let overwrite_title = overwrite_title && !info.has_placeholder_title();
    let (source_kind, ref_value) = track_ref_parts(&info.track_ref);
    let now = now_nanos();
    let duration_nanos = info
        .duration
        .map(|duration| duration.as_nanos().min(i64::MAX as u128) as i64);

    conn.execute(
        "INSERT INTO tracks \
             (source_kind, ref_value, title, artist, album, track_number, \
              duration_nanos, cover, lufs, peak, gain_origin, \
              created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12) \
         ON CONFLICT (source_kind, ref_value) DO UPDATE SET \
             title = CASE WHEN ?13 <> 0 THEN excluded.title ELSE tracks.title END, \
             artist = COALESCE(excluded.artist, tracks.artist), \
             album = COALESCE(excluded.album, tracks.album), \
             track_number = COALESCE(excluded.track_number, tracks.track_number), \
             duration_nanos = COALESCE(excluded.duration_nanos, tracks.duration_nanos), \
             cover = COALESCE(excluded.cover, tracks.cover), \
             lufs = CASE WHEN excluded.gain_origin = 'unknown' \
                         THEN tracks.lufs ELSE excluded.lufs END, \
             peak = CASE WHEN excluded.gain_origin = 'unknown' \
                         THEN tracks.peak ELSE excluded.peak END, \
             gain_origin = CASE WHEN excluded.gain_origin = 'unknown' \
                                THEN tracks.gain_origin ELSE excluded.gain_origin END, \
             updated_at = excluded.updated_at",
        params![
            source_kind,
            ref_value,
            info.title,
            info.artist,
            info.album,
            info.track_number.map(i64::from),
            duration_nanos,
            info.cover,
            info.gain.track_lufs,
            info.gain.track_peak,
            gain_origin_key(info.gain.origin),
            now,
            overwrite_title as i64
        ],
    )?;

    let id = conn.query_row(
        "SELECT id FROM tracks WHERE source_kind = ?1 AND ref_value = ?2",
        params![source_kind, ref_value],
        |row| row.get(0),
    )?;
    Ok(id)
}

fn query_tracks<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<LibraryTrack>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params, row_to_track)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn row_to_track(row: &Row<'_>) -> rusqlite::Result<LibraryTrack> {
    let source_kind: String = row.get(1)?;
    let ref_value: String = row.get(2)?;
    let kind = source_kind_from_key(&source_kind)
        .ok_or_else(|| conversion_error(1, format!("unknown track source kind {source_kind:?}")))?;
    let track_ref = match kind {
        SourceKind::Local => TrackRef::Local(PathBuf::from(&ref_value)),
        SourceKind::YouTube => TrackRef::YouTube(ref_value),
        SourceKind::SoundCloud => TrackRef::SoundCloud(ref_value),
        SourceKind::Http => TrackRef::Http(ref_value),
    };

    let track_number: Option<i64> = row.get(6)?;
    let track_number = track_number.and_then(|value| u32::try_from(value).ok());
    let duration_nanos: Option<i64> = row.get(7)?;
    let duration = duration_nanos
        .and_then(|value| u64::try_from(value).ok())
        .map(Duration::from_nanos);
    let gain_origin: String = row.get(11)?;
    let origin = gain_origin_from_key(&gain_origin)
        .ok_or_else(|| conversion_error(11, format!("unknown gain origin {gain_origin:?}")))?;
    let favorite: i64 = row.get(12)?;
    let play_count: i64 = row.get(13)?;

    Ok(LibraryTrack {
        id: row.get(0)?,
        info: TrackInfo {
            track_ref,
            title: row.get(3)?,
            artist: row.get(4)?,
            album: row.get(5)?,
            track_number,
            duration,
            cover: row.get(8)?,
            gain: GainInfo {
                track_lufs: row.get(9)?,
                track_peak: row.get(10)?,
                origin,
            },
        },
        favorite: favorite != 0,
        play_count: u64::try_from(play_count).unwrap_or(0),
        favorited_at: row.get(14)?,
        last_played_at: row.get(15)?,
    })
}

fn row_to_album(row: &Row<'_>) -> rusqlite::Result<AlbumInfo> {
    let year: Option<i64> = row.get(3)?;
    let saved: i64 = row.get(5)?;
    Ok(AlbumInfo {
        id: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        year: year.and_then(|value| u32::try_from(value).ok()),
        cover: row.get(4)?,
        saved: saved != 0,
    })
}

fn validated_playlist_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "playlist name cannot be empty",
        )));
    }
    Ok(name)
}

fn conversion_error(index: usize, message: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(io::Error::new(io::ErrorKind::InvalidData, message)),
    )
}

fn track_ref_parts(track_ref: &TrackRef) -> (&'static str, String) {
    match track_ref {
        TrackRef::Local(path) => ("local", path.to_string_lossy().into_owned()),
        TrackRef::YouTube(id) => ("youtube", id.clone()),
        TrackRef::SoundCloud(url) => ("soundcloud", url.clone()),
        TrackRef::Http(url) => ("http", url.clone()),
    }
}

fn source_kind_from_key(value: &str) -> Option<SourceKind> {
    match value {
        "local" => Some(SourceKind::Local),
        "youtube" => Some(SourceKind::YouTube),
        "soundcloud" => Some(SourceKind::SoundCloud),
        "http" => Some(SourceKind::Http),
        _ => None,
    }
}

fn build_online_ref(kind: &str, ref_value: String) -> Option<TrackRef> {
    match kind {
        "youtube" => Some(TrackRef::YouTube(ref_value)),
        "soundcloud" => Some(TrackRef::SoundCloud(ref_value)),
        "http" => Some(TrackRef::Http(ref_value)),
        _ => None,
    }
}

fn gain_origin_key(origin: GainOrigin) -> &'static str {
    match origin {
        GainOrigin::Unknown => "unknown",
        GainOrigin::ReplayGain => "replaygain",
        GainOrigin::R128 => "r128",
        GainOrigin::YouTube => "youtube",
        GainOrigin::Measured => "measured",
    }
}

fn gain_origin_from_key(value: &str) -> Option<GainOrigin> {
    match value {
        "unknown" => Some(GainOrigin::Unknown),
        "replaygain" => Some(GainOrigin::ReplayGain),
        "r128" => Some(GainOrigin::R128),
        "youtube" => Some(GainOrigin::YouTube),
        "measured" => Some(GainOrigin::Measured),
        _ => None,
    }
}

fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_nanos().min(i64::MAX as u128) as i64
        })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::*;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "musicah-library-{}-{timestamp}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temporary library directory");
            Self(path)
        }

        fn db_path(&self) -> PathBuf {
            self.0.join("library.db")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn youtube(id: &str) -> TrackRef {
        TrackRef::YouTube(id.to_owned())
    }

    fn track(track_ref: TrackRef, title: &str) -> TrackInfo {
        TrackInfo::new(track_ref, title)
    }

    fn titles(tracks: &[LibraryTrack]) -> Vec<&str> {
        tracks
            .iter()
            .map(|track| track.info.title.as_str())
            .collect()
    }

    #[test]
    fn sparser_metadata_does_not_erase_known_fields() {
        let library = Library::open_in_memory().expect("open library");
        let reference = TrackRef::YouTube("hzRltUL5M3k".to_string());
        let mut full = TrackInfo::new(reference.clone(), "Change (In the House of Flies)");
        full.artist = Some("Deftones".to_string());
        full.album = Some("White Pony".to_string());
        full.track_number = Some(3);
        full.cover = Some("https://i.ytimg.com/cover.jpg".to_string());
        library.upsert_track(&full).expect("insert from album view");

        // The same track seen again from a search result without album data.
        let sparse = TrackInfo::new(reference.clone(), "Change (In The House Of Flies)");
        library.upsert_track(&sparse).expect("upsert from search");

        let stored = library
            .get_track(&reference)
            .expect("read")
            .expect("exists")
            .info;
        assert_eq!(
            stored.title, "Change (In The House Of Flies)",
            "title follows the latest source"
        );
        assert_eq!(stored.artist.as_deref(), Some("Deftones"));
        assert_eq!(stored.album.as_deref(), Some("White Pony"));
        assert_eq!(stored.track_number, Some(3));
        assert_eq!(
            stored.cover.as_deref(),
            Some("https://i.ytimg.com/cover.jpg")
        );
    }

    #[test]
    fn schema_is_idempotent_and_persists_data() {
        let dir = TempDir::new();
        let path = dir.db_path();
        let reference = youtube("persisted");

        {
            let library = Library::open(&path).expect("open database");
            let info = track(reference.clone(), "Persisted");
            assert!(library.toggle_favorite(&info).expect("favorite"));
        }

        {
            let library = Library::open(&path).expect("reopen database");
            let stored = library
                .get_track(&reference)
                .expect("read track")
                .expect("track should persist");
            assert_eq!(stored.info.title, "Persisted");
            assert!(stored.favorite);
        }

        let memory = Library::open_in_memory().expect("in-memory database");
        assert!(memory.list_favorites().expect("favorites").is_empty());
    }

    #[test]
    fn track_round_trip_for_all_sources_preserves_personal_state() {
        let library = Library::open_in_memory().expect("open library");
        let references = [
            TrackRef::Local(PathBuf::from("/music/artist/album/01.flac")),
            youtube("dQw4w9WgXcQ"),
            TrackRef::SoundCloud("https://soundcloud.com/artist/track".to_owned()),
            TrackRef::Http("https://example.com/audio.ogg".to_owned()),
        ];

        for (index, reference) in references.iter().enumerate() {
            let mut info = track(reference.clone(), &format!("Title {index}"));
            info.artist = Some("Artist".to_owned());
            info.album = Some("Album".to_owned());
            info.track_number = Some(2);
            info.duration = Some(Duration::from_millis(215_500));
            info.cover = Some("cover.jpg".to_owned());

            let id = library.upsert_track(&info).expect("upsert track");
            let stored = library
                .get_track(reference)
                .expect("read track")
                .expect("track exists");
            assert_eq!(stored.id, id);
            assert_eq!(stored.info, info);
            assert!(!stored.favorite);
            assert_eq!(stored.play_count, 0);
        }

        let reference = references[1].clone();
        assert!(
            library
                .toggle_favorite(&track(reference.clone(), "Second"))
                .expect("favorite")
        );
        library.record_play(&reference).expect("play");
        library.record_play(&reference).expect("play");
        let gain = GainInfo {
            track_lufs: Some(-11.25),
            track_peak: Some(0.91),
            origin: GainOrigin::Measured,
        };
        library.update_gain(&reference, gain).expect("update gain");

        let mut refreshed = track(reference.clone(), "Renamed");
        refreshed.artist = Some("New Artist".to_owned());
        refreshed.gain = GainInfo::default();
        library.upsert_track(&refreshed).expect("refresh metadata");

        let stored = library
            .get_track(&reference)
            .expect("read track")
            .expect("track exists");
        assert_eq!(stored.info.title, "Renamed");
        assert_eq!(stored.info.artist.as_deref(), Some("New Artist"));
        assert!(stored.favorite);
        assert_eq!(stored.play_count, 2);
        assert_eq!(stored.info.gain, gain);
    }

    #[test]
    fn toggle_favorite_inserts_and_unfavorites() {
        let library = Library::open_in_memory().expect("open library");
        let first = track(youtube("first"), "First");
        let second = track(youtube("second"), "Second");

        assert!(library.toggle_favorite(&first).expect("toggle on"));
        let stored = library
            .get_track(&first.track_ref)
            .expect("read track")
            .expect("track exists");
        assert!(stored.favorite);

        assert!(!library.toggle_favorite(&first).expect("toggle off"));
        let stored = library
            .get_track(&first.track_ref)
            .expect("read track")
            .expect("track exists");
        assert!(!stored.favorite);

        assert!(library.toggle_favorite(&first).expect("toggle on"));
        assert!(library.toggle_favorite(&second).expect("toggle on"));
        let favorites = library.list_favorites().expect("list favorites");
        assert_eq!(favorites.len(), 2);
        let mut names = titles(&favorites);
        names.sort_unstable();
        assert_eq!(names, ["First", "Second"]);
    }

    #[test]
    fn stats_add_up() {
        let library = Library::open_in_memory().expect("open");
        assert_eq!(library.stats().expect("stats"), LibraryStats::default());

        let mut plays =
            [("a", "Mina", 2), ("b", "mina ", 1), ("c", "Lucio", 2)].map(|(id, artist, plays)| {
                let mut info = TrackInfo::new(TrackRef::YouTube(id.into()), format!("Song {id}"));
                info.artist = Some(artist.into());
                info.duration = Some(Duration::from_secs(60));
                (info, plays)
            });
        plays[2].0.duration = None;
        for (info, plays) in &plays {
            library.upsert_track(info).expect("upsert");
            for _ in 0..*plays {
                library.record_play(&info.track_ref).expect("play");
            }
        }
        library.toggle_favorite(&plays[0].0).expect("favorite");
        library.create_playlist("Mix").expect("playlist");

        let stats = library.stats().expect("stats");
        assert_eq!(
            (stats.favorites, stats.playlists, stats.albums, stats.plays),
            (1, 1, 0, 5)
        );
        assert_eq!(stats.listened, Duration::from_secs(180));
        // Same artist written in two ways.
        assert_eq!(stats.top_artist.map(|(_, plays)| plays), Some(3));
        // On a tie, the last one played.
        assert_eq!(stats.top_track, Some(("Song c".to_string(), 2)));
    }

    #[test]
    fn record_play_increments_count() {
        let library = Library::open_in_memory().expect("open library");
        let info = track(youtube("plays"), "Played");
        library.upsert_track(&info).expect("upsert track");

        for _ in 0..3 {
            library.record_play(&info.track_ref).expect("record play");
        }
        let stored = library
            .get_track(&info.track_ref)
            .expect("read track")
            .expect("track exists");
        assert_eq!(stored.play_count, 3);

        library.record_play(&info.track_ref).expect("record play");
        let stored = library
            .get_track(&info.track_ref)
            .expect("read track")
            .expect("track exists");
        assert_eq!(stored.play_count, 4);
    }

    #[test]
    fn update_gain_persists_measured_values() {
        let library = Library::open_in_memory().expect("open library");
        let info = track(youtube("gain"), "Gain");
        library.upsert_track(&info).expect("upsert track");

        let gain = GainInfo {
            track_lufs: Some(-9.5),
            track_peak: Some(0.987),
            origin: GainOrigin::Measured,
        };
        library
            .update_gain(&info.track_ref, gain)
            .expect("update gain");

        let stored = library
            .get_track(&info.track_ref)
            .expect("read track")
            .expect("track exists");
        assert_eq!(stored.info.gain, gain);
    }

    #[test]
    fn albums_keep_ordered_tracklists_and_saved_flag() {
        let library = Library::open_in_memory().expect("open library");
        let album = AlbumInfo {
            id: "ytm:MPREb_test".to_owned(),
            title: "Album".to_owned(),
            artist: Some("Artist".to_owned()),
            year: Some(2020),
            cover: Some("cover.jpg".to_owned()),
            saved: false,
        };
        let album_tracks = [
            track(youtube("one"), "One"),
            track(youtube("two"), "Two"),
            track(youtube("three"), "Three"),
        ];
        library
            .upsert_album(&album, &album_tracks)
            .expect("upsert album");

        let (stored_album, stored_tracks) = library
            .get_album(&album.id)
            .expect("get album")
            .expect("album exists");
        assert_eq!(stored_album, album);
        assert_eq!(titles(&stored_tracks), ["One", "Two", "Three"]);

        assert!(
            library
                .list_saved_albums()
                .expect("saved albums")
                .is_empty()
        );
        assert!(library.set_album_saved(&album.id, true).expect("save"));
        assert_eq!(
            library.list_saved_albums().expect("saved albums"),
            [AlbumInfo {
                saved: true,
                ..album.clone()
            }]
        );

        let updated_album = AlbumInfo {
            title: "Album Updated".to_owned(),
            saved: false,
            ..album.clone()
        };
        let updated_tracks = [
            track(youtube("three"), "Three"),
            track(youtube("one"), "One"),
        ];
        library
            .upsert_album(&updated_album, &updated_tracks)
            .expect("update album");

        let (stored_album, stored_tracks) = library
            .get_album(&album.id)
            .expect("get album")
            .expect("album exists");
        assert!(
            stored_album.saved,
            "saved flag must survive an unsaved upsert"
        );
        assert_eq!(stored_album.title, "Album Updated");
        assert_eq!(titles(&stored_tracks), ["Three", "One"]);
    }

    #[test]
    fn playlist_entries_carry_stored_positions_and_timestamps() {
        let library = Library::open_in_memory().expect("open library");
        let id = library.create_playlist("Mix").expect("create");
        let a = track(youtube("aaa"), "Alpha");
        let b = track(youtube("bbb"), "Bravo");
        for tr in [&a, &b, &a] {
            library.add_track_to_playlist(id, tr).expect("add");
        }
        library.record_play(&b.track_ref).expect("play");
        library.toggle_favorite(&a).expect("favorite");

        let entries = library.list_playlist_entries(id).expect("entries");
        let summary: Vec<(usize, &str)> = entries
            .iter()
            .map(|(pos, tr)| (*pos, tr.info.title.as_str()))
            .collect();
        assert_eq!(summary, [(0, "Alpha"), (1, "Bravo"), (2, "Alpha")]);
        assert!(entries[1].1.last_played_at.is_some());
        assert!(entries[0].1.last_played_at.is_none());
        assert!(entries[0].1.favorited_at.is_some());
        assert!(entries[1].1.favorited_at.is_none());

        assert!(
            library
                .remove_playlist_entry(id, 0, &a.track_ref)
                .expect("remove")
        );
        let positions: Vec<usize> = library
            .list_playlist_entries(id)
            .expect("entries")
            .into_iter()
            .map(|(pos, _)| pos)
            .collect();
        assert_eq!(positions, [0, 1], "positions stay compact after removal");
    }

    #[test]
    fn playlists_support_crud_duplicates_and_cascade() {
        let library = Library::open_in_memory().expect("open library");
        let id = library.create_playlist("  Road Trip  ").expect("create");
        assert_eq!(
            library.list_playlists().expect("list playlists"),
            [PlaylistSummary {
                id,
                name: "Road Trip".to_owned(),
                track_count: 0,
            }]
        );

        assert!(library.rename_playlist(id, "Renamed").expect("rename"));
        assert!(!library.rename_playlist(id + 999, "Nope").expect("rename"));
        let empty_name = library.create_playlist("   ").unwrap_err();
        assert!(
            matches!(empty_name, Error::Io(ref error) if error.kind() == io::ErrorKind::InvalidInput)
        );

        let first = track(youtube("first"), "First");
        let second = track(youtube("second"), "Second");
        library
            .add_track_to_playlist(id, &first)
            .expect("add first");
        library
            .add_track_to_playlist(id, &second)
            .expect("add second");
        library
            .add_track_to_playlist(id, &first)
            .expect("add duplicate");

        assert_eq!(
            titles(&library.list_playlist_tracks(id).expect("list tracks")),
            ["First", "Second", "First"]
        );
        assert_eq!(
            library.list_playlists().expect("list playlists"),
            [PlaylistSummary {
                id,
                name: "Renamed".to_owned(),
                track_count: 3,
            }]
        );

        assert!(
            library
                .remove_playlist_entry(id, 1, &second.track_ref)
                .expect("remove middle")
        );
        assert_eq!(
            titles(&library.list_playlist_tracks(id).expect("list tracks")),
            ["First", "First"]
        );
        assert!(
            !library
                .remove_playlist_entry(id, 99, &first.track_ref)
                .expect("remove missing")
        );
        assert!(
            library
                .remove_playlist_entry(id, 0, &first.track_ref)
                .expect("remove first")
        );
        assert!(
            !library
                .remove_playlist_entry(id, 0, &second.track_ref)
                .expect("remove another track")
        );

        let positions: Vec<i64> = library
            .conn
            .prepare(
                "SELECT position FROM playlist_tracks \
                 WHERE playlist_id = ?1 ORDER BY position",
            )
            .expect("prepare positions")
            .query_map(params![id], |row| row.get(0))
            .expect("query positions")
            .collect::<rusqlite::Result<_>>()
            .expect("collect positions");
        assert_eq!(positions, [0]);

        assert!(library.delete_playlist(id).expect("delete playlist"));
        assert!(!library.delete_playlist(id).expect("delete again"));
        assert!(library.list_playlists().expect("list playlists").is_empty());
        assert!(
            library
                .list_playlist_tracks(id)
                .expect("list deleted playlist")
                .is_empty()
        );
        assert!(
            library
                .get_track(&first.track_ref)
                .expect("read first")
                .is_some()
        );
        assert!(
            library
                .get_track(&second.track_ref)
                .expect("read second")
                .is_some()
        );
    }

    #[test]
    fn search_matches_title_artist_and_album_case_insensitively() {
        let library = Library::open_in_memory().expect("open library");
        let mut digital = track(youtube("digital"), "Digital Bath");
        digital.artist = Some("Deftones".to_owned());
        digital.album = Some("White Pony".to_owned());
        let mut change = track(youtube("change"), "Change (In the House of Flies)");
        change.artist = Some("Deftones".to_owned());
        change.album = Some("Around the Fur".to_owned());
        let mut something = track(youtube("something"), "Something");
        something.artist = Some("Other Artist".to_owned());
        something.album = Some("White Pony".to_owned());

        for info in [&digital, &change, &something] {
            library.toggle_favorite(info).expect("add track");
        }

        assert_eq!(
            titles(&library.search_tracks("digital", 10).expect("search title")),
            ["Digital Bath"]
        );
        assert_eq!(
            titles(
                &library
                    .search_tracks("DEFTONES", 10)
                    .expect("search artist")
            ),
            ["Change (In the House of Flies)", "Digital Bath"]
        );
        assert_eq!(
            titles(
                &library
                    .search_tracks("white pony", 10)
                    .expect("search album")
            ),
            ["Digital Bath", "Something"]
        );
        assert!(
            library
                .search_tracks("not present", 10)
                .expect("search miss")
                .is_empty()
        );
        assert_eq!(
            library.search_tracks("deftones", 1).expect("limited").len(),
            1
        );
    }

    #[test]
    fn local_tracks_are_filtered_and_sorted() {
        let library = Library::open_in_memory().expect("open library");
        let mut beta = track(TrackRef::Local(PathBuf::from("/music/beta.flac")), "Zulu");
        beta.artist = Some("Beta".to_owned());
        beta.album = Some("Second".to_owned());
        beta.track_number = Some(2);

        let mut alpha = track(TrackRef::Local(PathBuf::from("/music/alpha.flac")), "Beta");
        alpha.artist = Some("Alpha".to_owned());
        alpha.album = Some("First".to_owned());
        alpha.track_number = Some(1);

        let mut alpha_first = track(
            TrackRef::Local(PathBuf::from("/music/alpha-first.flac")),
            "Alpha",
        );
        alpha_first.artist = Some("Alpha".to_owned());
        alpha_first.album = Some("First".to_owned());
        alpha_first.track_number = Some(1);

        let no_artist = track(
            TrackRef::Local(PathBuf::from("/music/unknown.flac")),
            "No Artist",
        );
        let online = track(youtube("online"), "Online");

        for info in [&beta, &alpha, &alpha_first, &no_artist, &online] {
            library.upsert_track(info).expect("upsert track");
        }

        let local = library.list_local_tracks().expect("list local tracks");
        assert_eq!(
            titles(&local),
            ["No Artist", "Alpha", "Beta", "Zulu"],
            "only local tracks, ordered by artist/album/number/title"
        );
    }

    #[test]
    fn migrates_v1_database_to_v2_and_tracks_downloaded_origins() {
        let dir = TempDir::new();
        let db_path = dir.db_path();

        // Create a genuine schema v1 database without origin_kind / origin_ref.
        {
            let conn = Connection::open(&db_path).expect("open raw v1 db");
            conn.execute_batch(
                "CREATE TABLE tracks (
                    id             INTEGER PRIMARY KEY AUTOINCREMENT,
                    source_kind    TEXT    NOT NULL,
                    ref_value      TEXT    NOT NULL,
                    title          TEXT    NOT NULL,
                    artist         TEXT,
                    album          TEXT,
                    track_number   INTEGER,
                    duration_nanos INTEGER,
                    cover          TEXT,
                    favorite       INTEGER NOT NULL DEFAULT 0,
                    play_count     INTEGER NOT NULL DEFAULT 0,
                    last_played_at INTEGER,
                    favorited_at   INTEGER,
                    lufs           REAL,
                    peak           REAL,
                    gain_origin    TEXT    NOT NULL DEFAULT 'unknown',
                    created_at     INTEGER NOT NULL,
                    updated_at     INTEGER NOT NULL,
                    UNIQUE (source_kind, ref_value)
                );
                INSERT INTO tracks (source_kind, ref_value, title, created_at, updated_at)
                VALUES ('youtube', 'hzRltUL5M3k', 'Change', 1, 1);
                PRAGMA user_version = 1;",
            )
            .expect("seed v1 schema");
        }

        let library = Library::open(&db_path).expect("migrate v1 -> v2");
        let existing = library
            .get_track(&youtube("hzRltUL5M3k"))
            .expect("query")
            .expect("v1 row must survive migration");
        assert_eq!(existing.info.title, "Change");

        let audio_file = dir.0.join("Deftones - Change [hzRltUL5].webm");
        fs::write(&audio_file, b"audio").expect("write audio file");

        let mut local_info = track(TrackRef::Local(audio_file.clone()), "Change");
        local_info.artist = Some("Deftones".to_string());
        library
            .upsert_downloaded_track(&local_info, &youtube("hzRltUL5M3k"))
            .expect("upsert downloaded");

        assert_eq!(
            library
                .find_downloaded_path(&youtube("hzRltUL5M3k"))
                .expect("find"),
            Some(audio_file.clone())
        );
        let refs = library.downloaded_refs().expect("downloaded_refs");
        assert_eq!(refs.get(&youtube("hzRltUL5M3k")), Some(&audio_file));

        // Rescanning an untagged WebM must not clobber the clean DB title.
        let fallback = track(
            TrackRef::Local(audio_file.clone()),
            "Deftones - Change [hzRltUL5]",
        );
        library
            .record_scan(
                std::slice::from_ref(&fallback),
                &HashSet::from([fallback.track_ref.clone()]),
            )
            .expect("rescan untagged");
        let after_scan = library
            .get_track(&TrackRef::Local(audio_file.clone()))
            .expect("read")
            .expect("exists");
        assert_eq!(after_scan.info.title, "Change");
        assert_eq!(after_scan.info.artist.as_deref(), Some("Deftones"));

        // Deleting the file from disk invalidates downloaded_refs and prune clears origin.
        fs::remove_file(&audio_file).expect("delete file");
        assert_eq!(
            library
                .find_downloaded_path(&youtube("hzRltUL5M3k"))
                .expect("find after delete"),
            None
        );
        assert!(
            library
                .downloaded_refs()
                .expect("refs after delete")
                .is_empty()
        );
    }

    #[test]
    fn move_playlist_position_shifts_both_directions_and_checks_duplicates() {
        let library = Library::open_in_memory().expect("open library");
        let pid = library.create_playlist("Mix").expect("create playlist");

        let t0 = track(youtube("a0000000000"), "Zero");
        let t1 = track(youtube("b0000000000"), "One");
        let t2 = track(youtube("c0000000000"), "Two");
        let t3 = track(youtube("d0000000000"), "Three");
        for tr in [&t0, &t1, &t2, &t3] {
            library.add_track_to_playlist(pid, tr).expect("add");
        }

        assert!(
            library
                .playlist_contains_track(pid, &t1.track_ref)
                .expect("contains")
        );
        assert!(
            !library
                .playlist_contains_track(pid, &youtube("zzzzzzzzzzz"))
                .expect("missing")
        );

        assert!(
            library
                .move_playlist_position(pid, 1, 3)
                .expect("move down")
        );
        assert_eq!(
            titles(&library.list_playlist_tracks(pid).expect("list")),
            ["Zero", "Two", "Three", "One"]
        );

        assert!(library.move_playlist_position(pid, 3, 0).expect("move up"));
        assert_eq!(
            titles(&library.list_playlist_tracks(pid).expect("list")),
            ["One", "Zero", "Two", "Three"]
        );

        assert!(!library.move_playlist_position(pid, 2, 2).expect("noop"));
        assert!(!library.move_playlist_position(pid, 0, 99).expect("oob"));
    }

    #[test]
    fn lists_recently_and_most_played_and_library_artists_and_saved_album_search() {
        let library = Library::open_in_memory().expect("open library");

        let mut tr1 = track(youtube("t1000000000"), "Change");
        tr1.artist = Some("Deftones".into());
        tr1.album = Some("White Pony".into());
        tr1.cover = Some("https://img/wp".into());

        let mut tr2 = track(youtube("t2000000000"), "Digital Bath");
        tr2.artist = Some("deftones".into());
        tr2.album = Some("White Pony".into());

        let mut tr3 = track(
            TrackRef::Local(PathBuf::from("/music/a.flac")),
            "Karma Police",
        );
        tr3.artist = Some("Radiohead".into());
        tr3.album = Some("OK Computer".into());

        library.toggle_favorite(&tr1).expect("fav1");
        library.toggle_favorite(&tr2).expect("fav2");
        library.upsert_track(&tr3).expect("local3");

        let album = AlbumInfo {
            id: "ytm:MPREb_wp".into(),
            title: "White Pony".into(),
            artist: Some("Deftones".into()),
            year: Some(2000),
            cover: Some("https://img/wp".into()),
            saved: true,
        };
        library.upsert_album(&album, &[tr1.clone()]).expect("album");

        // Record plays: tr1 played twice, tr3 played once (more recently).
        library.record_play(&tr1.track_ref).expect("play 1");
        library.record_play(&tr1.track_ref).expect("play 2");
        std::thread::sleep(Duration::from_millis(2));
        library.record_play(&tr3.track_ref).expect("play 3");

        let recent = library.list_recently_played(10).expect("recent");
        assert_eq!(titles(&recent), ["Karma Police", "Change"]);

        let most = library.list_most_played(10).expect("most");
        assert_eq!(titles(&most), ["Change", "Karma Police"]);

        let found_albums = library.search_albums("pony", 10).expect("search albums");
        assert_eq!(found_albums.len(), 1);
        assert_eq!(found_albums[0].title, "White Pony");

        let artists = library.list_library_artists().expect("artists");
        assert_eq!(artists.len(), 2);
        assert_eq!(artists[0].name.to_lowercase(), "deftones");
        assert_eq!(artists[0].track_count, 2);
        assert_eq!(artists[0].album_count, 1);
        assert_eq!(artists[1].name, "Radiohead");
        assert_eq!(artists[1].track_count, 1);
        assert_eq!(artists[1].album_count, 0);

        let deftones_tracks = library
            .list_tracks_by_artist("DEFTONES")
            .expect("by artist");
        assert_eq!(deftones_tracks.len(), 2);
        let deftones_albums = library
            .list_albums_by_artist("deftones")
            .expect("albums by artist");
        assert_eq!(deftones_albums.len(), 1);
    }

    #[test]
    fn a_placeholder_title_never_replaces_a_real_one() {
        let library = Library::open_in_memory().expect("open");
        let track_ref = TrackRef::YouTube("dQw4w9WgXcQ".into());
        library
            .upsert_track(&TrackInfo::new(track_ref.clone(), "Real title"))
            .expect("upsert");
        let id = library.create_playlist("Imported").expect("create");
        library
            .add_track_to_playlist(
                id,
                &TrackInfo::new(track_ref.clone(), "YouTube dQw4w9WgXcQ"),
            )
            .expect("add");
        let stored = library.get_track(&track_ref).expect("get").expect("track");
        assert_eq!(stored.info.title, "Real title");
    }

    #[test]
    fn deleted_files_leave_the_library_until_they_come_back() {
        let dir = TempDir::new();
        let library = Library::open(&dir.db_path()).unwrap();
        let file = dir.0.join("song.flac");
        fs::write(&file, b"audio").unwrap();
        let mut song = track(TrackRef::Local(file.clone()), "Song");
        song.artist = Some("Mùm".into());
        let origin = youtube("hzRltUL5M3k");
        library.upsert_downloaded_track(&song, &origin).unwrap();
        let visible = || {
            (
                library.list_local_tracks().unwrap().len(),
                library.search_tracks("song", 10).unwrap().len(),
                library.list_library_artists().unwrap().len(),
            )
        };
        assert_eq!(visible(), (1, 1, 1));

        fs::remove_file(&file).unwrap();
        library.record_scan(&[], &HashSet::new()).unwrap();
        assert_eq!(visible(), (0, 0, 0));

        // For example, an external drive connected again.
        fs::write(&file, b"audio").unwrap();
        library.record_scan(&[song], &HashSet::new()).unwrap();
        assert_eq!(visible(), (1, 1, 1));
        assert_eq!(library.find_downloaded_path(&origin).unwrap(), Some(file));
    }

    #[test]
    fn search_leaves_out_tracks_that_were_only_seen() {
        let library = Library::open_in_memory().unwrap();
        let song = |id: &str| track(youtube(id), &format!("Song {id}"));
        let album = |id: &str, saved| AlbumInfo {
            id: id.into(),
            title: "Album".into(),
            artist: None,
            year: None,
            cover: None,
            saved,
        };
        library
            .upsert_album(&album("seen", false), &[song("seen")])
            .unwrap();
        library
            .upsert_album(&album("saved", true), &[song("saved")])
            .unwrap();
        library.toggle_favorite(&song("favorite")).unwrap();
        library.upsert_track(&song("played")).unwrap();
        library.record_play(&youtube("played")).unwrap();
        library
            .import_playlist("Mix", &[song("listed")], &HashSet::new())
            .unwrap();

        let found = library.search_tracks("song", 10).unwrap();
        let titles: Vec<&str> = found
            .iter()
            .map(|track| track.info.title.as_str())
            .collect();
        assert_eq!(
            titles,
            ["Song favorite", "Song listed", "Song played", "Song saved"]
        );
    }

    #[test]
    fn artists_match_in_any_case_also_with_accents() {
        let library = Library::open_in_memory().unwrap();
        for (id, artist) in [("a", "BJÖRK"), ("b", "Björk "), ("c", "Bjork")] {
            let mut song = track(youtube(id), id);
            song.artist = Some(artist.into());
            library.toggle_favorite(&song).unwrap();
        }
        assert_eq!(library.list_tracks_by_artist("björk").unwrap().len(), 2);
    }

    #[test]
    fn only_a_scan_or_a_play_brings_a_deleted_file_back() {
        let dir = TempDir::new();
        let library = Library::open(&dir.db_path()).unwrap();
        let file = dir.0.join("song.flac");
        fs::write(&file, b"audio").unwrap();
        let song = track(TrackRef::Local(file.clone()), "Song");
        library
            .record_scan(std::slice::from_ref(&song), &HashSet::new())
            .unwrap();
        fs::remove_file(&file).unwrap();
        library.record_scan(&[], &HashSet::new()).unwrap();
        library.toggle_favorite(&song).unwrap();
        library.toggle_favorite(&song).unwrap();
        assert!(library.list_local_tracks().unwrap().is_empty());
        library.record_play(&song.track_ref).unwrap();
        assert_eq!(library.list_local_tracks().unwrap().len(), 1);
    }

    #[test]
    fn a_scan_writes_only_what_changed() {
        let library = Library::open_in_memory().unwrap();
        let updated_at = || -> i64 {
            library
                .conn
                .query_row("SELECT updated_at FROM tracks", [], |row| row.get(0))
                .unwrap()
        };
        let mut song = track(TrackRef::Local("/music/song.flac".into()), "Song");
        song.gain = GainInfo {
            track_lufs: Some(-9.3),
            track_peak: Some(0.97),
            origin: GainOrigin::ReplayGain,
        };
        song.duration = Some(Duration::from_millis(1234));
        let scan = |song: &TrackInfo| {
            library
                .record_scan(std::slice::from_ref(song), &HashSet::new())
                .unwrap()
        };
        scan(&song);
        let first = updated_at();
        scan(&song);
        assert_eq!(updated_at(), first);
        song.album = Some("Album".into());
        scan(&song);
        assert!(updated_at() > first);
    }

    #[test]
    fn writers_wait_for_each_other() {
        let dir = TempDir::new();
        let library = Library::open(&dir.db_path()).unwrap();
        let id = library.create_playlist("Mix").unwrap();
        let songs = ["a", "b", "c"].map(|id| track(youtube(id), id));
        for song in &songs {
            library.add_track_to_playlist(id, song).unwrap();
        }
        let other = Connection::open(dir.db_path()).unwrap();
        other
            .execute_batch("BEGIN IMMEDIATE; UPDATE tracks SET missing = 0;")
            .unwrap();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            other.execute_batch("COMMIT").unwrap();
        });
        assert!(library.move_playlist_position(id, 0, 2).unwrap());
        writer.join().unwrap();
        assert_eq!(
            titles(&library.list_playlist_tracks(id).unwrap()),
            ["b", "c", "a"]
        );

        assert!(
            library
                .remove_playlist_entry(id, 0, &songs[1].track_ref)
                .unwrap()
        );
        library.restore_playlist_entry(id, 0, &songs[1]).unwrap();
        assert_eq!(
            titles(&library.list_playlist_tracks(id).unwrap()),
            ["b", "c", "a"]
        );
        library.restore_playlist_entry(id, 9, &songs[1]).unwrap();
        assert_eq!(
            titles(&library.list_playlist_tracks(id).unwrap()),
            ["b", "c", "a", "b"]
        );
    }

    #[test]
    fn migration_merges_the_spellings_of_soundcloud_addresses() {
        let dir = TempDir::new();
        let page = TrackRef::soundcloud("https://soundcloud.com/artist/track");
        let other = TrackRef::soundcloud("https://soundcloud.com/artist/other");
        {
            let library = Library::open(&dir.db_path()).unwrap();
            let old = |url: &str| track(TrackRef::SoundCloud(url.into()), "Song");
            let typed = old("http://www.soundcloud.com/artist/track/");
            library.toggle_favorite(&typed).unwrap();
            library.record_play(&typed.track_ref).unwrap();
            library
                .toggle_favorite(&old("https://m.soundcloud.com/artist/other?si=x"))
                .unwrap();
            library.upsert_track(&track(page.clone(), "Song")).unwrap();
            library.record_play(&page).unwrap();
            let id = library.create_playlist("Mix").unwrap();
            library.add_track_to_playlist(id, &typed).unwrap();
            let file = dir.0.join("song.flac");
            fs::write(&file, b"audio").unwrap();
            library
                .upsert_downloaded_track(&track(TrackRef::Local(file), "Song"), &typed.track_ref)
                .unwrap();
            library.conn.pragma_update(None, "user_version", 2).unwrap();
        }
        let library = Library::open(&dir.db_path()).unwrap();
        let merged = library.get_track(&page).unwrap().unwrap();
        assert!(merged.favorite);
        assert_eq!(merged.play_count, 2);
        assert_eq!(library.list_favorites().unwrap().len(), 2);
        assert!(library.get_track(&other).unwrap().unwrap().favorite);
        assert!(library.find_downloaded_path(&page).unwrap().is_some());
        let id = library.list_playlists().unwrap()[0].id;
        assert_eq!(
            library.list_playlist_tracks(id).unwrap()[0].info.track_ref,
            page
        );
    }
}
