//! Online catalog client for YouTube Music songs and full albums, YouTube, and
//! SoundCloud, plus unified quality-ranked multi-source search.
//!
//! - Fast YouTube Music song & album searches query the public InnerTube JSON
//!   endpoint directly via `ureq` (system OpenSSL, ~0.3s, full artist/album/
//!   duration/cover metadata), with automatic fallback to `yt-dlp`.
//! - Full album tracklist fetches and SoundCloud/YouTube fallbacks use only
//!   `yt-dlp --flat-playlist --no-warnings -J` metadata queries; this catalog
//!   path downloads no audio. (Explicit offline downloads live outside the
//!   catalog.)

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::config::DefaultSearchSource;
use crate::library::AlbumInfo;
use crate::logging;
use crate::source::ytdlp::YtDlp;
use crate::types::{SourceKind, TrackInfo, TrackRef};

const INNERTUBE_SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const INNERTUBE_BROWSE_URL: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const INNERTUBE_SONGS_PARAMS: &str = "EgWKAQIIAWoMEAMQBBAJEAoQBRAV";
const INNERTUBE_ALBUMS_PARAMS: &str = "EgWKAQIYAWoMEAMQBBAJEAoQBRAV";
const INNERTUBE_ARTISTS_PARAMS: &str = "EgWKAQIgAWoMEAMQBBAJEAoQBRAV";
const INNERTUBE_TIMEOUT: Duration = Duration::from_secs(10);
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
#[derive(Clone, Debug)]
pub struct Catalog {
    pub binary: String,
    pub timeout: Duration,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            binary: crate::tools::YTDLP.to_string(),
            timeout: Duration::from_secs(30),
        }
    }
}

