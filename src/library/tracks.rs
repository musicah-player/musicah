//! Tracks, favorites, downloads and gain values.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::types::{GainInfo, GainOrigin, TrackInfo, TrackRef};
use crate::{Error, Result};

use super::artists::is_artist;
use super::rows::{
    IN_LIBRARY, TRACK_COLUMNS, gain_origin_key, query_tracks, row_to_track, track_ref_from_parts,
    track_ref_parts,
};
use super::{Library, LibraryTrack, begin_write, now_nanos};

impl Library {
    /// Insert a track or update its metadata, keyed by `(source_kind, ref)`.
    ///
    /// Personal state (`favorite`, `play_count`, `last_played_at`) is always
    /// preserved. Cached loudness is preserved when the incoming gain has
    /// [`GainOrigin::Unknown`], so re-fetching search metadata never wipes a
    /// measured EBU R128 value.
    pub fn upsert_track(&self, info: &TrackInfo) -> Result<i64> {
        upsert_track_conn(&self.conn, info, true)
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
            if let Some(origin) = track_ref_from_parts(&kind_str, ref_val) {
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

    /// The files of the same album as a local track, in album order. A folder
    /// can hold several artists, and an album several folders.
    pub fn list_local_album(&self, track: &TrackInfo) -> Result<Vec<LibraryTrack>> {
        let folder = |info: &TrackInfo| match &info.track_ref {
            TrackRef::Local(path) => path.parent().map(Path::to_path_buf),
            _ => None,
        };
        let (Some(home), Some(title)) = (folder(track), track.album.as_deref()) else {
            return Ok(Vec::new());
        };
        let mut tracks = self.list_local_tracks()?;
        tracks.retain(|LibraryTrack { info, .. }| {
            let same_artist = (track.artist.as_deref())
                .is_some_and(|name| is_artist(info.artist.as_deref(), name));
            is_artist(info.album.as_deref(), title)
                && (same_artist || folder(info).as_ref() == Some(&home))
        });
        tracks.sort_by_cached_key(|track| (folder(&track.info), track.info.track_number));
        Ok(tracks)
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
            .filter(|track| track.info.matches(&needle))
            .take(limit)
            .collect())
    }
}

pub(super) fn upsert_track_conn(
    conn: &Connection,
    info: &TrackInfo,
    overwrite_title: bool,
) -> Result<i64> {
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
