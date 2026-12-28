//! Online searches, albums and artist pages.
//!
//! YouTube Music is asked directly, through the same JSON interface its web page
//! uses (InnerTube): it takes a fraction of the time of yt-dlp, which remains the
//! fallback and the only way for YouTube and SoundCloud.

mod fallback;
mod innertube;
mod ranking;

pub use ranking::{is_lossless_local, is_soundcloud_preview};

use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::config::DefaultSearchSource;
use crate::library::AlbumInfo;
use crate::logging;
use crate::source::ytdlp::YtDlp;
use crate::types::{SourceKind, TrackInfo};

use fallback::normalize_album_target;
use innertube::{
    INNERTUBE_ARTISTS_PARAMS, fetch_ytm_album_innertube, normalize_artist_id,
    parse_innertube_artist_discography_json, parse_innertube_artist_page_json,
    parse_innertube_artist_songs_json, parse_innertube_artists_json, post_innertube_browse,
    post_innertube_search, search_ytm_albums_innertube, search_ytm_songs_innertube,
};
use ranking::{combine_sources, filter_local_tracks};

/// In a search of every source, SoundCloud must not make the others wait.
const SOUNDCLOUD_MIX_TIMEOUT: Duration = Duration::from_secs(12);

/// SoundCloud Go+ preview tracks are capped at 30 seconds.
const SOUNDCLOUD_PREVIEW_MAX_SECS: u64 = 31;

/// A full album together with its ordered official tracklist.
#[derive(Clone, Debug, PartialEq)]
pub struct AlbumWithTracks {
    pub album: AlbumInfo,
    pub tracks: Vec<TrackInfo>,
}

/// Compact artist entry returned by search or library grouping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtistSummary {
    /// Stable identifier, e.g. `ytm:UC...` or `local:<name>`.
    pub id: String,
    pub name: String,
    /// Optional metadata line (e.g. `"21.4M monthly audience"` or `"3 albums · 18 tracks"`).
    pub subtitle: Option<String>,
    pub cover: Option<String>,
}

/// Lazy "show all" browse endpoint for a truncated artist shelf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtistMoreRef {
    pub browse_id: String,
    pub params: Option<String>,
}

/// Full artist page with top songs, albums, singles/EPs, and lazy expansion links.
#[derive(Clone, Debug, PartialEq)]
pub struct ArtistPage {
    pub artist: ArtistSummary,
    pub top_songs: Vec<TrackInfo>,
    pub albums: Vec<AlbumInfo>,
    pub singles: Vec<AlbumInfo>,
    pub more_songs: Option<ArtistMoreRef>,
    pub more_albums: Option<ArtistMoreRef>,
    pub more_singles: Option<ArtistMoreRef>,
}

/// Online catalog client backed by YouTube Music InnerTube and `yt-dlp`.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    ytdlp: YtDlp,
}

impl Catalog {
    pub fn new(ytdlp: YtDlp) -> Self {
        Self { ytdlp }
    }

