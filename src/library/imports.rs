//! Playlists of other services whose songs are still being looked for. They are
//! here so that a song is added and crossed off at the same time, whatever
//! happens in between.

use std::collections::VecDeque;

use rusqlite::params;

use crate::Result;
use crate::catalog::{FoundSong, SharedSong};
use crate::logging;

use super::playlists::{append_entry, insert_playlist};
use super::{Library, begin_write};

/// A playlist that is here, and the songs it still lacks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Import {
    pub playlist_id: i64,
    /// Songs to import, also those already looked for.
    pub total: usize,
    /// Still to be looked for, with their place in the original.
    pub songs: VecDeque<(i64, SharedSong)>,
    pub report: ImportReport,
}

/// What did not go as it should.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub missing: Vec<String>,
    /// The song asked for, and the track that took its place.
    pub doubtful: Vec<(String, String)>,
}

impl ImportReport {
    pub fn len(&self) -> usize {
        self.missing.len() + self.doubtful.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Library {
    /// Creates an empty playlist, with the songs to look for.
    pub fn start_import(&self, name: &str, songs: &[SharedSong]) -> Result<i64> {
        let tx = begin_write(&self.conn)?;
        let id = insert_playlist(&tx, name)?;
        for (position, song) in (0i64..).zip(songs) {
            let song = serde_json::to_string(song).map_err(std::io::Error::from)?;
            tx.execute(
                "INSERT INTO import_songs (playlist_id, position, song) VALUES (?1, ?2, ?3)",
                params![id, position, song],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// The imports going on, and those whose report nobody has read yet.
    pub fn imports(&self) -> Result<Vec<Import>> {
        let mut stmt = self.conn.prepare(
            "SELECT playlist_id, position, song, outcome, track FROM import_songs \
             ORDER BY playlist_id, position",
        )?;
        let mut rows = stmt.query([])?;
        let mut imports: Vec<Import> = Vec::new();
        while let Some(row) = rows.next()? {
            let playlist_id = row.get(0)?;
            if imports.last().is_none_or(|i| i.playlist_id != playlist_id) {
                imports.push(Import {
                    playlist_id,
                    ..Import::default()
                });
            }
            let Some(import) = imports.last_mut() else {
                continue;
            };
            let song: SharedSong = match serde_json::from_str(&row.get::<_, String>(2)?) {
                Ok(song) => song,
                Err(err) => {
                    logging::warn("import", &format!("a song cannot be read: {err}"));
                    continue;
                }
            };
            import.total += 1;
            match row.get::<_, Option<String>>(3)?.as_deref() {
                None => import.songs.push_back((row.get(1)?, song)),
                Some("missing") => import.report.missing.push(song.to_string()),
                Some("doubtful") => {
                    let track: Option<String> = row.get(4)?;
                    let doubtful = (song.to_string(), track.unwrap_or_default());
                    import.report.doubtful.push(doubtful);
                }
                Some(_) => {}
            }
        }
        Ok(imports)
    }

    /// Adds the track found for a song, if any, and crosses the song off.
    /// Returns `false`, changing nothing, if it was not expected any more: the
    /// playlist is gone, or another window of musicah found it first.
    pub fn finish_import_song(
        &self,
        playlist_id: i64,
        position: i64,
        found: Option<&FoundSong>,
    ) -> Result<bool> {
        let (outcome, track) = match found {
            None => ("missing", None),
            Some(found) if !found.doubtful => ("found", None),
            Some(FoundSong { track, .. }) => {
                let artist = track.artist.iter().map(|artist| format!(" · {artist}"));
                let name = track.title.clone() + &artist.collect::<String>();
                ("doubtful", Some(name))
            }
        };
        let tx = begin_write(&self.conn)?;
        let expected = tx.execute(
            "UPDATE import_songs SET outcome = ?3, track = ?4 \
             WHERE playlist_id = ?1 AND position = ?2 AND outcome IS NULL",
            params![playlist_id, position, outcome, track],
        )?;
        if expected == 0 {
            return Ok(false);
        }
        if let Some(found) = found {
            append_entry(&tx, playlist_id, &found.track)?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Nothing more to tell about the import of this playlist, which stays.
    pub fn forget_import(&self, playlist_id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM import_songs WHERE playlist_id = ?1",
            params![playlist_id],
        )?;
        Ok(())
    }
}
