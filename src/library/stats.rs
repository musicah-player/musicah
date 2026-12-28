//! Play counts and totals.

use std::time::Duration;

use rusqlite::{OptionalExtension, Row, params};

use crate::Result;
use crate::types::TrackRef;

use super::rows::{TRACK_COLUMNS, query_tracks, track_ref_parts};
use super::{Library, LibraryStats, LibraryTrack, now_nanos};

impl Library {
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
}
