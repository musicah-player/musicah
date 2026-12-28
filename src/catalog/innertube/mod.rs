//! YouTube Music's own search and pages, asked for directly.

mod json;
mod pages;

pub(super) use json::normalize_artist_id;
pub use pages::{
    parse_innertube_album_browse_json, parse_innertube_artist_discography_json,
    parse_innertube_artist_page_json, parse_innertube_artist_songs_json,
};

use std::collections::HashSet;
use std::io;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};

use crate::catalog::{AlbumWithTracks, ArtistSummary, parse_json};
use crate::library::AlbumInfo;
use crate::types::{TrackInfo, TrackRef};

use json::{
    collect_responsive_items, flex_column_text, innertube_cover, innertube_video_id,
    parse_album_subtitle_column, parse_song_subtitle_column,
};
use pages::clean_artist_subtitle;

const INNERTUBE_SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const INNERTUBE_BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const INNERTUBE_SONGS_PARAMS: &str = "EgWKAQIIAWoMEAMQBBAJEAoQBRAV";
const INNERTUBE_ALBUMS_PARAMS: &str = "EgWKAQIYAWoMEAMQBBAJEAoQBRAV";
pub(super) const INNERTUBE_ARTISTS_PARAMS: &str = "EgWKAQIgAWoMEAMQBBAJEAoQBRAV";
const INNERTUBE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn innertube_agent_config() -> ureq::config::Config {
    ureq::Agent::config_builder()
        .tls_config(crate::source::http::tls_config())
        .timeout_global(Some(INNERTUBE_TIMEOUT))
        .build()
}

pub(super) fn post_innertube_search(query: &str, params: &str) -> crate::Result<String> {
    let body = json!({
        "context": {
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": "1.20261201.01.00",
                "hl": "en",
                "gl": "US"
            }
        },
        "query": query,
        "params": params
    })
    .to_string();

    post_innertube_json(INNERTUBE_SEARCH_URL, body, "innertube search")
}

pub(super) fn post_innertube_browse(
    browse_id: &str,
    params: Option<&str>,
) -> crate::Result<String> {
    let mut payload = json!({
        "context": {
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": "1.20261201.01.00",
                "hl": "en",
                "gl": "US"
            }
        },
        "browseId": browse_id
    });
    if let Some(p) = params
        && !p.is_empty()
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("params".to_string(), Value::String(p.to_string()));
    }

    post_innertube_json(
        INNERTUBE_BROWSE_URL,
        payload.to_string(),
        "innertube browse",
    )
}

fn innertube_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| innertube_agent_config().new_agent())
}

fn post_innertube_json(url: &str, body: String, label: &str) -> crate::Result<String> {
    let response = innertube_agent()
        .post(url)
        .header("Content-Type", "application/json")
        .header("User-Agent", "Mozilla/5.0")
        .header("Origin", "https://music.youtube.com")
        .send(body)
        .map_err(|err| crate::Error::Io(io::Error::other(format!("{label}: {err}"))))?;

    response
        .into_body()
        .read_to_string()
        .map_err(|err| crate::Error::Io(io::Error::other(format!("{label} read: {err}"))))
}

pub(super) fn fetch_ytm_album_innertube(browse_id: &str) -> crate::Result<AlbumWithTracks> {
    let body = post_innertube_browse(browse_id, None)?;
    parse_innertube_album_browse_json(browse_id, &body)
}

pub(super) fn search_ytm_songs_innertube(
    query: &str,
    limit: usize,
) -> crate::Result<Vec<TrackInfo>> {
    let body = post_innertube_search(query, INNERTUBE_SONGS_PARAMS)?;
    let mut tracks = parse_innertube_songs_json(&body)?;
    tracks.truncate(limit);
    Ok(tracks)
}

pub(super) fn search_ytm_albums_innertube(
    query: &str,
    limit: usize,
) -> crate::Result<Vec<AlbumInfo>> {
    let body = post_innertube_search(query, INNERTUBE_ALBUMS_PARAMS)?;
    let mut albums = parse_innertube_albums_json(&body)?;
    albums.truncate(limit);
    Ok(albums)
}

/// Parses a YouTube Music InnerTube `search` response filtered to Songs,
/// extracting title, artist(s), album, duration, cover thumbnail, and video ID.
pub fn parse_innertube_songs_json(json: &str) -> crate::Result<Vec<TrackInfo>> {
    let root = parse_json(json)?;
    let mut items = Vec::new();
    collect_responsive_items(&root, &mut items);

    let mut seen = HashSet::new();
    let mut tracks = Vec::with_capacity(items.len());

    for item in items {
        let Some(video_id) = innertube_video_id(item) else {
            continue;
        };
        if !seen.insert(video_id.clone()) {
            continue;
        }

        let flex = item
            .get("flexColumns")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let title = flex
            .first()
            .map(flex_column_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("https://music.youtube.com/watch?v={video_id}"));

        let (artist, album, duration) = flex
            .get(1)
            .map(parse_song_subtitle_column)
            .unwrap_or((None, None, None));

        let mut info = TrackInfo::new(TrackRef::YouTube(video_id), title);
        info.artist = artist;
        info.album = album;
        info.duration = duration;
        info.cover = innertube_cover(item);
        tracks.push(info);
    }

    Ok(tracks)
}

/// Parses a YouTube Music InnerTube `search` response filtered to Albums,
/// extracting `MPREb_...` browse IDs, title, artist, year, and cover thumbnail.
pub fn parse_innertube_albums_json(json: &str) -> crate::Result<Vec<AlbumInfo>> {
    let root = parse_json(json)?;
    let mut items = Vec::new();
    collect_responsive_items(&root, &mut items);

    let mut seen = HashSet::new();
    let mut albums = Vec::with_capacity(items.len());

    for item in items {
        let Some(browse_id) = item
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !seen.insert(browse_id.to_string()) {
            continue;
        }

        let flex = item
            .get("flexColumns")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let title = flex
            .first()
            .map(flex_column_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| browse_id.to_string());

        let (artist, year) = flex
            .get(1)
            .map(parse_album_subtitle_column)
            .unwrap_or((None, None));

        albums.push(AlbumInfo {
            id: format!("ytm:{browse_id}"),
            title,
            artist,
            year,
            cover: innertube_cover(item),
            saved: false,
        });
    }

    Ok(albums)
}

/// Parses a YouTube Music InnerTube `search` response filtered to Artists,
/// extracting `UC...` channel browse IDs, display name, audience/subscribers
/// subtitle, and avatar thumbnail.
pub fn parse_innertube_artists_json(json: &str) -> crate::Result<Vec<ArtistSummary>> {
    let root = parse_json(json)?;
    let mut items = Vec::new();
    collect_responsive_items(&root, &mut items);

    let mut seen = HashSet::new();
    let mut artists = Vec::with_capacity(items.len());

    for item in items {
        let Some(browse_id) = item
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !seen.insert(browse_id.to_string()) {
            continue;
        }

        let flex = item
            .get("flexColumns")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let name = flex
            .first()
            .map(flex_column_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| browse_id.to_string());
        let subtitle = flex
            .get(1)
            .map(flex_column_text)
            .and_then(|raw| clean_artist_subtitle(&raw));

        artists.push(ArtistSummary {
            id: format!("ytm:{browse_id}"),
            name,
            subtitle,
            cover: innertube_cover(item),
        });
    }

    Ok(artists)
}