impl Catalog {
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
            DefaultSearchSource::YouTube => YtDlp {
                binary: self.binary.clone(),
                timeout: self.timeout,
            }
            .search(SourceKind::YouTube, query, limit),
            DefaultSearchSource::SoundCloud => YtDlp {
                binary: self.binary.clone(),
                timeout: self.timeout,
            }
            .search(SourceKind::SoundCloud, query, limit),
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
            let ytm_handle = scope.spawn(|| self.search_songs(DefaultSearchSource::YouTubeMusic, query, 15));
            let sc_handle = scope.spawn(|| {
                YtDlp {
                    binary: self.binary.clone(),
                    timeout: Duration::from_secs(12),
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

    /// Fast album search returning clean `AlbumInfo` metadata (~0.3s via
    /// InnerTube, with `yt-dlp` fallback). Individual tracklists are loaded
    /// on demand via [`Self::fetch_ytm_album`].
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

    /// Fast artist search on YouTube Music via InnerTube (~0.3s).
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

    fn search_ytm_songs_ytdlp(&self, query: &str, limit: usize) -> crate::Result<Vec<TrackInfo>> {
        let url = format!(
            "https://music.youtube.com/search?q={}#songs",
            encode_query_component(query)
        );
        let end = limit.to_string();
        let json = self.run_json(&[
            "--flat-playlist",
            "--playlist-end",
            &end,
            "--no-warnings",
            "-J",
            &url,
        ])?;
        parse_ytm_songs_json(&json)
    }

    /// Fetches a complete official album tracklist from YouTube Music by browse
    /// ID (`MPREb_...`), playlist ID (`OLAK5uy_...`), or full URL.
    ///
    /// Uses fast InnerTube `browse` first (~0.3s) for `MPREb_...` IDs, falling
    /// back to `yt-dlp --flat-playlist` when needed.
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

    fn fetch_ytm_album_ytdlp(&self, browse_id_or_url: &str) -> crate::Result<AlbumWithTracks> {
        let (browse_id, url) = normalize_album_target(browse_id_or_url);
        let json = self.run_json(&["--flat-playlist", "--no-warnings", "-J", &url])?;
        parse_ytm_album_json(&browse_id, &json)
    }

    /// Searches YouTube Music for full albums via `yt-dlp` and resolves up to
    /// `limit` (capped at 8) official album tracklists in parallel (max 4 workers).
    pub fn search_ytm_albums(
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
        let json = self.run_json(&[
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
        let results: Vec<std::sync::Mutex<Option<AlbumWithTracks>>> =
            (0..ids.len()).map(|_| std::sync::Mutex::new(None)).collect();

        thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| loop {
                    let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(id) = ids.get(idx) else {
                        break;
                    };
                    if let Ok(album) = self.fetch_ytm_album(id)
                        && let Ok(mut slot) = results[idx].lock()
                    {
                        *slot = Some(album);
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

    fn run_json(&self, args: &[&str]) -> crate::Result<String> {
        let output = self.run(args)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message = stderr.trim();
            return Err(crate::Error::Media(if message.is_empty() {
                format!("yt-dlp exited with {}", output.status)
            } else {
                format!("yt-dlp exited with {}: {message}", output.status)
            }));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn run(&self, args: &[&str]) -> crate::Result<ProcessOutput> {
        let mut child = crate::tools::command(&self.binary)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| spawn_error(&self.binary, error))?;

        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(crate::Error::Io(io::Error::other(
                "failed to capture yt-dlp stdout",
            )));
        };
        let Some(stderr) = child.stderr.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(crate::Error::Io(io::Error::other(
                "failed to capture yt-dlp stderr",
            )));
        };

        let stdout_reader = spawn_reader(stdout);
        let stderr_reader = spawn_reader(stderr);
        let started = Instant::now();

        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stdout = stdout_reader.join().unwrap_or_default();
                    let stderr = stderr_reader.join().unwrap_or_default();
                    return Ok(ProcessOutput {
                        status,
                        stdout,
                        stderr,
                    });
                }
                Ok(None) => {
                    if started.elapsed() >= self.timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        // Do not join reader threads on timeout: a grandchild
                        // (such as deno) may still hold the pipe open.
                        return Err(crate::Error::Io(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("yt-dlp timed out after {:?}", self.timeout),
                        )));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(crate::Error::Io(error));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// YouTube Music InnerTube fast search (ureq + system OpenSSL)
// ---------------------------------------------------------------------------

fn innertube_agent_config() -> ureq::config::Config {
    ureq::Agent::config_builder()
        .tls_config(crate::source::http::tls_config())
        .timeout_global(Some(INNERTUBE_TIMEOUT))
        .build()
}

fn post_innertube_search(query: &str, params: &str) -> crate::Result<String> {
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

fn post_innertube_browse(browse_id: &str, params: Option<&str>) -> crate::Result<String> {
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

    post_innertube_json(INNERTUBE_BROWSE_URL, payload.to_string(), "innertube browse")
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

fn fetch_ytm_album_innertube(browse_id: &str) -> crate::Result<AlbumWithTracks> {
    let body = post_innertube_browse(browse_id, None)?;
    parse_innertube_album_browse_json(browse_id, &body)
}

fn search_ytm_songs_innertube(query: &str, limit: usize) -> crate::Result<Vec<TrackInfo>> {
    let body = post_innertube_search(query, INNERTUBE_SONGS_PARAMS)?;
    let mut tracks = parse_innertube_songs_json(&body)?;
    tracks.truncate(limit);
    Ok(tracks)
}

fn search_ytm_albums_innertube(query: &str, limit: usize) -> crate::Result<Vec<AlbumInfo>> {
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

/// Parses a YouTube Music InnerTube `browse` response for an album (`MPREb_...`),
/// extracting album metadata (title, artist, year, cover) and its ordered tracklist.
pub fn parse_innertube_album_browse_json(
    browse_id: &str,
    json: &str,
) -> crate::Result<AlbumWithTracks> {
    let root = parse_json(json)?;
    let canonical_id = browse_id.strip_prefix("ytm:").unwrap_or(browse_id);

    let header = find_first_object(&root, "musicResponsiveHeaderRenderer")
        .or_else(|| find_first_object(&root, "musicDetailHeaderRenderer"));

    let raw_title = header
        .and_then(|h| h.get("title"))
        .map(runs_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| canonical_id.to_string());
    let clean_title = strip_album_prefix(&raw_title);

    let subtitle_raw = header
        .and_then(|h| h.get("subtitle"))
        .map(runs_text)
        .unwrap_or_default();
    let (subtitle_artist, year) = parse_album_subtitle_text(&subtitle_raw);

    let strapline_artist = header
        .and_then(|h| h.get("straplineTextOne"))
        .map(runs_text)
        .filter(|s| !s.is_empty());
    let mut album_artist = strapline_artist.or(subtitle_artist);
    let album_cover = header.and_then(innertube_cover);

    let mut items = Vec::new();
    if let Some(shelf) = find_first_object(&root, "musicShelfRenderer")
        .or_else(|| find_first_object(&root, "musicPlaylistShelfRenderer"))
    {
        collect_responsive_items(shelf, &mut items);
    } else {
        collect_responsive_items(&root, &mut items);
    }

    let mut seen = HashSet::new();
    let mut tracks = Vec::with_capacity(items.len());
    let mut artist_counts: HashMap<String, usize> = HashMap::new();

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

        let (item_artist, _, flex_dur) = parse_flex_metadata_columns(&flex[1.min(flex.len())..]);
        let duration = fixed_column_duration(item).or(flex_dur);

        if let Some(name) = &item_artist {
            *artist_counts.entry(name.clone()).or_insert(0) += 1;
        }

        let index_num = item
            .get("index")
            .map(runs_text)
            .and_then(|s| s.parse::<u32>().ok());
        let track_number = index_num.or_else(|| u32::try_from(tracks.len() + 1).ok());

        let mut info = TrackInfo::new(TrackRef::YouTube(video_id), title);
        info.artist = item_artist;
        info.album = Some(clean_title.clone());
        info.track_number = track_number;
        info.duration = duration;
        info.cover = innertube_cover(item).or_else(|| album_cover.clone());
        tracks.push(info);
    }

    if album_artist.is_none() {
        album_artist = artist_counts
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(name, _)| name);
    }

    if let Some(artist) = &album_artist {
        for track in &mut tracks {
            if track.artist.is_none() {
                track.artist = Some(artist.clone());
            }
        }
    }

    let album = AlbumInfo {
        id: format!("ytm:{canonical_id}"),
        title: clean_title,
        artist: album_artist,
        year,
        cover: album_cover,
        saved: false,
    };

    Ok(AlbumWithTracks { album, tracks })
}

/// Parses a YouTube Music InnerTube `browse` response for an artist (`UC...`),
/// extracting profile metadata, top songs, albums, singles & EPs, and lazy
/// "show all" endpoints.
pub fn parse_innertube_artist_page_json(
    browse_id: &str,
    json: &str,
) -> crate::Result<ArtistPage> {
    let root = parse_json(json)?;
    let canonical_id = browse_id.strip_prefix("ytm:").unwrap_or(browse_id);

    let header = find_first_object(&root, "musicImmersiveHeaderRenderer")
        .or_else(|| find_first_object(&root, "musicVisualHeaderRenderer"))
        .or_else(|| find_first_object(&root, "musicHeaderRenderer"));

    let name = header
        .and_then(|h| h.get("title"))
        .map(runs_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| canonical_id.to_string());

    let subtitle = header.and_then(|h| {
        h.get("monthlyListenerCount")
            .map(runs_text)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                h.pointer("/subscriptionButton/subscribeButtonRenderer/shortSubscriberCountText")
                    .map(runs_text)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("{s} subscribers"))
            })
            .or_else(|| {
                h.pointer("/subscriptionButton/subscribeButtonRenderer/subscriberCountText")
                    .map(runs_text)
                    .filter(|s| !s.is_empty())
            })
    });

    let cover = header.and_then(innertube_cover);
    let artist = ArtistSummary {
        id: format!("ytm:{canonical_id}"),
        name: name.clone(),
        subtitle,
        cover,
    };

    let mut top_songs = Vec::new();
    let mut more_songs = None;
    let mut shelves = Vec::new();
    collect_objects(&root, "musicShelfRenderer", &mut shelves);
    for shelf in shelves {
        let parsed = parse_artist_songs_from_value(shelf, Some(&name));
        if !parsed.is_empty() {
            top_songs = parsed;
            more_songs = extract_browse_ref(shelf.pointer("/bottomEndpoint/browseEndpoint"))
                .or_else(|| extract_title_browse_ref(shelf.get("title")));
            break;
        }
    }

    let mut albums = Vec::new();
    let mut more_albums = None;
    let mut singles = Vec::new();
    let mut more_singles = None;

    let mut carousels = Vec::new();
    collect_objects(&root, "musicCarouselShelfRenderer", &mut carousels);
    for carousel in carousels {
        let basic_hdr = carousel.pointer("/header/musicCarouselShelfBasicHeaderRenderer");
        let section_title = basic_hdr
            .and_then(|h| h.get("title"))
            .map(runs_text)
            .unwrap_or_default()
            .to_lowercase();

        let more_ref = basic_hdr
            .and_then(|h| {
                extract_browse_ref(
                    h.pointer("/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint"),
                )
                .or_else(|| extract_title_browse_ref(h.get("title")))
            });

        if section_title == "albums" {
            if albums.is_empty() {
                albums = parse_two_row_albums_from_value(carousel, Some(&name));
                more_albums = more_ref;
            }
        } else if section_title.starts_with("singles") && singles.is_empty() {
            singles = parse_two_row_albums_from_value(carousel, Some(&name));
            more_singles = more_ref;
        }
    }

    Ok(ArtistPage {
        artist,
        top_songs,
        albums,
        singles,
        more_songs,
        more_albums,
        more_singles,
    })
}

/// Parses an expanded InnerTube artist "Top songs" browse response (`VL...`).
pub fn parse_innertube_artist_songs_json(
    json: &str,
    fallback_artist: Option<&str>,
) -> crate::Result<Vec<TrackInfo>> {
    let root = parse_json(json)?;
    Ok(parse_artist_songs_from_value(&root, fallback_artist))
}

/// Parses an expanded InnerTube artist discography browse response (`MPAD...`).
pub fn parse_innertube_artist_discography_json(
    json: &str,
    fallback_artist: Option<&str>,
) -> crate::Result<Vec<AlbumInfo>> {
    let root = parse_json(json)?;
    Ok(parse_two_row_albums_from_value(&root, fallback_artist))
}

fn parse_artist_songs_from_value(value: &Value, fallback_artist: Option<&str>) -> Vec<TrackInfo> {
    let mut items = Vec::new();
    collect_responsive_items(value, &mut items);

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

        let (artist, album, flex_dur) = parse_flex_metadata_columns(&flex[1.min(flex.len())..]);
        let duration = fixed_column_duration(item).or(flex_dur);

        let mut info = TrackInfo::new(TrackRef::YouTube(video_id), title);
        info.artist = artist.or_else(|| fallback_artist.map(ToOwned::to_owned));
        info.album = album;
        info.duration = duration;
        info.cover = innertube_cover(item);
        tracks.push(info);
    }

    tracks
}

fn parse_two_row_albums_from_value(value: &Value, fallback_artist: Option<&str>) -> Vec<AlbumInfo> {
    let mut items = Vec::new();
    collect_objects(value, "musicTwoRowItemRenderer", &mut items);

    let mut seen = HashSet::new();
    let mut albums = Vec::with_capacity(items.len());

    for item in items {
        let Some(browse_id) = item
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .or_else(|| item.pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId"))
            .and_then(Value::as_str)
            .filter(|id| id.starts_with("MPREb_") || id.starts_with("OLAK5uy_"))
        else {
            continue;
        };
        if !seen.insert(browse_id.to_string()) {
            continue;
        }

        let title = item
            .get("title")
            .map(runs_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| browse_id.to_string());
        let subtitle = item.get("subtitle").map(runs_text).unwrap_or_default();
        let (sub_artist, year) = parse_album_subtitle_text(&subtitle);
        let artist = fallback_artist.map(ToOwned::to_owned).or(sub_artist);

        albums.push(AlbumInfo {
            id: format!("ytm:{browse_id}"),
            title,
            artist,
            year,
            cover: innertube_cover(item),
            saved: false,
        });
    }

    albums
}

fn find_first_object<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                return Some(found);
            }
            for child in map.values() {
                if let Some(found) = find_first_object(child, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(list) => {
            for child in list {
                if let Some(found) = find_first_object(child, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn collect_objects<'a>(value: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                out.push(found);
            }
            for child in map.values() {
                collect_objects(child, key, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                collect_objects(child, key, out);
            }
        }
        _ => {}
    }
}

fn runs_text(value: &Value) -> String {
    let Some(runs) = value.get("runs").and_then(Value::as_array) else {
        return value
            .get("simpleText")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
    };
    let mut out = String::new();
    for run in runs {
        if let Some(t) = run.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    out.trim().to_string()
}

fn extract_browse_ref(browse_endpoint: Option<&Value>) -> Option<ArtistMoreRef> {
    let ep = browse_endpoint?;
    let browse_id = text(ep, "browseId")?;
    let params = text(ep, "params");
    Some(ArtistMoreRef { browse_id, params })
}

fn extract_title_browse_ref(title_value: Option<&Value>) -> Option<ArtistMoreRef> {
    let runs = title_value?.get("runs")?.as_array()?;
    for run in runs {
        if let Some(more) = extract_browse_ref(run.pointer("/navigationEndpoint/browseEndpoint")) {
            return Some(more);
        }
    }
    None
}

fn clean_artist_subtitle(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw
        .split('•')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("Artist"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn is_play_count_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.ends_with(" plays") || lower.ends_with(" views") || lower == "1 play" || lower == "1 view"
}

fn parse_flex_metadata_columns(
    cols: &[Value],
) -> (Option<String>, Option<String>, Option<Duration>) {
    let mut artists: Vec<String> = Vec::new();
    let mut album: Option<String> = None;
    let mut duration: Option<Duration> = None;
    let mut plain_parts: Vec<String> = Vec::new();

    for col in cols {
        let Some(runs) = col
            .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for run in runs {
            let Some(raw) = run.get("text").and_then(Value::as_str) else {
                continue;
            };
            let text = raw.trim();
            if text.is_empty()
                || matches!(text, "•" | "&" | "," | "·")
                || is_play_count_token(text)
            {
                continue;
            }
            let browse_id = run
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str);

            if let Some(bid) = browse_id {
                if bid.starts_with("MPREb_") {
                    if album.is_none() {
                        album = Some(text.to_string());
                    }
                } else if bid.starts_with("UC") {
                    artists.push(text.to_string());
                } else {
                    plain_parts.push(text.to_string());
                }
            } else if let Some(dur) = parse_mmss_duration(text) {
                duration = Some(dur);
            } else if !text.eq_ignore_ascii_case("Song") && !text.eq_ignore_ascii_case("Video") {
                plain_parts.push(text.to_string());
            }
        }
    }

    if artists.is_empty() && !plain_parts.is_empty() {
        artists.push(plain_parts.remove(0));
    }
    if album.is_none() && !plain_parts.is_empty() {
        album = Some(plain_parts.remove(0));
    }

    let artist = (!artists.is_empty()).then(|| artists.join(", "));
    (artist, album, duration)
}

fn fixed_column_duration(item: &Value) -> Option<Duration> {
    let fixed = item.get("fixedColumns").and_then(Value::as_array)?;
    for col in fixed {
        if let Some(runs) = col
            .pointer("/musicResponsiveListItemFixedColumnRenderer/text/runs")
            .and_then(Value::as_array)
        {
            for run in runs {
                if let Some(t) = run.get("text").and_then(Value::as_str)
                    && let Some(dur) = parse_mmss_duration(t.trim())
                {
                    return Some(dur);
                }
            }
        }
    }
    None
}

fn normalize_artist_id(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        for marker in ["/channel/", "/browse/"] {
            if let Some((_, rest)) = trimmed.rsplit_once(marker) {
                let id = rest.split(['?', '#', '/']).next().unwrap_or(rest);
                if !id.is_empty() {
                    return id.to_string();
                }
            }
        }
    }
    trimmed.strip_prefix("ytm:").unwrap_or(trimmed).to_string()
}

fn collect_responsive_items<'a>(value: &'a Value, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                out.push(item);
            }
            for child in map.values() {
                collect_responsive_items(child, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                collect_responsive_items(child, out);
            }
        }
        _ => {}
    }
}

fn innertube_video_id(item: &Value) -> Option<String> {
    let candidates = [
        item.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"),
        item.pointer("/playlistItemData/videoId"),
        item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId"),
    ];
    candidates
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|id| is_youtube_id(id))
        .map(ToOwned::to_owned)
}

fn flex_column_text(col: &Value) -> String {
    let Some(runs) = col
        .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut out = String::new();
    for run in runs {
        if let Some(t) = run.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    out.trim().to_string()
}

fn parse_song_subtitle_column(col: &Value) -> (Option<String>, Option<String>, Option<Duration>) {
    let Some(runs) = col
        .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(Value::as_array)
    else {
        return (None, None, None);
    };

    let mut artists: Vec<String> = Vec::new();
    let mut album: Option<String> = None;
    let mut duration: Option<Duration> = None;
    let mut plain_parts: Vec<String> = Vec::new();

    for run in runs {
        let Some(raw) = run.get("text").and_then(Value::as_str) else {
            continue;
        };
        let text = raw.trim();
        if text.is_empty() || matches!(text, "•" | "&" | "," | "·") {
            continue;
        }
        let browse_id = run
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .and_then(Value::as_str);

        if let Some(bid) = browse_id {
            if bid.starts_with("MPREb_") {
                if album.is_none() {
                    album = Some(text.to_string());
                }
            } else if bid.starts_with("UC") {
                artists.push(text.to_string());
            } else {
                plain_parts.push(text.to_string());
            }
        } else if let Some(dur) = parse_mmss_duration(text) {
            duration = Some(dur);
        } else if !text.eq_ignore_ascii_case("Song") && !text.eq_ignore_ascii_case("Video") {
            plain_parts.push(text.to_string());
        }
    }

    if artists.is_empty() && !plain_parts.is_empty() {
        artists.push(plain_parts.remove(0));
    }
    if album.is_none() && !plain_parts.is_empty() {
        album = Some(plain_parts.remove(0));
    }

    let artist = (!artists.is_empty()).then(|| artists.join(", "));
    (artist, album, duration)
}

fn parse_album_subtitle_column(col: &Value) -> (Option<String>, Option<u32>) {
    parse_album_subtitle_text(&flex_column_text(col))
}

fn parse_album_subtitle_text(subtitle: &str) -> (Option<String>, Option<u32>) {
    let mut artist: Option<String> = None;
    let mut year: Option<u32> = None;

    for part in subtitle.split('•').map(str::trim).filter(|s| !s.is_empty()) {
        if matches!(part, "Album" | "Single" | "EP") {
            continue;
        }
        if part.len() == 4
            && let Ok(y) = part.parse::<u32>()
            && (1900..=2100).contains(&y)
        {
            year = Some(y);
            continue;
        }
        if artist.is_none() {
            artist = Some(part.to_string());
        }
    }
    (artist, year)
}

fn innertube_cover(item: &Value) -> Option<String> {
    let thumbs = item
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .or_else(|| item.pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails"))
        .or_else(|| {
            item.pointer("/thumbnail/croppedSquareThumbnailRenderer/thumbnail/thumbnails")
        })
        .and_then(Value::as_array)?;
    let mut best: Option<(String, u64)> = None;
    for thumb in thumbs {
        let Some(url) = text(thumb, "url") else {
            continue;
        };
        let w = thumb.get("width").and_then(Value::as_u64).unwrap_or(0);
        let h = thumb.get("height").and_then(Value::as_u64).unwrap_or(0);
        let area = w.saturating_mul(h);
        if best.as_ref().is_none_or(|(_, best_area)| area >= *best_area) {
            best = Some((url, area));
        }
    }
    best.map(|(url, _)| url)
}

fn parse_mmss_duration(text: &str) -> Option<Duration> {
    let parts: Vec<&str> = text.split(':').collect();
    match parts.as_slice() {
        [m, s] => {
            let mins = m.parse::<u64>().ok()?;
            let secs = s.parse::<u64>().ok()?;
            (secs < 60).then(|| Duration::from_secs(mins * 60 + secs))
        }
        [h, m, s] => {
            let hours = h.parse::<u64>().ok()?;
            let mins = m.parse::<u64>().ok()?;
            let secs = s.parse::<u64>().ok()?;
            (mins < 60 && secs < 60).then(|| Duration::from_secs(hours * 3600 + mins * 60 + secs))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Unified multi-source quality ranking ("Migliore · Tutte le fonti")
// ---------------------------------------------------------------------------

/// Returns `true` if a local file path has a lossless audio extension.
pub fn is_lossless_local(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "flac" | "alac" | "wav" | "aiff" | "aif"
            )
        })
}

/// Returns `true` if a track looks like a 30-second SoundCloud Go+ preview.
pub fn is_soundcloud_preview(track: &TrackInfo) -> bool {
    matches!(track.track_ref, TrackRef::SoundCloud(_))
        && track
            .duration
            .is_some_and(|d| d.as_secs() <= SOUNDCLOUD_PREVIEW_MAX_SECS)
}

/// Quality tier (lower is better):
/// 0 = Local lossless, 1 = Local lossy, 2 = YouTube Music Opus,
/// 3 = SoundCloud full stream, 4 = SoundCloud 30s Go+ preview.
pub fn quality_tier(track: &TrackInfo) -> u8 {
    match &track.track_ref {
        TrackRef::Local(path) => {
            if is_lossless_local(path) {
                0
            } else {
                1
            }
        }
        TrackRef::YouTube(_) | TrackRef::Http(_) => 2,
        TrackRef::SoundCloud(_) => {
            if is_soundcloud_preview(track) {
                4
            } else {
                3
            }
        }
    }
}

fn filter_local_tracks(query: &str, local_tracks: &[TrackInfo]) -> Vec<TrackInfo> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return Vec::new();
    }
    local_tracks
        .iter()
        .filter(|t| relevance_score(&tokens, t) > 0)
        .cloned()
        .collect()
}

/// Results of a direct search, or nothing: yt-dlp is asked next.
fn found_or_logged<T>(result: crate::Result<Vec<T>>) -> Vec<T> {
    result.unwrap_or_else(|err| {
        log_fallback(&err);
        Vec::new()
    })
}

fn log_fallback(err: &crate::Error) {
    logging::warn("catalog", &format!("YouTube Music failed, trying yt-dlp: {err}"));
}

/// Merges what each source found. A source that fails is only an error when
/// there is nothing else to show.
fn combine_sources(
    query: &str,
    local: Vec<TrackInfo>,
    ytm: crate::Result<Vec<TrackInfo>>,
    soundcloud: crate::Result<Vec<TrackInfo>>,
    limit: usize,
) -> crate::Result<Vec<TrackInfo>> {
    let mut failure = None;
    let mut found = |name: &str, result: crate::Result<Vec<TrackInfo>>| {
        result.unwrap_or_else(|err| {
            logging::warn("catalog", &format!("{name} search failed: {err}"));
            failure.get_or_insert(err);
            Vec::new()
        })
    };
    let ytm = found("YouTube Music", ytm);
    let soundcloud = found("SoundCloud", soundcloud);
    match failure {
        Some(err) if local.is_empty() && ytm.is_empty() && soundcloud.is_empty() => Err(err),
        _ => Ok(merge_and_rank_best(query, local, ytm, soundcloud, limit)),
    }
}

/// Merges results from Local, YouTube Music, and SoundCloud, deduplicating
/// identical `(title, artist)` pairs in favor of the higher audio quality
/// source, suppressing SoundCloud 30s Go+ previews when a full match exists,
/// and ordering by relevance + quality tier.
pub fn merge_and_rank_best(
    query: &str,
    local: Vec<TrackInfo>,
    ytm: Vec<TrackInfo>,
    sc: Vec<TrackInfo>,
    limit: usize,
) -> Vec<TrackInfo> {
    let tokens = tokenize(query);

    let mut combined: Vec<(TrackInfo, usize)> = Vec::new();
    let mut seq = 0usize;
    for list in [local, ytm, sc] {
        for track in list {
            combined.push((track, seq));
            seq += 1;
        }
    }

    // Track which normalized titles already have a non-preview full-length version.
    let full_titles: HashSet<String> = combined
        .iter()
        .filter(|(t, _)| !is_soundcloud_preview(t))
        .map(|(t, _)| normalize_key(&t.title))
        .collect();

    // Sort best candidates first so deduplication always keeps the winner.
    combined.sort_by(|(a, seq_a), (b, seq_b)| {
        let rel_a = relevance_score(&tokens, a);
        let rel_b = relevance_score(&tokens, b);
        let tier_a = quality_tier(a);
        let tier_b = quality_tier(b);

        // Strong relevance matches (all query tokens matched) beat partial ones;
        // within the same relevance bucket, higher audio quality wins first!
        rel_b
            .cmp(&rel_a)
            .then_with(|| tier_a.cmp(&tier_b))
            .then_with(|| seq_a.cmp(seq_b))
    });

    let mut seen_refs: HashSet<TrackRef> = HashSet::new();
    let mut seen_keys: HashSet<(String, String)> = HashSet::new();
    let mut out = Vec::with_capacity(limit);

    for (track, _) in combined {
        if is_soundcloud_preview(&track) && full_titles.contains(&normalize_key(&track.title)) {
            continue;
        }
        if !seen_refs.insert(track.track_ref.clone()) {
            continue;
        }
        let dedup_key = (
            normalize_key(&track.title),
            normalize_key(track.artist.as_deref().unwrap_or_default()),
        );
        if !dedup_key.0.is_empty() && !dedup_key.1.is_empty() && !seen_keys.insert(dedup_key) {
            continue;
        }
        out.push(track);
        if out.len() >= limit {
            break;
        }
    }

    out
}

fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn normalize_key(text: &str) -> String {
    tokenize(text).join(" ")
}

/// Returns how many query tokens match the track's title/artist/album, with a
/// bonus when ALL query tokens match.
fn relevance_score(tokens: &[String], track: &TrackInfo) -> usize {
    if tokens.is_empty() {
        return 1;
    }
    let hay = format!(
        "{} {} {}",
        track.title.to_lowercase(),
        track.artist.as_deref().unwrap_or_default().to_lowercase(),
        track.album.as_deref().unwrap_or_default().to_lowercase()
    );
    let matched = tokens.iter().filter(|tok| hay.contains(tok.as_str())).count();
    if matched == tokens.len() {
        // Bucket: full query match beats partial matches; quality tier breaks ties!
        tokens.len() + 10
    } else {
        matched
    }
}

// ---------------------------------------------------------------------------
// Subprocess & yt-dlp album/song parsers
// ---------------------------------------------------------------------------

struct ProcessOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn spawn_reader<R: Read + Send + 'static>(mut reader: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    })
}

fn spawn_error(binary: &str, error: io::Error) -> crate::Error {
    let message = if error.kind() == io::ErrorKind::NotFound {
        format!(
            "yt-dlp binary '{binary}' not found (install yt-dlp and make sure it is in PATH): {error}"
        )
    } else {
        format!("failed to run yt-dlp binary '{binary}': {error}")
    };
    crate::Error::Io(io::Error::new(error.kind(), message))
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

fn normalize_album_target(input: &str) -> (String, String) {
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

fn text(value: &Value, key: &str) -> Option<String> {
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
                Value::String(s) => Some(s.trim()).filter(|s| !s.is_empty()).map(ToOwned::to_owned),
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
        if best.as_ref().is_none_or(|(_, best_area)| area >= *best_area) {
            best = Some((url, area));
        }
    }
    best.map(|(url, _)| url)
}

fn youtube_id(entry: &Value) -> Option<String> {
    if let Some(id) = text(entry, "id").filter(|id| is_youtube_id(id)) {
        return Some(id);
    }
    for key in ["webpage_url", "url"] {
        if let Some(url) = text(entry, key)
            && let Some((_, rest)) = url.split_once("v=")
        {
            let id = rest.split(['&', '#', '/']).next().unwrap_or(rest);
            if is_youtube_id(id) {
                return Some(id.to_string());
            }
        }
    }
    None
}

fn is_youtube_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const YTM_ALBUMS_SEARCH: &str = r#"{
      "entries": [
        {"ie_key": "YoutubeTab", "id": "MPREb_tdKpHxZ4C9Z", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_tdKpHxZ4C9Z"},
        {"ie_key": "YoutubeTab", "id": "MPREb_3KUPrTklLY3", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_3KUPrTklLY3"},
        {"ie_key": "YoutubeTab", "id": "MPREb_tdKpHxZ4C9Z", "_type": "url", "url": "https://music.youtube.com/browse/MPREb_tdKpHxZ4C9Z"}
      ]
    }"#;

    const YTM_WHITE_PONY: &str = r#"{
      "id": "OLAK5uy_mJs9B-4grTxcwTJx8vLF10SI5jkzqDrEg",
      "title": "Album - White Pony",
      "thumbnails": [
        {"url": "https://lh3.googleusercontent.com/small", "width": 120, "height": 120},
        {"url": "https://lh3.googleusercontent.com/large", "width": 544, "height": 544}
      ],
      "entries": [
        {"id": "vFvUnAi8aUM", "title": "Back to School (Mini Maggit)", "duration": 238, "channel": "Deftones"},
        {"id": "hzRltUL5M3k", "title": "Change (In the House of Flies)", "duration": 300, "channel": "Deftones"}
      ]
    }"#;

    const YTM_SONGS_SEARCH: &str = r#"{
      "entries": [
        {"id": "amettZzvED8", "title": "Change (In the House of Flies)", "duration": null, "channel": null, "url": "https://music.youtube.com/watch?v=amettZzvED8"},
        {"id": "vFvUnAi8aUM", "title": "Back to School (Mini Maggit)", "duration": 238, "channel": "Deftones"},
        {"id": "bad", "title": "Not a valid video id"}
      ]
    }"#;