    /// Searches for individual songs on YouTube Music, YouTube, or SoundCloud.
    pub fn search_songs(
        &self,
        source: DefaultSearchSource,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<TrackInfo>> {
        let limit = limit.clamp(1, 50);
        match source {
            DefaultSearchSource::YouTubeMusic => {
                let tracks = found_or_logged(search_ytm_songs_innertube(query, limit));
                if !tracks.is_empty() {
                    return Ok(tracks);
                }
                self.search_ytm_songs_ytdlp(query, limit)
            }
            DefaultSearchSource::YouTube => self.ytdlp.search(SourceKind::YouTube, query, limit),
            DefaultSearchSource::SoundCloud => {
                self.ytdlp.search(SourceKind::SoundCloud, query, limit)
            }
        }
    }

    /// Unified multi-source search combining local tracks, YouTube Music, and
    /// SoundCloud in parallel, deduplicated and ranked by relevance + audio
    /// quality (Local lossless > Local lossy > YouTube Music Opus > SoundCloud).
    pub fn search_best(
        &self,
        query: &str,
        local_tracks: &[TrackInfo],
        limit: usize,
    ) -> crate::Result<Vec<TrackInfo>> {
        let limit = limit.clamp(1, 50);
        let local_matches = filter_local_tracks(query, local_tracks);

        let (ytm_res, sc_res) = thread::scope(|scope| {
            let ytm_handle =
                scope.spawn(|| self.search_songs(DefaultSearchSource::YouTubeMusic, query, 15));
            let sc_handle = scope.spawn(|| {
                YtDlp {
                    timeout: SOUNDCLOUD_MIX_TIMEOUT,
                    ..self.ytdlp.clone()
                }
                .search(SourceKind::SoundCloud, query, 6)
            });
            let crashed = |_| Err(crate::Error::Media("the search crashed".into()));
            (
                ytm_handle.join().unwrap_or_else(crashed),
                sc_handle.join().unwrap_or_else(crashed),
            )
        });
        combine_sources(query, local_matches, ytm_res, sc_res, limit)
    }

    /// Searches for albums, without their tracks: see [`Self::fetch_ytm_album`].
    pub fn search_ytm_albums_fast(
        &self,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<AlbumInfo>> {
        let limit = limit.clamp(1, 20);
        let albums = found_or_logged(search_ytm_albums_innertube(query, limit));
        if !albums.is_empty() {
            return Ok(albums);
        }
        let full = self.search_ytm_albums(query, limit.min(6))?;
        Ok(full.into_iter().map(|a| a.album).collect())
    }

    /// Searches for artists on YouTube Music.
    pub fn search_ytm_artists(
        &self,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<ArtistSummary>> {
        let limit = limit.clamp(1, 30);
        let body = post_innertube_search(query, INNERTUBE_ARTISTS_PARAMS)?;
        let mut artists = parse_innertube_artists_json(&body)?;
        artists.truncate(limit);
        Ok(artists)
    }

    /// Fetches a complete artist page (top songs, albums, singles/EPs, and lazy
    /// "show all" endpoints) from YouTube Music InnerTube by channel ID
    /// (`UC...`, `ytm:UC...`) or URL.
    pub fn fetch_ytm_artist(&self, browse_id_or_url: &str) -> crate::Result<ArtistPage> {
        let browse_id = normalize_artist_id(browse_id_or_url);
        let body = post_innertube_browse(&browse_id, None)?;
        parse_innertube_artist_page_json(&browse_id, &body)
    }

    /// Expands an artist's "Top songs" shelf via its [`ArtistMoreRef`] (`VL...`).
    pub fn fetch_ytm_artist_more_songs(
        &self,
        more: &ArtistMoreRef,
        fallback_artist: Option<&str>,
    ) -> crate::Result<Vec<TrackInfo>> {
        let body = post_innertube_browse(&more.browse_id, more.params.as_deref())?;
        parse_innertube_artist_songs_json(&body, fallback_artist)
    }

    /// Expands an artist's Albums or Singles & EPs shelf via its [`ArtistMoreRef`] (`MPAD...`).
    pub fn fetch_ytm_artist_more_albums(
        &self,
        more: &ArtistMoreRef,
        fallback_artist: Option<&str>,
    ) -> crate::Result<Vec<AlbumInfo>> {
        let body = post_innertube_browse(&more.browse_id, more.params.as_deref())?;
        parse_innertube_artist_discography_json(&body, fallback_artist)
    }

    /// Fetches the whole tracklist of an album from YouTube Music by browse
    /// ID (`MPREb_...`), playlist ID (`OLAK5uy_...`), or full URL.
    ///
    /// Only `MPREb_...` IDs can be asked to InnerTube; the others need yt-dlp.
    pub fn fetch_ytm_album(&self, browse_id_or_url: &str) -> crate::Result<AlbumWithTracks> {
        let (browse_id, _) = normalize_album_target(browse_id_or_url);
        if browse_id.starts_with("MPREb_") {
            match fetch_ytm_album_innertube(&browse_id) {
                Ok(album) if !album.tracks.is_empty() => return Ok(album),
                Ok(_) => {}
                Err(err) => log_fallback(&err),
            }
        }
        self.fetch_ytm_album_ytdlp(browse_id_or_url)
    }
}

/// Results of a direct search, or nothing: yt-dlp is asked next.
fn found_or_logged<T>(result: crate::Result<Vec<T>>) -> Vec<T> {
    result.unwrap_or_else(|err| {
        log_fallback(&err);
        Vec::new()
    })
}

fn log_fallback(err: &crate::Error) {
    logging::warn(
        "catalog",
        &format!("YouTube Music failed, trying yt-dlp: {err}"),
    );
}

fn strip_album_prefix(title: &str) -> String {
    for prefix in ["Album - ", "Single - ", "EP - "] {
        if let Some(rest) = title.strip_prefix(prefix) {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    title.trim().to_string()
}

fn parse_json(json: &str) -> crate::Result<Value> {
    serde_json::from_str(json)
        .map_err(|err| crate::Error::Media(format!("invalid yt-dlp catalog JSON: {err}")))
}

#[cfg(test)]
mod tests;
