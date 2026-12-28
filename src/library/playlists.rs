//! Custom playlists and the order of their entries.

use std::collections::HashSet;
use std::io;

use rusqlite::{Connection, OptionalExtension, params};

use crate::types::{TrackInfo, TrackRef};
use crate::{Error, Result};

use super::rows::{TRACK_COLUMNS, query_tracks, row_to_track, track_ref_parts};
use super::tracks::upsert_track_conn;
use super::{Library, LibraryTrack, PlaylistSummary, begin_write, now_nanos};

impl Library {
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
