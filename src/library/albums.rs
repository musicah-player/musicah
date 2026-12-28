//! Saved and cached albums.

use rusqlite::{OptionalExtension, params};

use crate::Result;
use crate::types::TrackInfo;

use super::rows::{TRACK_COLUMNS, query_tracks, row_to_album};
use super::tracks::upsert_track_conn;
use super::{AlbumInfo, Library, LibraryTrack, begin_write, now_nanos};

impl Library {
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
}
