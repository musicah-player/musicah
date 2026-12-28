//! Forgetting what was only looked at.

use std::time::Duration;

use rusqlite::params;

use crate::Result;

use super::{Library, begin_write, now_nanos};

impl Library {
    /// Deletes the online tracks and albums that were only browsed, and not in
    /// the last `keep` of time. Favorites, playlists, saved albums, downloads,
    /// played tracks and local files always stay. Returns how many tracks went.
    pub fn forget_browsed(&self, keep: Duration) -> Result<usize> {
        let keep = i64::try_from(keep.as_nanos()).unwrap_or(i64::MAX);
        let before = now_nanos().saturating_sub(keep);
        let tx = begin_write(&self.conn)?;
        tx.execute(
            "DELETE FROM albums WHERE saved = 0 AND updated_at < ?1",
            params![before],
        )?;
        let tracks = tx.execute(
            "DELETE FROM tracks AS t \
             WHERE t.source_kind <> 'local' AND t.updated_at < ?1 \
               AND t.favorite = 0 AND t.play_count = 0 AND t.last_played_at IS NULL \
               AND NOT EXISTS (SELECT 1 FROM playlist_tracks p WHERE p.track_id = t.id) \
               AND NOT EXISTS (SELECT 1 FROM album_tracks a WHERE a.track_id = t.id) \
               AND NOT EXISTS (SELECT 1 FROM tracks copy \
                               WHERE copy.origin_kind = t.source_kind \
                                 AND copy.origin_ref = t.ref_value)",
            params![before],
        )?;
        tx.commit()?;
        Ok(tracks)
    }
}
