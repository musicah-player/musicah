//! Reading tracks and albums from database rows.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use rusqlite::{Connection, Row};

use crate::Result;
use crate::types::{GainInfo, GainOrigin, SourceKind, TrackInfo, TrackRef};

use super::{AlbumInfo, LibraryTrack};

/// Columns selected by every track query (the table is always aliased as `t`).
pub(super) const TRACK_COLUMNS: &str = "t.id, t.source_kind, t.ref_value, t.title, t.artist, \
     t.album, t.track_number, t.duration_nanos, t.cover, t.lufs, t.peak, \
     t.gain_origin, t.favorite, t.play_count, t.favorited_at, t.last_played_at";

/// What belongs to the library of the user, unlike tracks seen while browsing.
pub(super) const IN_LIBRARY: &str = "(t.favorite <> 0 \
     OR (t.source_kind = 'local' AND t.missing = 0) \
     OR EXISTS (SELECT 1 FROM playlist_tracks pt WHERE pt.track_id = t.id))";

pub(super) fn query_tracks<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<LibraryTrack>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params, row_to_track)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(super) fn row_to_track(row: &Row<'_>) -> rusqlite::Result<LibraryTrack> {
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

pub(super) fn row_to_album(row: &Row<'_>) -> rusqlite::Result<AlbumInfo> {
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

fn conversion_error(index: usize, message: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(io::Error::new(io::ErrorKind::InvalidData, message)),
    )
}

pub(super) fn track_ref_parts(track_ref: &TrackRef) -> (&'static str, String) {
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

pub(super) fn build_online_ref(kind: &str, ref_value: String) -> Option<TrackRef> {
    match kind {
        "youtube" => Some(TrackRef::YouTube(ref_value)),
        "soundcloud" => Some(TrackRef::SoundCloud(ref_value)),
        "http" => Some(TrackRef::Http(ref_value)),
        _ => None,
    }
}

pub(super) fn gain_origin_key(origin: GainOrigin) -> &'static str {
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
