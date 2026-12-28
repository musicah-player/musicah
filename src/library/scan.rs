//! Recording the results of a folder scan.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use rusqlite::params;

use crate::Result;
use crate::types::{GainOrigin, TrackInfo, TrackRef};

use super::rows::{TRACK_COLUMNS, row_to_track};
use super::tracks::upsert_track_conn;
use super::{Library, LibraryTrack, begin_write};

/// Tracks written together by a scan, and the pause that lets others write.
const SCAN_BATCH: usize = 200;
const SCAN_BATCH_PAUSE: Duration = Duration::from_millis(20);

impl Library {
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
