//! The same searches through yt-dlp: slower, for when the direct way fails.

use std::collections::{HashMap, HashSet};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::library::AlbumInfo;
use crate::links::{self, is_youtube_id};
use crate::types::{TrackInfo, TrackRef};

use super::{AlbumWithTracks, Catalog, parse_json, strip_album_prefix};

impl Catalog {
    pub(super) fn search_ytm_songs_ytdlp(
        &self,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<TrackInfo>> {
        let url = format!(
            "https://music.youtube.com/search?q={}#songs",
            encode_query_component(query)
        );
        let end = limit.to_string();
        let json = self.ytdlp.run_json(&[
            "--flat-playlist",
            "--playlist-end",
            &end,
            "--no-warnings",
            "-J",
            &url,
        ])?;
        parse_ytm_songs_json(&json)
    }

    pub(super) fn fetch_ytm_album_ytdlp(
        &self,
        browse_id_or_url: &str,
    ) -> crate::Result<AlbumWithTracks> {
        let (browse_id, url) = normalize_album_target(browse_id_or_url);
        let json = self
            .ytdlp
            .run_json(&["--flat-playlist", "--no-warnings", "-J", &url])?;
        parse_ytm_album_json(&browse_id, &json)
    }

    /// Searches YouTube Music for full albums via `yt-dlp` and resolves up to
    /// `limit` (capped at 8) official album tracklists in parallel (max 4 workers).
    pub fn search_ytm_albums_ytdlp(
        &self,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<AlbumWithTracks>> {
        let limit = limit.clamp(1, 8);
        let url = format!(
            "https://music.youtube.com/search?q={}#albums",
            encode_query_component(query)
        );
        let end = limit.to_string();
        let json = self.ytdlp.run_json(&[
            "--flat-playlist",
            "--playlist-end",
            &end,
            "--no-warnings",
            "-J",
            &url,
        ])?;
        let ids: Vec<String> = parse_ytm_album_browse_ids(&json)?
            .into_iter()
            .take(limit)
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }

        let worker_count = ids.len().min(4);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results: Vec<std::sync::Mutex<Option<AlbumWithTracks>>> = (0..ids.len())
            .map(|_| std::sync::Mutex::new(None))
            .collect();

        thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    loop {
                        let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(id) = ids.get(idx) else {
                            break;
                        };
                        if let Ok(album) = self.fetch_ytm_album(id)
                            && let Ok(mut slot) = results[idx].lock()
                        {
                            *slot = Some(album);
                        }
                    }
                });
            }
        });

        let mut out = Vec::with_capacity(ids.len());
        for slot in results {
            if let Ok(mut guard) = slot.lock()
                && let Some(album) = guard.take()
            {
                out.push(album);
            }
        }
        Ok(out)
    }
}

/// Encodes a query parameter component using UTF-8 percent-encoding (` ` → `+`).
pub fn encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            other => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

