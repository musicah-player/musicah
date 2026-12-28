//! The same searches through yt-dlp: slower, for when the direct way fails.

use std::collections::HashSet;
use std::thread;

use serde_json::Value;

use crate::json::text;
use crate::library::AlbumInfo;
use crate::source::ytdlp::{artist, cover, parse_search_json, youtube_entry};
use crate::types::{SourceKind, TrackInfo};

use super::{AlbumWithTracks, Catalog, complete_album, parse_json, strip_album_prefix};

impl Catalog {
    pub(super) fn search_songs_ytdlp(
        &self,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<TrackInfo>> {
        let json = self.search_ytdlp(query, "songs", limit)?;
        parse_search_json(&json, SourceKind::YouTube)
    }

    /// Searches for albums. yt-dlp only finds their ids: each page has to be
    /// opened to know the rest.
    pub(super) fn search_albums_ytdlp(
        &self,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<AlbumInfo>> {
        let ids = parse_album_ids(&self.search_ytdlp(query, "albums", limit)?)?;
        let albums = thread::scope(|scope| {
            let pages: Vec<_> = ids
                .iter()
                .take(limit)
                .map(|id| scope.spawn(|| self.fetch_ytm_album(id)))
                .collect();
            pages
                .into_iter()
                .filter_map(|page| Some(page.join().ok()?.ok()?.album))
                .collect()
        });
        Ok(albums)
    }

    fn search_ytdlp(&self, query: &str, section: &str, limit: usize) -> crate::Result<String> {
        self.ytdlp.run_json(&[
            "--flat-playlist",
            "--playlist-end",
            &limit.to_string(),
            "--no-warnings",
            "-J",
            &format!(
                "https://music.youtube.com/search?q={}#{section}",
                encode_query_component(query)
            ),
        ])
    }

    pub(super) fn fetch_album_ytdlp(&self, id: &str) -> crate::Result<AlbumWithTracks> {
        let url = if id.starts_with("OLAK5uy_") || id.starts_with("PL") {
            format!("https://music.youtube.com/playlist?list={id}")
        } else {
            format!("https://music.youtube.com/browse/{id}")
        };
        let json = self
            .ytdlp
            .run_json(&["--flat-playlist", "--no-warnings", "-J", &url])?;
        parse_album_json(id, &json)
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
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// The ids in the results of a search for albums, each once.
pub fn parse_album_ids(json: &str) -> crate::Result<Vec<String>> {
    let root = parse_json(json)?;
    let mut seen = HashSet::new();
    Ok(entries(&root)
        .iter()
        .filter_map(|entry| text(entry, "id"))
        .filter(|id| seen.insert(id.clone()))
        .collect())
}

/// Parses the page of an album.
pub fn parse_album_json(id: &str, json: &str) -> crate::Result<AlbumWithTracks> {
    let root = parse_json(json)?;
    let title = text(&root, "title").unwrap_or_else(|| id.to_string());
    let album = AlbumInfo {
        id: format!("ytm:{id}"),
        title: strip_album_prefix(&title),
        artist: artist(&root),
        year: root
            .get("release_year")
            .and_then(Value::as_u64)
            .and_then(|year| u32::try_from(year).ok()),
        cover: cover(&root),
        saved: false,
    };
    let tracks = entries(&root).iter().filter_map(youtube_entry).collect();
    Ok(complete_album(album, tracks))
}

fn entries(root: &Value) -> &[Value] {
    root.get("entries")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}