    const INNERTUBE_SONGS_FIXTURE: &str = r#"{
      "contents": {
        "items": [
          {
            "musicResponsiveListItemRenderer": {
              "overlay": {
                "musicItemThumbnailOverlayRenderer": {
                  "content": {
                    "musicPlayButtonRenderer": {
                      "playNavigationEndpoint": {
                        "watchEndpoint": {"videoId": "gLPt1TGrBZ8"}
                      }
                    }
                  }
                }
              },
              "thumbnail": {
                "musicThumbnailRenderer": {
                  "thumbnail": {
                    "thumbnails": [
                      {"url": "https://yt3.googleusercontent.com/small", "width": 60, "height": 60},
                      {"url": "https://yt3.googleusercontent.com/med", "width": 120, "height": 120}
                    ]
                  }
                }
              },
              "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Club Paradise"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                  {"text": "Drake", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCU6cE7pdJPc6DU2jSrKEsdQ"}}},
                  {"text": " • "},
                  {"text": "Care Package", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_LkpKRT588J5"}}},
                  {"text": " • "},
                  {"text": "4:44"}
                ]}}}
              ]
            }
          },
          {
            "musicResponsiveListItemRenderer": {
              "playlistItemData": {"videoId": "iJL7srT90d4"},
              "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Club Paradise"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                  {"text": "Fabienne Jana Smith", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC_other"}}},
                  {"text": " • "},
                  {"text": "Club Paradise", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_other"}}},
                  {"text": " • "},
                  {"text": "2:32"}
                ]}}}
              ]
            }
          }
        ]
      }
    }"#;

    const INNERTUBE_ALBUMS_FIXTURE: &str = r#"{
      "contents": [
        {
          "musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_tdKpHxZ4C9Z"}},
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
              {"url": "https://lh3.googleusercontent.com/a544", "width": 544, "height": 544}
            ]}}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "White Pony"}]}}},
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Album • Deftones • 2000"}]}}}
            ]
          }
        }
      ]
    }"#;

    #[test]
    fn innertube_agent_uses_the_shared_tls_settings() {
        let cfg = innertube_agent_config();
        assert_eq!(cfg.tls_config().provider(), crate::source::http::tls_config().provider());
    }

    #[test]
    fn encodes_query_components() {
        assert_eq!(encode_query_component("Deftones White Pony"), "Deftones+White+Pony");
        assert_eq!(encode_query_component("A+B&C#1"), "A%2BB%26C%231");
        assert_eq!(encode_query_component("perché"), "perch%C3%A9");
    }

    #[test]
    fn parses_innertube_songs_with_artist_album_and_duration() {
        let tracks = parse_innertube_songs_json(INNERTUBE_SONGS_FIXTURE).unwrap();
        assert_eq!(tracks.len(), 2);

        assert_eq!(tracks[0].track_ref, TrackRef::YouTube("gLPt1TGrBZ8".into()));
        assert_eq!(tracks[0].title, "Club Paradise");
        assert_eq!(tracks[0].artist.as_deref(), Some("Drake"));
        assert_eq!(tracks[0].album.as_deref(), Some("Care Package"));
        assert_eq!(tracks[0].duration, Some(Duration::from_secs(284)));
        assert_eq!(
            tracks[0].cover.as_deref(),
            Some("https://yt3.googleusercontent.com/med")
        );

        assert_eq!(tracks[1].artist.as_deref(), Some("Fabienne Jana Smith"));
        assert_eq!(tracks[1].duration, Some(Duration::from_secs(152)));
    }

    #[test]
    fn parses_innertube_albums_with_year_and_artist() {
        let albums = parse_innertube_albums_json(INNERTUBE_ALBUMS_FIXTURE).unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].id, "ytm:MPREb_tdKpHxZ4C9Z");
        assert_eq!(albums[0].title, "White Pony");
        assert_eq!(albums[0].artist.as_deref(), Some("Deftones"));
        assert_eq!(albums[0].year, Some(2000));
        assert_eq!(
            albums[0].cover.as_deref(),
            Some("https://lh3.googleusercontent.com/a544")
        );
    }

    #[test]
    fn best_search_ranks_lossless_local_above_ytm_and_filters_sc_previews() {
        let mut local_flac = TrackInfo::new(
            TrackRef::Local(PathBuf::from("/music/Drake - Club Paradise.flac")),
            "Club Paradise",
        );
        local_flac.artist = Some("Drake".into());
        local_flac.duration = Some(Duration::from_secs(284));

        let mut ytm_official =
            TrackInfo::new(TrackRef::YouTube("gLPt1TGrBZ8".into()), "Club Paradise");
        ytm_official.artist = Some("Drake".into());
        ytm_official.album = Some("Care Package".into());
        ytm_official.duration = Some(Duration::from_secs(284));

        let mut ytm_cover =
            TrackInfo::new(TrackRef::YouTube("iJL7srT90d4".into()), "Club Paradise");
        ytm_cover.artist = Some("Fabienne Jana Smith".into());
        ytm_cover.duration = Some(Duration::from_secs(152));

        let mut sc_preview = TrackInfo::new(
            TrackRef::SoundCloud("https://soundcloud.com/ovo/club-paradise".into()),
            "Club Paradise",
        );
        sc_preview.artist = Some("octobersveryown".into());
        sc_preview.duration = Some(Duration::from_secs(30));

        let mut sc_remix = TrackInfo::new(
            TrackRef::SoundCloud("https://soundcloud.com/dj/club-paradise-remix".into()),
            "Club Paradise (Slowed)",
        );
        sc_remix.artist = Some("Drake".into());
        sc_remix.duration = Some(Duration::from_secs(330));

        let ranked = merge_and_rank_best(
            "club paradise drake",
            vec![local_flac.clone()],
            vec![ytm_official, ytm_cover],
            vec![sc_preview, sc_remix],
            10,
        );

        // Local FLAC beats duplicate YTM Drake entry; SC 30s preview is dropped;
        // SC full remix and distinct-artist cover remain cleanly differentiated.
        assert_eq!(ranked[0].track_ref, local_flac.track_ref);
        assert!(ranked.iter().all(|t| !is_soundcloud_preview(t)));
        assert_eq!(ranked.len(), 3);
    }

    #[test]
    fn parses_album_browse_ids_deduplicated() {
        let ids = parse_ytm_album_browse_ids(YTM_ALBUMS_SEARCH).unwrap();
        assert_eq!(ids, vec!["MPREb_tdKpHxZ4C9Z", "MPREb_3KUPrTklLY3"]);
    }

    #[test]
    fn parses_ytm_album_tracklist_and_infers_artist() {
        let parsed = parse_ytm_album_json("MPREb_tdKpHxZ4C9Z", YTM_WHITE_PONY).unwrap();
        assert_eq!(parsed.album.id, "ytm:MPREb_tdKpHxZ4C9Z");
        assert_eq!(parsed.album.title, "White Pony");
        assert_eq!(parsed.album.artist.as_deref(), Some("Deftones"));
        assert_eq!(
            parsed.album.cover.as_deref(),
            Some("https://lh3.googleusercontent.com/large")
        );
        assert!(!parsed.album.saved);

        assert_eq!(parsed.tracks.len(), 2);
        assert_eq!(parsed.tracks[0].track_ref, TrackRef::YouTube("vFvUnAi8aUM".into()));
        assert_eq!(parsed.tracks[0].track_number, Some(1));
        assert_eq!(parsed.tracks[0].album.as_deref(), Some("White Pony"));
        assert_eq!(parsed.tracks[0].artist.as_deref(), Some("Deftones"));
        assert_eq!(parsed.tracks[0].duration, Some(Duration::from_secs(238)));
        assert_eq!(
            parsed.tracks[0].cover.as_deref(),
            Some("https://lh3.googleusercontent.com/large")
        );
        assert_eq!(parsed.tracks[1].track_number, Some(2));
        assert_eq!(parsed.tracks[1].title, "Change (In the House of Flies)");
    }

    #[test]
    fn parses_ytm_songs_tolerating_null_fields() {
        let tracks = parse_ytm_songs_json(YTM_SONGS_SEARCH).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].track_ref, TrackRef::YouTube("amettZzvED8".into()));
        assert_eq!(tracks[0].title, "Change (In the House of Flies)");
        assert_eq!(tracks[0].duration, None);
        assert_eq!(tracks[0].artist, None);
        assert_eq!(tracks[1].artist.as_deref(), Some("Deftones"));
        assert_eq!(tracks[1].duration, Some(Duration::from_secs(238)));
    }

    const INNERTUBE_ARTISTS_FIXTURE: &str = r#"{
      "contents": [
        {
          "musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "UCXQtyZ6gWbOYR5B8Sc2sr3g"}},
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
              {"url": "https://lh3.googleusercontent.com/art120", "width": 120, "height": 120}
            ]}}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Deftones"}]}}},
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist • 21.4M monthly audience"}]}}}
            ]
          }
        },
        {
          "musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "UCQ000ObzNWywz0qXk-WBn1Q"}},
            "flexColumns": [
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Chino Moreno"}]}}},
              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist • 11.5K subscribers"}]}}}
            ]
          }
        }
      ]
    }"#;

    const INNERTUBE_ALBUM_BROWSE_FIXTURE: &str = r#"{
      "contents": {
        "twoColumnBrowseResultsRenderer": {
          "tabs": [{
            "tabRenderer": {
              "content": {
                "sectionListRenderer": {
                  "contents": [{
                    "musicResponsiveHeaderRenderer": {
                      "title": {"runs": [{"text": "White Pony"}]},
                      "subtitle": {"runs": [{"text": "Album"}, {"text": " • "}, {"text": "2000"}]},
                      "straplineTextOne": {"runs": [{"text": "Deftones", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCXQtyZ6gWbOYR5B8Sc2sr3g"}}}]},
                      "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                        {"url": "https://yt3.googleusercontent.com/wp60", "width": 60, "height": 60},
                        {"url": "https://yt3.googleusercontent.com/wp544", "width": 544, "height": 544}
                      ]}}}
                    }
                  }]
                }
              }
            }
          }],
          "secondaryContents": {
            "sectionListRenderer": {
              "contents": [{
                "musicShelfRenderer": {
                  "contents": [
                    {
                      "musicResponsiveListItemRenderer": {
                        "index": {"runs": [{"text": "1"}]},
                        "playlistItemData": {"videoId": "1gxZIL4zpIQ"},
                        "flexColumns": [
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Back to School (Mini Maggit)"}]}}},
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": []}}},
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "32M plays"}]}}}
                        ],
                        "fixedColumns": [
                          {"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "3:58"}]}}}
                        ]
                      }
                    },
                    {
                      "musicResponsiveListItemRenderer": {
                        "index": {"runs": [{"text": "2"}]},
                        "playlistItemData": {"videoId": "3O3ilFJLz94"},
                        "flexColumns": [
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Feiticeira"}]}}},
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": []}}},
                          {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "10M plays"}]}}}
                        ],
                        "fixedColumns": [
                          {"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "3:10"}]}}}
                        ]
                      }
                    }
                  ]
                }
              }]
            }
          }
        }
      }
    }"#;

    const INNERTUBE_ARTIST_PAGE_FIXTURE: &str = r#"{
      "header": {
        "musicImmersiveHeaderRenderer": {
          "title": {"runs": [{"text": "Deftones"}]},
          "monthlyListenerCount": {"runs": [{"text": "21.4M monthly audience"}]},
          "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
            {"url": "https://lh3.googleusercontent.com/banner", "width": 2880, "height": 1200}
          ]}}}
        }
      },
      "contents": {
        "singleColumnBrowseResultsRenderer": {
          "tabs": [{
            "tabRenderer": {
              "content": {
                "sectionListRenderer": {
                  "contents": [
                    {
                      "musicShelfRenderer": {
                        "title": {"runs": [{"text": "Top songs"}]},
                        "bottomEndpoint": {"browseEndpoint": {"browseId": "VLOLAK5uy_top", "params": "ggMCCAI%3D"}},
                        "contents": [{
                          "musicResponsiveListItemRenderer": {
                            "playlistItemData": {"videoId": "hzRltUL5M3k"},
                            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                              {"url": "https://yt3.googleusercontent.com/wp120", "width": 120, "height": 120}
                            ]}}},
                            "flexColumns": [
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Change (In the House of Flies)"}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Deftones", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCXQtyZ6gWbOYR5B8Sc2sr3g"}}}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "324M plays"}]}}},
                              {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "White Pony", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_tdKpHxZ4C9Z"}}}]}}}
                            ]
                          }
                        }]
                      }
                    },
                    {
                      "musicCarouselShelfRenderer": {
                        "header": {
                          "musicCarouselShelfBasicHeaderRenderer": {
                            "title": {"runs": [{"text": "Albums"}]},
                            "moreContentButton": {"buttonRenderer": {"navigationEndpoint": {"browseEndpoint": {"browseId": "MPADUCXQty", "params": "albums_p"}}}}
                          }
                        },
                        "contents": [{
                          "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "Ohms"}]},
                            "subtitle": {"runs": [{"text": "2020"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_OsY0osplAus"}},
                            "thumbnailRenderer": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                              {"url": "https://yt3.googleusercontent.com/ohms544", "width": 544, "height": 544}
                            ]}}}
                          }
                        }]
                      }
                    },
                    {
                      "musicCarouselShelfRenderer": {
                        "header": {
                          "musicCarouselShelfBasicHeaderRenderer": {
                            "title": {"runs": [{"text": "Singles & EPs"}]},
                            "moreContentButton": {"buttonRenderer": {"navigationEndpoint": {"browseEndpoint": {"browseId": "MPADUCXQty", "params": "singles_p"}}}}
                          }
                        },
                        "contents": [{
                          "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "Genesis"}]},
                            "subtitle": {"runs": [{"text": "Single • 2020"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_Im5Lwf9Fina"}}
                          }
                        }]
                      }
                    }
                  ]
                }
              }
            }
          }]
        }
      }
    }"#;

    #[test]
    fn parses_innertube_artists_search() {
        let artists = parse_innertube_artists_json(INNERTUBE_ARTISTS_FIXTURE).unwrap();
        assert_eq!(artists.len(), 2);
        assert_eq!(artists[0].id, "ytm:UCXQtyZ6gWbOYR5B8Sc2sr3g");
        assert_eq!(artists[0].name, "Deftones");
        assert_eq!(
            artists[0].subtitle.as_deref(),
            Some("21.4M monthly audience")
        );
        assert_eq!(
            artists[0].cover.as_deref(),
            Some("https://lh3.googleusercontent.com/art120")
        );
        assert_eq!(artists[1].name, "Chino Moreno");
        assert_eq!(artists[1].subtitle.as_deref(), Some("11.5K subscribers"));
    }

    #[test]
    fn parses_innertube_album_browse_with_tracks_and_durations() {
        let parsed =
            parse_innertube_album_browse_json("MPREb_tdKpHxZ4C9Z", INNERTUBE_ALBUM_BROWSE_FIXTURE)
                .unwrap();
        assert_eq!(parsed.album.id, "ytm:MPREb_tdKpHxZ4C9Z");
        assert_eq!(parsed.album.title, "White Pony");
        assert_eq!(parsed.album.artist.as_deref(), Some("Deftones"));
        assert_eq!(parsed.album.year, Some(2000));
        assert_eq!(
            parsed.album.cover.as_deref(),
            Some("https://yt3.googleusercontent.com/wp544")
        );
        assert_eq!(parsed.tracks.len(), 2);
        assert_eq!(
            parsed.tracks[0].track_ref,
            TrackRef::YouTube("1gxZIL4zpIQ".into())
        );
        assert_eq!(parsed.tracks[0].title, "Back to School (Mini Maggit)");
        assert_eq!(parsed.tracks[0].artist.as_deref(), Some("Deftones"));
        assert_eq!(parsed.tracks[0].album.as_deref(), Some("White Pony"));
        assert_eq!(parsed.tracks[0].track_number, Some(1));
        assert_eq!(parsed.tracks[0].duration, Some(Duration::from_secs(238)));
        assert_eq!(
            parsed.tracks[0].cover.as_deref(),
            Some("https://yt3.googleusercontent.com/wp544")
        );
        assert_eq!(parsed.tracks[1].track_number, Some(2));
        assert_eq!(parsed.tracks[1].duration, Some(Duration::from_secs(190)));
    }

    #[test]
    fn parses_innertube_artist_page_with_shelves_and_more_refs() {
        let page = parse_innertube_artist_page_json(
            "UCXQtyZ6gWbOYR5B8Sc2sr3g",
            INNERTUBE_ARTIST_PAGE_FIXTURE,
        )
        .unwrap();
        assert_eq!(page.artist.id, "ytm:UCXQtyZ6gWbOYR5B8Sc2sr3g");
        assert_eq!(page.artist.name, "Deftones");
        assert_eq!(
            page.artist.subtitle.as_deref(),
            Some("21.4M monthly audience")
        );
        assert_eq!(page.top_songs.len(), 1);
        assert_eq!(page.top_songs[0].title, "Change (In the House of Flies)");
        assert_eq!(page.top_songs[0].artist.as_deref(), Some("Deftones"));
        assert_eq!(page.top_songs[0].album.as_deref(), Some("White Pony"));
        assert_eq!(
            page.more_songs,
            Some(ArtistMoreRef {
                browse_id: "VLOLAK5uy_top".into(),
                params: Some("ggMCCAI%3D".into()),
            })
        );
        assert_eq!(page.albums.len(), 1);
        assert_eq!(page.albums[0].id, "ytm:MPREb_OsY0osplAus");
        assert_eq!(page.albums[0].title, "Ohms");
        assert_eq!(page.albums[0].artist.as_deref(), Some("Deftones"));
        assert_eq!(page.albums[0].year, Some(2020));
        assert_eq!(
            page.more_albums,
            Some(ArtistMoreRef {
                browse_id: "MPADUCXQty".into(),
                params: Some("albums_p".into()),
            })
        );
        assert_eq!(page.singles.len(), 1);
        assert_eq!(page.singles[0].title, "Genesis");
        assert_eq!(page.singles[0].year, Some(2020));
        assert_eq!(
            page.more_singles,
            Some(ArtistMoreRef {
                browse_id: "MPADUCXQty".into(),
                params: Some("singles_p".into()),
            })
        );
    }

    #[test]
    fn missing_binary_returns_io_error() {
        let catalog = Catalog {
            binary: "definitely-nonexistent-ytdlp-bin".into(),
            timeout: Duration::from_secs(5),
        };
        assert!(matches!(
            catalog.fetch_ytm_album_ytdlp("MPREb_tdKpHxZ4C9Z"),
            Err(crate::Error::Io(_))
        ));
    }

    #[test]
    fn a_failed_source_is_an_error_only_without_other_results() {
        let offline = || Err(crate::Error::Media("Failed to resolve host".into()));
        let track = TrackInfo::new(TrackRef::YouTube("dQw4w9WgXcQ".into()), "Song");
        let search = |ytm, soundcloud| combine_sources("song", Vec::new(), ytm, soundcloud, 10);

        assert!(search(offline(), offline()).is_err());
        assert!(search(offline(), Ok(Vec::new())).is_err());
        assert_eq!(search(Ok(Vec::new()), Ok(Vec::new())).unwrap(), []);
        assert_eq!(search(Ok(vec![track.clone()]), offline()).unwrap(), [track]);
    }
}