/// Extracts unique `MPREb_...` (or browse) album IDs from a YouTube Music
/// `#albums` flat-playlist JSON response.
pub fn parse_ytm_album_browse_ids(json: &str) -> crate::Result<Vec<String>> {
    let root = parse_json(json)?;
    let Some(entries) = root.get("entries").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for entry in entries {
        let candidate = text(entry, "id").or_else(|| {
            text(entry, "url")
                .and_then(|url| url.rsplit_once("/browse/").map(|(_, id)| id.to_string()))
        });
        let Some(id) = candidate else {
            continue;
        };
        let id = id.split(['?', '#', '/']).next().unwrap_or(&id).to_string();
        if !id.is_empty() && seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Parses a `yt-dlp --flat-playlist -J` JSON response for a YouTube Music album
/// (`https://music.youtube.com/browse/MPREb_...`).
pub fn parse_ytm_album_json(browse_id: &str, json: &str) -> crate::Result<AlbumWithTracks> {
    let root = parse_json(json)?;
    if !root.is_object() {
        return Err(crate::Error::Media(
            "yt-dlp album JSON is not an object".to_string(),
        ));
    }

    let raw_title = text(&root, "title").unwrap_or_else(|| browse_id.to_string());
    let clean_title = strip_album_prefix(&raw_title);
    let album_cover = best_cover(&root);

    let entries = root
        .get("entries")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut tracks = Vec::with_capacity(entries.len());
    let mut artist_counts: HashMap<String, usize> = HashMap::new();

    for entry in entries {
        let Some(id) = youtube_id(entry) else {
            continue;
        };
        let title = text(entry, "track")
            .or_else(|| text(entry, "title"))
            .unwrap_or_else(|| format!("https://music.youtube.com/watch?v={id}"));
        let artist = entry_artist(entry);
        if let Some(name) = &artist {
            *artist_counts.entry(name.clone()).or_insert(0) += 1;
        }
        let track_number = u32::try_from(tracks.len() + 1).ok();
        let mut info = TrackInfo::new(TrackRef::YouTube(id), title);
        info.artist = artist;
        info.album = Some(clean_title.clone());
        info.track_number = track_number;
        info.duration = parse_duration(entry);
        info.cover = best_cover(entry).or_else(|| album_cover.clone());
        tracks.push(info);
    }

    let inferred_artist = entry_artist(&root).or_else(|| {
        artist_counts
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(name, _)| name)
    });

    if let Some(album_artist) = &inferred_artist {
        for track in &mut tracks {
            if track.artist.is_none() {
                track.artist = Some(album_artist.clone());
            }
        }
    }

    let year = root
        .get("release_year")
        .and_then(Value::as_u64)
        .and_then(|y| u32::try_from(y).ok());

    let canonical_id = browse_id.strip_prefix("ytm:").unwrap_or(browse_id);
    let album = AlbumInfo {
        id: format!("ytm:{canonical_id}"),
        title: clean_title,
        artist: inferred_artist,
        year,
        cover: album_cover,
        saved: false,
    };

    Ok(AlbumWithTracks { album, tracks })
}

/// Parses a `yt-dlp --flat-playlist -J` JSON response for YouTube Music
/// `#songs` search results.
pub fn parse_ytm_songs_json(json: &str) -> crate::Result<Vec<TrackInfo>> {
    let root = parse_json(json)?;
    let Some(entries) = root.get("entries").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut tracks = Vec::with_capacity(entries.len());
    for entry in entries {
        if !entry.is_object() {
            continue;
        }
        let Some(id) = youtube_id(entry) else {
            continue;
        };
        let title = text(entry, "track")
            .or_else(|| text(entry, "title"))
            .unwrap_or_else(|| format!("https://music.youtube.com/watch?v={id}"));
        let mut info = TrackInfo::new(TrackRef::YouTube(id), title);
        info.artist = entry_artist(entry);
        info.album = text(entry, "album");
        info.duration = parse_duration(entry);
        info.cover = best_cover(entry);
        tracks.push(info);
    }
    Ok(tracks)
}

pub(super) fn normalize_album_target(input: &str) -> (String, String) {
    let trimmed = input.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let id = trimmed
            .rsplit_once("/browse/")
            .map(|(_, rest)| rest.split(['?', '#', '/']).next().unwrap_or(rest))
            .or_else(|| {
                trimmed
                    .split_once("list=")
                    .map(|(_, rest)| rest.split(['&', '#']).next().unwrap_or(rest))
            })
            .unwrap_or(trimmed);
        return (id.to_string(), trimmed.to_string());
    }
    let clean = trimmed.strip_prefix("ytm:").unwrap_or(trimmed);
    let url = if clean.starts_with("OLAK5uy_") || clean.starts_with("PL") {
        format!("https://music.youtube.com/playlist?list={clean}")
    } else {
        format!("https://music.youtube.com/browse/{clean}")
    };
    (clean.to_string(), url)
}

pub(super) fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn entry_artist(value: &Value) -> Option<String> {
    if let Some(a) = text(value, "artist") {
        return Some(a);
    }
    if let Some(Value::Array(artists)) = value.get("artists") {
        for item in artists {
            let name = match item {
                Value::String(s) => Some(s.trim())
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                Value::Object(obj) => obj
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                _ => None,
            };
            if name.is_some() {
                return name;
            }
        }
    }
    text(value, "channel").or_else(|| text(value, "uploader"))
}

fn parse_duration(value: &Value) -> Option<Duration> {
    let secs = value.get("duration").and_then(Value::as_f64)?;
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(secs).ok()
}

fn best_cover(value: &Value) -> Option<String> {
    if let Some(url) = text(value, "thumbnail") {
        return Some(url);
    }
    let thumbnails = value.get("thumbnails").and_then(Value::as_array)?;
    let mut best: Option<(String, u64)> = None;
    for thumb in thumbnails {
        let Some(url) = text(thumb, "url") else {
            continue;
        };
        let w = thumb.get("width").and_then(Value::as_u64).unwrap_or(0);
        let h = thumb.get("height").and_then(Value::as_u64).unwrap_or(0);
        let area = w.saturating_mul(h);
        if best
            .as_ref()
            .is_none_or(|(_, best_area)| area >= *best_area)
        {
            best = Some((url, area));
        }
    }
    best.map(|(url, _)| url)
}

fn youtube_id(entry: &Value) -> Option<String> {
    text(entry, "id")
        .filter(|id| is_youtube_id(id))
        .or_else(|| {
            ["webpage_url", "url"]
                .iter()
                .find_map(|key| links::youtube_id(&text(entry, key)?))
        })
}
