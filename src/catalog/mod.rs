//! Online searches, albums and artist pages.
//!
//! YouTube Music is asked directly, through the same JSON interface its web page
//! uses (InnerTube): it takes a fraction of the time of yt-dlp, which remains the
//! fallback and the only way for YouTube and SoundCloud.

mod fallback;
mod innertube;
mod matching;
mod ranking;
mod spotify;

pub use matching::FoundSong;
pub use ranking::is_soundcloud_preview;
pub use spotify::{MAX_SONGS, SharedPlaylist, SharedSong, fetch_playlist, read_playlist};

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use crate::config::SearchSource;
use crate::library::AlbumInfo;
use crate::logging;
use crate::source::ytdlp::YtDlp;
use crate::types::{SourceKind, TrackInfo};

use innertube::{
    parse_innertube_artist_discography_json, parse_innertube_artist_page_json,
    parse_innertube_artist_songs_json,
};
use ranking::{
    combine_sources, filter_local_tracks, merge_and_rank_best, new_tracks, rank_by_plays,
};

/// How long SoundCloud may take in a search of every source.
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
        source: SearchSource,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<TrackInfo>> {
        let limit = limit.clamp(1, 50);
        match source {
            SearchSource::YouTubeMusic => {
                let tracks = found_or_logged(innertube::search_songs(query, limit));
                if !tracks.is_empty() {
                    return Ok(tracks);
                }
                self.search_songs_ytdlp(query, limit)
            }
            SearchSource::YouTube => self.ytdlp.search(SourceKind::YouTube, query, limit),
            SearchSource::SoundCloud => self.ytdlp.search(SourceKind::SoundCloud, query, limit),
        }
    }

    /// Searches YouTube Music for a list to choose from: more songs than
    /// [`Self::search_songs`], the most played first among those that match the
    /// query equally well.
    pub fn search_popular_songs(&self, query: &str) -> crate::Result<Vec<TrackInfo>> {
        let songs = found_or_logged(innertube::search_popular_songs(query));
        if songs.is_empty() {
            return self.search_songs_ytdlp(query, 20);
        }
        let songs = rank_by_plays(query, songs);
        let limit = songs.len();
        Ok(merge_and_rank_best(
            query,
            Vec::new(),
            songs,
            Vec::new(),
            limit,
        ))
    }

    /// Looks on YouTube Music for a song of another service.
    pub fn find_song(&self, song: &SharedSong) -> crate::Result<Option<FoundSong>> {
        let mut results = Vec::new();
        for query in matching::queries(song) {
            let songs = match innertube::search_songs(&query, 20) {
                Err(err) if !err.is_worth_waiting() => {
                    log_fallback(&err);
                    self.search_songs_ytdlp(&query, 5)
                }
                songs => songs,
            };
            match songs {
                Ok(songs) => results.extend(songs),
                // What is here already is better than nothing.
                Err(err) if !err.is_worth_waiting() && !results.is_empty() => log_fallback(&err),
                Err(err) => return Err(err),
            }
            let found = matching::pick(song, &results);
            if found.as_ref().is_some_and(|found| !found.doubtful) {
                return Ok(found);
            }
        }
        Ok(matching::pick(song, &results))
    }

    /// Gets ready for a search that is being typed.
    pub fn connect(&self) {
        innertube::connect();
    }

    /// Searches the local tracks and YouTube Music, the best results first.
    /// SoundCloud, which takes several times longer, is waited for only when
    /// they find nothing: otherwise see [`Self::search_soundcloud_beyond`].
    pub fn search_best(
        &self,
        query: &str,
        local_tracks: &[TrackInfo],
        limit: usize,
    ) -> crate::Result<Vec<TrackInfo>> {
        let limit = limit.clamp(1, 50);
        let local = filter_local_tracks(query, local_tracks);
        let ytm = self.search_popular_songs(query);
        let found = !local.is_empty() || ytm.as_ref().is_ok_and(|tracks| !tracks.is_empty());
        let soundcloud = if found {
            Ok(Vec::new())
        } else {
            self.search_soundcloud(query)
        };
        combine_sources(query, local, ytm, soundcloud, limit)
    }

    /// What SoundCloud adds to the tracks already found.
    pub fn search_soundcloud_beyond(
        &self,
        query: &str,
        found: &[TrackInfo],
    ) -> crate::Result<Vec<TrackInfo>> {
        Ok(new_tracks(query, found, self.search_soundcloud(query)?))
    }

    fn search_soundcloud(&self, query: &str) -> crate::Result<Vec<TrackInfo>> {
        YtDlp {
            timeout: SOUNDCLOUD_MIX_TIMEOUT,
            ..self.ytdlp.clone()
        }
        .search(SourceKind::SoundCloud, query, 6)
    }

    /// Searches for albums, without their tracks: see [`Self::fetch_ytm_album`].
    pub fn search_ytm_albums(&self, query: &str, limit: usize) -> crate::Result<Vec<AlbumInfo>> {
        let limit = limit.clamp(1, 20);
        let albums = found_or_logged(innertube::search_albums(query, limit));
        if !albums.is_empty() {
            return Ok(albums);
        }
        self.search_albums_ytdlp(query, limit.min(6))
    }

    /// Searches for artists on YouTube Music.
    pub fn search_ytm_artists(
        &self,
        query: &str,
        limit: usize,
    ) -> crate::Result<Vec<ArtistSummary>> {
        innertube::search_artists(query, limit.clamp(1, 30))
    }

    /// Fetches the page of an artist from its id (`ytm:UC...`).
    pub fn fetch_ytm_artist(&self, id: &str) -> crate::Result<ArtistPage> {
        let id = id.strip_prefix("ytm:").unwrap_or(id);
        parse_innertube_artist_page_json(id, &innertube::browse(id, None)?)
    }

    /// Expands an artist's "Top songs" shelf via its [`ArtistMoreRef`] (`VL...`).
    pub fn fetch_ytm_artist_more_songs(
        &self,
        more: &ArtistMoreRef,
        fallback_artist: Option<&str>,
    ) -> crate::Result<Vec<TrackInfo>> {
        let body = innertube::browse(&more.browse_id, more.params.as_deref())?;
        parse_innertube_artist_songs_json(&body, fallback_artist)
    }

    /// Expands an artist's Albums or Singles & EPs shelf via its [`ArtistMoreRef`] (`MPAD...`).
    pub fn fetch_ytm_artist_more_albums(
        &self,
        more: &ArtistMoreRef,
        fallback_artist: Option<&str>,
    ) -> crate::Result<Vec<AlbumInfo>> {
        let body = innertube::browse(&more.browse_id, more.params.as_deref())?;
        parse_innertube_artist_discography_json(&body, fallback_artist)
    }

    /// Fetches the whole tracklist of an album from its id (`ytm:MPREb_...` or
    /// `ytm:OLAK5uy_...`). Only the first kind can be asked for directly.
    pub fn fetch_ytm_album(&self, id: &str) -> crate::Result<AlbumWithTracks> {
        let id = id.strip_prefix("ytm:").unwrap_or(id);
        if id.starts_with("MPREb_") {
            match innertube::fetch_album(id) {
                Ok(album) if !album.tracks.is_empty() => return Ok(album),
                Ok(_) => {}
                Err(err) => log_fallback(&err),
            }
        }
        self.fetch_album_ytdlp(id)
    }
}

/// Results of a direct search, or nothing: yt-dlp is asked next, also when
/// nothing was found, in case the pages of YouTube Music changed.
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

/// Puts an album and its tracks together, and fills in what each knows about the
/// other. An album that does not name its artist gets the most common one.
fn complete_album(mut album: AlbumInfo, mut tracks: Vec<TrackInfo>) -> AlbumWithTracks {
    if album.artist.is_none() {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for artist in tracks.iter().filter_map(|track| track.artist.as_deref()) {
            *counts.entry(artist).or_default() += 1;
        }
        let most_common = counts.into_iter().rev().max_by_key(|(_, count)| *count);
        album.artist = most_common.map(|(artist, _)| artist.to_string());
    }
    for (number, track) in (1..).zip(&mut tracks) {
        track.album = Some(album.title.clone());
        track.track_number.get_or_insert(number);
        if track.artist.is_none() {
            track.artist.clone_from(&album.artist);
        }
        if track.cover.is_none() {
            track.cover.clone_from(&album.cover);
        }
    }
    AlbumWithTracks { album, tracks }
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
        .map_err(|err| crate::Error::Media(format!("invalid catalog JSON: {err}")))
}

#[cfg(test)]
mod tests;
