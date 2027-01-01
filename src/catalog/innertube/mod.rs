//! YouTube Music's own search and pages, asked for directly.

mod json;
mod pages;

pub use pages::{
    parse_innertube_album_browse_json, parse_innertube_artist_discography_json,
    parse_innertube_artist_page_json, parse_innertube_artist_songs_json,
};

use std::sync::{LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use ureq::Agent;

use crate::catalog::{AlbumWithTracks, ArtistSummary, parse_json};
use crate::library::AlbumInfo;
use crate::logging;
use crate::source::http::{IDLE_CONNECTION, agent_with_timeout};
use crate::source::ytdlp::visitor;
use crate::types::TrackInfo;

use json::{LIST_ITEM, browse_id, column, cover, items_by_id, parse_album_subtitle, songs};

const SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const SONGS_PARAMS: &str = "EgWKAQIIAWoMEAMQBBAJEAoQBRAV";
/// The same, from the 21st song on: the first page has twenty.
const MORE_SONGS_PARAMS: &str = "EgWKAQIIAUgUagwQAxAEEAkQChAFEBU";
const ALBUMS_PARAMS: &str = "EgWKAQIYAWoMEAMQBBAJEAoQBRAV";
const ARTISTS_PARAMS: &str = "EgWKAQIgAWoMEAMQBBAJEAoQBRAV";
/// Answers nothing, to whoever only wants a connection.
const NOTHING_URL: &str = "https://music.youtube.com/generate_204";
const TIMEOUT: Duration = Duration::from_secs(10);

static AGENT: LazyLock<Agent> = LazyLock::new(|| agent_with_timeout(TIMEOUT));

/// Opens the two connections of [`search_popular_songs`], which then takes a
/// third less.
pub(super) fn connect() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|last| last.elapsed() < IDLE_CONNECTION) {
        return;
    }
    *last = Some(Instant::now());
    drop(last);
    // The requests that follow will tell what is wrong.
    let open = || drop(AGENT.get(NOTHING_URL).call());
    thread::scope(|scope| {
        scope.spawn(open);
        open();
    });
}

fn search(query: &str, params: &str) -> crate::Result<String> {
    let body = json!({ "query": query, "params": params });
    post(SEARCH_URL, body, "innertube search")
}

pub(super) fn browse(id: &str, params: Option<&str>) -> crate::Result<String> {
    let mut body = json!({ "browseId": id });
    if let Some(params) = params {
        body["params"] = params.into();
    }
    post(BROWSE_URL, body, "innertube browse")
}

fn post(url: &str, mut body: Value, label: &str) -> crate::Result<String> {
    body["context"] = json!({
        "client": {
            "clientName": "WEB_REMIX",
            "clientVersion": "1.20261201.01.00",
            "hl": "en",
            "gl": "US"
        }
    });
    let answer = AGENT
        .post(url)
        .header("Content-Type", "application/json")
        // Google compresses its answers, to a tenth, only for who says gzip here.
        .header("User-Agent", "Mozilla/5.0 (gzip)")
        .header("Origin", "https://music.youtube.com")
        .send(body.to_string())
        .and_then(|mut response| response.body_mut().read_to_string())
        .map_err(|err| match err {
            // So YouTube Music answers to who asked too much.
            ureq::Error::StatusCode(403) => crate::Error::limited(format!("{label}: {err}")),
            err => crate::Error::from_request(label, err),
        })?;
    visitor::remember(&answer);
    Ok(answer)
}

pub(super) fn fetch_album(id: &str) -> crate::Result<AlbumWithTracks> {
    parse_innertube_album_browse_json(id, &browse(id, None)?)
}

pub(super) fn search_songs(query: &str, limit: usize) -> crate::Result<Vec<TrackInfo>> {
    let mut tracks = parse_innertube_songs_json(&search(query, SONGS_PARAMS)?)?;
    tracks.truncate(limit);
    Ok(tracks)
}

/// Two pages of songs, asked for together.
pub(super) fn search_popular_songs(query: &str) -> crate::Result<Vec<TrackInfo>> {
    let page = |params| parse_innertube_songs_json(&search(query, params)?);
    let (first, second) = thread::scope(|scope| {
        let second = scope.spawn(|| page(MORE_SONGS_PARAMS));
        (page(SONGS_PARAMS), second.join())
    });
    let mut songs = first?;
    match second {
        Ok(Ok(more)) => songs.extend(more),
        Ok(Err(err)) => logging::warn("catalog", &format!("no second page of songs: {err}")),
        Err(_) => logging::warn("catalog", "no second page of songs"),
    }
    Ok(songs)
}

pub(super) fn search_albums(query: &str, limit: usize) -> crate::Result<Vec<AlbumInfo>> {
    let mut albums = parse_innertube_albums_json(&search(query, ALBUMS_PARAMS)?)?;
    albums.truncate(limit);
    Ok(albums)
}

pub(super) fn search_artists(query: &str, limit: usize) -> crate::Result<Vec<ArtistSummary>> {
    let mut artists = parse_innertube_artists_json(&search(query, ARTISTS_PARAMS)?)?;
    artists.truncate(limit);
    Ok(artists)
}

/// Parses the results of a search for songs.
pub fn parse_innertube_songs_json(json: &str) -> crate::Result<Vec<TrackInfo>> {
    Ok(songs(&parse_json(json)?))
}

/// Parses the results of a search for albums.
pub fn parse_innertube_albums_json(json: &str) -> crate::Result<Vec<AlbumInfo>> {
    let root = parse_json(json)?;
    let albums = items_by_id(&root, LIST_ITEM, browse_id);
    Ok(albums
        .into_iter()
        .map(|(id, item)| {
            let (artist, year) = parse_album_subtitle(&column(item, 1).unwrap_or_default());
            AlbumInfo {
                id: format!("ytm:{id}"),
                title: column(item, 0).unwrap_or_else(|| id.to_string()),
                artist,
                year,
                cover: cover(item),
                saved: false,
            }
        })
        .collect())
}

/// Parses the results of a search for artists.
pub fn parse_innertube_artists_json(json: &str) -> crate::Result<Vec<ArtistSummary>> {
    let root = parse_json(json)?;
    let artists = items_by_id(&root, LIST_ITEM, browse_id);
    Ok(artists
        .into_iter()
        .map(|(id, item)| ArtistSummary {
            id: format!("ytm:{id}"),
            name: column(item, 0).unwrap_or_else(|| id.to_string()),
            subtitle: column(item, 1).and_then(|line| artist_subtitle(&line)),
            cover: cover(item),
        })
        .collect())
}

/// "Artist • 21.4M monthly audience", without what is known already.
fn artist_subtitle(line: &str) -> Option<String> {
    let parts: Vec<&str> = line
        .split('•')
        .map(str::trim)
        .filter(|part| !part.is_empty() && !part.eq_ignore_ascii_case("Artist"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}
