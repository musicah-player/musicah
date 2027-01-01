//! The database schema and its migrations.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::types::TrackRef;

use super::begin_write;
use super::rows::track_ref_parts;

const SCHEMA_VERSION: i64 = 4;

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

/// `outcome` is empty for the songs still to be looked for.
const IMPORTS: &str = "
CREATE TABLE IF NOT EXISTS import_songs (
    playlist_id INTEGER NOT NULL REFERENCES playlists (id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    song        TEXT    NOT NULL,
    outcome     TEXT,
    track       TEXT,
    PRIMARY KEY (playlist_id, position)
);
";

pub(super) fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 1 {
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(IMPORTS)?;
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
        tx.execute_batch(IMPORTS)?;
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
