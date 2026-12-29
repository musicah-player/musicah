//! Artists of the library, gathered from tracks and albums.

use std::collections::HashMap;

use crate::Result;

use super::rows::{IN_LIBRARY, TRACK_COLUMNS, query_tracks, row_to_album};
use super::{AlbumInfo, Library, LibraryArtistSummary, LibraryTrack};

impl Library {
    /// Group library artists (from favorites, local files, playlists, and saved
    /// albums) case-insensitively, returning track and saved-album counts.
    pub fn list_library_artists(&self) -> Result<Vec<LibraryArtistSummary>> {
        let mut by_key: HashMap<String, LibraryArtistSummary> = HashMap::new();

        let mut gather =
            |sql: &str, count: fn(&mut LibraryArtistSummary) -> &mut usize| -> Result<()> {
                let mut stmt = self.conn.prepare(sql)?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let artist: String = row.get(0)?;
                    let cover: Option<String> = row.get(1)?;
                    let name = artist.trim();
                    let entry =
                        by_key
                            .entry(name.to_lowercase())
                            .or_insert_with(|| LibraryArtistSummary {
                                name: name.to_string(),
                                track_count: 0,
                                album_count: 0,
                                cover: None,
                            });
                    *count(entry) += 1;
                    if entry.cover.is_none() {
                        entry.cover = cover.filter(|cover| !cover.trim().is_empty());
                    }
                }
                Ok(())
            };
        gather(
            &format!(
                "SELECT t.artist, t.cover FROM tracks t \
                 WHERE TRIM(COALESCE(t.artist, '')) <> '' AND {IN_LIBRARY} \
                 ORDER BY t.updated_at DESC, t.id ASC"
            ),
            |artist| &mut artist.track_count,
        )?;
        gather(
            "SELECT artist, cover FROM albums \
             WHERE saved <> 0 AND TRIM(COALESCE(artist, '')) <> '' \
             ORDER BY updated_at DESC, id ASC",
            |artist| &mut artist.album_count,
        )?;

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
}

/// SQLite only ignores the case of ASCII letters.
pub(super) fn is_artist(credit: Option<&str>, artist: &str) -> bool {
    credit.is_some_and(|credit| credit.trim().to_lowercase() == artist.trim().to_lowercase())
}
