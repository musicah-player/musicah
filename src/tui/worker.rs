//! Background workers for the TUI.
//!
//! All blocking operations (yt-dlp searches, album fetches, stream URL
//! resolution, pre-resolution of the next queued track, expired-stream renewal,
//! local folder scans, and playlist imports) run off the UI thread so the
//! interface stays responsive at all times.
//!
//! Four threads run the same code on separate queues, so that slow work never
//! delays what the user is waiting for:
//! - **playback**: play a track, renew an expired stream;
//! - **browsing**: searches, albums, artists, track details;
//! - **preload**: resolve the next track in advance;
//! - **library**: folder scans and playlist imports.
//!
//! They share the cache of resolved stream URLs; its lock is never held while
//! yt-dlp runs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::catalog::{AlbumWithTracks, ArtistMoreRef, ArtistPage, ArtistSummary, Catalog};
use crate::config::DefaultSearchSource;
use crate::import::{self, PlaylistEntry};
use crate::library::{AlbumInfo, Library};
use crate::logging;
use crate::source::StreamRefresh;
use crate::source::scan;
use crate::source::tags;
use crate::source::ytdlp::{
    ResolvedTrack, YtDlp, is_retryable_stream_error, stream_retry_backoff,
    use_fallback_format_for_attempt,
};
use crate::track_details::{self, TrackDetails};
use crate::types::{HttpStream, MediaInput, MediaRequest, TrackInfo, TrackRef};

use super::state::{ArtistSection, SearchMode};

/// Safety margin before an online URL's `expire=` timestamp (seconds).
const EXPIRY_MARGIN_SECS: u64 = 60;

/// Requests sent from the TUI loop to the background worker.
pub enum Job {
    ResolveAndPlay {
        generation: u64,
        track: TrackInfo,
        /// Local file downloaded for an online track: if still present on disk,
        /// play it directly without calling `yt-dlp` while preserving the
        /// track's reference for queue matching and stats.
        local_override: Option<PathBuf>,
        /// Evict and bypass any cached stream URL before resolving (used on retries).
        force_refresh: bool,
        /// Prefer the fallback format selector (e.g. AAC 140 on YouTube) when
        /// previous attempts failed to start.
        use_fallback_format: bool,
    },
    /// Resolves the next queued track and answers with
    /// [`JobResult::PreResolved`] (for local files too), so the engine can
    /// preload it.
    PreResolve {
        track: TrackInfo,
        local_override: Option<PathBuf>,
    },
    RefreshExpired {
        generation: u64,
        track_ref: TrackRef,
        refresh: StreamRefresh,
        max_attempts: u32,
    },
    SearchBest {
        query: String,
        local_tracks: Vec<TrackInfo>,
    },
    SearchSongs {
        query: String,
        mode: SearchMode,
    },
    SearchAlbums {
        query: String,
    },
    FetchAlbum {
        browse_id: String,
    },
    SearchArtists {
        query: String,
    },
    FetchArtist {
        browse_id: String,
    },
    /// Expands a truncated artist shelf ("Show all").
    FetchArtistMore {
        artist_id: String,
        artist_name: String,
        section: ArtistSection,
        more: ArtistMoreRef,
    },
    /// Fetches an album tracklist only to enqueue or shuffle-play it (`a` / `A` / `Z`).
    FetchAlbumForQueue {
        album: AlbumInfo,
        play_next: bool,
        shuffle_play: bool,
    },
    /// "Go to artist": resolves an artist name to its YouTube Music page.
    GoToArtist {
        name: String,
    },
    /// "Go to album": resolves an album title (+ artist) to its tracklist.
    GoToAlbum {
        title: String,
        artist: Option<String>,
    },
    FetchTrackDetails {
        track_ref: TrackRef,
    },
    ScanLocal {
        dir: PathBuf,
    },
    ImportPlaylist {
        path: PathBuf,
        default_source: DefaultSearchSource,
    },
    Shutdown,
}

/// Results sent back from the background worker to the TUI loop.
pub enum JobResult {
    Resolved {
        generation: u64,
        request: Box<MediaRequest>,
    },
    ResolveError {
        generation: u64,
        message: String,
    },
    Refreshed(Result<(), String>),
    /// The next queued track, ready to be preloaded by the engine.
    PreResolved {
        request: Box<MediaRequest>,
    },
    SongsFound {
        mode: SearchMode,
        query: String,
        tracks: Vec<TrackInfo>,
    },
    AlbumListFound {
        query: String,
        albums: Vec<AlbumInfo>,
    },
    AlbumFetched(AlbumWithTracks),
    ArtistListFound {
        query: String,
        artists: Vec<ArtistSummary>,
    },
    ArtistFetched(Box<ArtistPage>),
    ArtistMoreFetched {
        artist_id: String,
        section: ArtistSection,
        more: Result<ArtistMore, String>,
    },
    AlbumForQueue {
        full: AlbumWithTracks,
        play_next: bool,
        shuffle_play: bool,
    },
    /// A "go to" lookup found nothing (shown as a localized toast).
    NotFound(NotFoundKind),
    TrackDetailsFetched {
        track_ref: TrackRef,
        details: Result<TrackDetails, String>,
    },
    LocalScanned {
        tracks: usize,
        errors: usize,
    },
    PlaylistImported {
        id: i64,
        name: String,
        tracks: usize,
        skipped: usize,
    },
    Error(String),
}

impl JobResult {
    /// Whether it is only of use to who is still waiting for it.
    pub fn is_wanted_only_by_user(&self) -> bool {
        matches!(
            self,
            JobResult::SongsFound { .. }
                | JobResult::AlbumListFound { .. }
                | JobResult::AlbumFetched(_)
                | JobResult::ArtistListFound { .. }
                | JobResult::ArtistFetched(_)
                | JobResult::NotFound(_)
                | JobResult::Error(_)
                | JobResult::AlbumForQueue { shuffle_play: true, .. }
        )
    }
}

/// A job and the activity on screen it belongs to (0 for none).
struct Request {
    activity: u64,
    job: Job,
}

/// The result of a job, with the activity it completes.
pub struct Reply {
    pub activity: u64,
    pub result: JobResult,
}

/// Sends back the results of one job.
struct Replies<'a> {
    tx: &'a Sender<Reply>,
    activity: u64,
}

impl Replies<'_> {
    /// Nobody listens any more while the program closes: not an error.
    fn send(&self, result: JobResult) {
        let _ = self.tx.send(Reply { activity: self.activity, result });
    }
}

/// Expanded contents of an artist shelf.
#[derive(Debug)]
pub enum ArtistMore {
    Songs(Vec<TrackInfo>),
    Albums(Vec<AlbumInfo>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotFoundKind {
    Artist,
    Album,
}

/// Resolved stream URLs shared by the worker threads.
type Cache = Arc<Mutex<HashMap<TrackRef, ResolvedTrack>>>;
/// Cached extended track details shared by the worker threads.
type DetailsCache = Arc<Mutex<HashMap<TrackRef, TrackDetails>>>;

/// Handle to the TUI worker threads.
pub struct Worker {
    playback: Sender<Request>,
    browsing: Sender<Request>,
    preload: Sender<Request>,
    library: Sender<Request>,
    rx: Receiver<Reply>,
    cache: Cache,
    latest_play_generation: Arc<AtomicU64>,
    threads: Vec<JoinHandle<()>>,
}

impl Worker {
    /// `library_path` is the database that scans and imports write to.
    pub fn spawn(library_path: &Path) -> Self {
        let (res_tx, res_rx) = mpsc::channel();
        let cache: Cache = Arc::default();
        let details_cache: DetailsCache = Arc::default();
        let latest_play_generation = Arc::new(AtomicU64::new(0));
        let mut threads = Vec::new();
        let mut queue = |name: &str| {
            let (job_tx, job_rx) = mpsc::channel();
            let (library_path, res_tx, cache, details_cache, latest_gen) = (
                library_path.to_path_buf(),
                res_tx.clone(),
                cache.clone(),
                details_cache.clone(),
                latest_play_generation.clone(),
            );
            let thread = thread::Builder::new()
                .name(name.into())
                .spawn(move || run_worker(library_path, job_rx, res_tx, cache, details_cache, latest_gen))
                .expect("spawn tui worker");
            threads.push(thread);
            job_tx
        };
        let playback = queue("musicah-playback");
        let browsing = queue("musicah-browsing");
        let preload = queue("musicah-preload");
        let library = queue("musicah-library");
        Self {
            playback,
            browsing,
            preload,
            library,
            rx: res_rx,
            cache,
            latest_play_generation,
            threads,
        }
    }

    /// Updates the current play generation so queued stale `ResolveAndPlay`
    /// jobs are skipped immediately without invoking `yt-dlp`.
    pub fn set_play_generation(&self, generation: u64) {
        self.latest_play_generation
            .store(generation, Ordering::Release);
    }

    /// Evicts any cached stream URL for `track_ref` (e.g. after an open or
    /// preload failure reported HTTP 403 / expired URL).
    pub fn invalidate_cache(&self, track_ref: &TrackRef) {
        lock(&self.cache).remove(track_ref);
    }

    /// Sends a job that is not announced on screen.
    pub fn send(&self, job: Job) {
        self.send_for(0, job);
    }

    /// Sends the job of an activity to the queue it belongs to (see the
    /// module docs).
    pub fn send_for(&self, activity: u64, job: Job) {
        let queue = match &job {
            Job::ResolveAndPlay { .. } | Job::RefreshExpired { .. } => &self.playback,
            Job::SearchBest { .. }
            | Job::SearchSongs { .. }
            | Job::SearchAlbums { .. }
            | Job::FetchAlbum { .. }
            | Job::SearchArtists { .. }
            | Job::FetchArtist { .. }
            | Job::FetchArtistMore { .. }
            | Job::FetchAlbumForQueue { .. }
            | Job::GoToArtist { .. }
            | Job::GoToAlbum { .. }
            | Job::FetchTrackDetails { .. } => &self.browsing,
            Job::PreResolve { .. } => &self.preload,
            Job::ScanLocal { .. } | Job::ImportPlaylist { .. } => &self.library,
            Job::Shutdown => {
                for queue in [&self.playback, &self.browsing, &self.preload] {
                    let _ = queue.send(Request { activity, job: Job::Shutdown });
                }
                &self.library
            }
        };
        let _ = queue.send(Request { activity, job });
    }

    pub fn try_recv(&self) -> Option<Reply> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.send(Job::Shutdown);
        // Do not block exit indefinitely if yt-dlp is currently running.
        self.threads.clear();
    }
}

fn run_worker(
    library_path: PathBuf,
    rx: Receiver<Request>,
    replies: Sender<Reply>,
    cache: Cache,
    details_cache: DetailsCache,
    latest_play_generation: Arc<AtomicU64>,
) {
    let ytdlp = YtDlp::default();
    let catalog = Catalog::default();

    while let Ok(Request { activity, job }) = rx.recv() {
        let tx = Replies { tx: &replies, activity };
        match job {
            Job::Shutdown => break,
            Job::ResolveAndPlay {
                generation,
                track,
                local_override,
                force_refresh,
                use_fallback_format,
            } => {
                if latest_play_generation.load(Ordering::Acquire) != generation {
                    continue;
                }
                match resolve_for_play(
                    &track,
                    local_override.as_deref(),
                    force_refresh,
                    use_fallback_format,
                    &ytdlp,
                    &cache,
                ) {
                    Ok(request) => {
                        tx.send(JobResult::Resolved {
                            generation,
                            request: Box::new(request),
                        });
                    }
                    Err(err) => {
                        logging::warn("worker", &format!("resolve failed: {err}"));
                        tx.send(JobResult::ResolveError {
                            generation,
                            message: err,
                        });
                    }
                }
            }
            Job::PreResolve {
                track,
                local_override,
            } => match resolve_for_play(
                &track,
                local_override.as_deref(),
                false,
                false,
                &ytdlp,
                &cache,
            ) {
                Ok(request) => {
                    tx.send(JobResult::PreResolved {
                        request: Box::new(request),
                    });
                }
                Err(err) => logging::warn("worker", &format!("pre-resolve failed: {err}")),
            },
            Job::RefreshExpired {
                generation,
                track_ref,
                refresh,
                max_attempts,
            } => {
                let attempts = max_attempts.max(1);
                let mut result = Err("stream refresh failed".to_string());
                for attempt in 1..=attempts {
                    if latest_play_generation.load(Ordering::Acquire) != generation {
                        result = Err("cancelled".to_string());
                        break;
                    }
                    if attempt > 1 {
                        thread::sleep(stream_retry_backoff(attempt));
                        if latest_play_generation.load(Ordering::Acquire) != generation {
                            result = Err("cancelled".to_string());
                            break;
                        }
                    }
                    lock(&cache).remove(&track_ref);
                    let fallback = use_fallback_format_for_attempt(attempt, attempts);
                    match ytdlp.resolve_with_fallback(&track_ref, fallback) {
                        Ok(resolved) => {
                            // Only progressive HTTP streams can expire mid-track
                            // (HLS is downloaded whole when opened).
                            let stream = match &resolved.input {
                                MediaInput::Http(s) => Some(s.clone()),
                                MediaInput::Hls(_) | MediaInput::File(_) => None,
                            };
                            lock(&cache).insert(track_ref.clone(), resolved);
                            if let Some(s) = stream {
                                refresh.refresh(s);
                                result = Ok(());
                                break;
                            }
                            result = Err(
                                "the renewed stream is not a progressive HTTP stream".into(),
                            );
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            logging::warn(
                                "worker",
                                &format!("refresh attempt {attempt}/{attempts} failed: {msg}"),
                            );
                            let retryable = is_retryable_stream_error(&msg);
                            result = Err(msg);
                            if !retryable {
                                break;
                            }
                        }
                    }
                }
                if let Err(reason) = &result {
                    refresh.give_up(reason.as_str());
                }
                if latest_play_generation.load(Ordering::Acquire) == generation {
                    tx.send(JobResult::Refreshed(result));
                }
            }
            Job::SearchBest {
                query,
                local_tracks,
            } => match catalog.search_best(&query, &local_tracks, 25) {
                Ok(tracks) => {
                    tx.send(JobResult::SongsFound {
                        mode: SearchMode::BestAll,
                        query,
                        tracks,
                    });
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("search failed: {err}")));
                }
            },
            Job::SearchSongs { query, mode } => {
                let source = match mode {
                    SearchMode::YouTubeMusicSongs => DefaultSearchSource::YouTubeMusic,
                    SearchMode::YouTube => DefaultSearchSource::YouTube,
                    SearchMode::SoundCloud => DefaultSearchSource::SoundCloud,
                    SearchMode::BestAll
                    | SearchMode::YouTubeMusicAlbums
                    | SearchMode::YouTubeMusicArtists
                    | SearchMode::Library => {
                        continue;
                    }
                };
                match catalog.search_songs(source, &query, 20) {
                    Ok(tracks) => {
                        tx.send(JobResult::SongsFound { mode, query, tracks });
                    }
                    Err(err) => {
                        tx.send(JobResult::Error(format!("search failed: {err}")));
                    }
                }
            }
            Job::SearchAlbums { query } => match catalog.search_ytm_albums_fast(&query, 12) {
                Ok(albums) => {
                    tx.send(JobResult::AlbumListFound { query, albums });
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("album search failed: {err}")));
                }
            },
            Job::FetchAlbum { browse_id } => match catalog.fetch_ytm_album(&browse_id) {
                Ok(album) => {
                    tx.send(JobResult::AlbumFetched(album));
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("album fetch failed: {err}")));
                }
            },
            Job::SearchArtists { query } => match catalog.search_ytm_artists(&query, 20) {
                Ok(artists) => {
                    tx.send(JobResult::ArtistListFound { query, artists });
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("artist search failed: {err}")));
                }
            },
            Job::FetchArtist { browse_id } => match catalog.fetch_ytm_artist(&browse_id) {
                Ok(page) => {
                    tx.send(JobResult::ArtistFetched(Box::new(page)));
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("artist fetch failed: {err}")));
                }
            },
            Job::FetchArtistMore {
                artist_id,
                artist_name,
                section,
                more,
            } => {
                let fallback = Some(artist_name.as_str());
                let more = match section {
                    ArtistSection::TopSongs => catalog
                        .fetch_ytm_artist_more_songs(&more, fallback)
                        .map(ArtistMore::Songs),
                    ArtistSection::Albums | ArtistSection::Singles => catalog
                        .fetch_ytm_artist_more_albums(&more, fallback)
                        .map(ArtistMore::Albums),
                };
                let more = more.map_err(|err| format!("artist expand failed: {err}"));
                tx.send(JobResult::ArtistMoreFetched { artist_id, section, more });
            }
            Job::FetchAlbumForQueue {
                album,
                play_next,
                shuffle_play,
            } => match catalog.fetch_ytm_album(&album.id) {
                Ok(mut full) => {
                    full.album.saved = album.saved;
                    tx.send(JobResult::AlbumForQueue {
                        full,
                        play_next,
                        shuffle_play,
                    });
                }
                Err(err) => {
                    tx.send(JobResult::Error(format!("album fetch failed: {err}")));
                }
            },
            Job::GoToArtist { name } => {
                let mut failure = None;
                let found = artist_search_queries(&name).into_iter().find_map(|q| {
                    let artists = catalog.search_ytm_artists(&q, 8);
                    let artists = artists.map_err(|err| failure = Some(err)).ok()?;
                    pick_artist(&artists, &name).cloned()
                });
                tx.send(match found {
                    None if let Some(err) = failure => {
                        JobResult::Error(format!("artist search failed: {err}"))
                    }
                    None => JobResult::NotFound(NotFoundKind::Artist),
                    Some(artist) => match catalog.fetch_ytm_artist(&artist.id) {
                        Ok(page) => JobResult::ArtistFetched(Box::new(page)),
                        Err(err) => JobResult::Error(format!("artist fetch failed: {err}")),
                    },
                });
            }
            Job::GoToAlbum { title, artist } => {
                let query = match &artist {
                    Some(a) => format!("{title} {a}"),
                    None => title.clone(),
                };
                let found = catalog
                    .search_ytm_albums_fast(&query, 10)
                    .map(|albums| pick_album(&albums, &title, artist.as_deref()).cloned());
                tx.send(match found {
                    Err(err) => JobResult::Error(format!("album search failed: {err}")),
                    Ok(None) => JobResult::NotFound(NotFoundKind::Album),
                    Ok(Some(album)) => match catalog.fetch_ytm_album(&album.id) {
                        Ok(full) => JobResult::AlbumFetched(full),
                        Err(err) => JobResult::Error(format!("album fetch failed: {err}")),
                    },
                });
            }
            Job::FetchTrackDetails { track_ref } => {
                let cached = details_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&track_ref)
                    .cloned();
                let details = match cached {
                    Some(d) => Ok(d),
                    None => match track_details::fetch_details(&track_ref) {
                        Ok(d) => {
                            details_cache
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(track_ref.clone(), d.clone());
                            Ok(d)
                        }
                        Err(err) => Err(err.to_string()),
                    },
                };
                tx.send(JobResult::TrackDetailsFetched { track_ref, details });
            }
            Job::ScanLocal { dir } => {
                let scanned = scan::scan_dir(&dir).and_then(|report| {
                    Library::open(&library_path)?.record_scan(&report.tracks, &report.untagged_refs)?;
                    Ok(report)
                });
                tx.send(match scanned {
                    Ok(report) => JobResult::LocalScanned {
                        tracks: report.tracks.len(),
                        errors: report.errors.len(),
                    },
                    Err(err) => JobResult::Error(format!("scan failed: {err}")),
                });
            }
            Job::ImportPlaylist {
                path,
                default_source,
            } => {
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Imported".to_string());
                let imported = import::parse_playlist_file(&path).and_then(|entries| {
                    let ImportedTracks { tracks, untagged, skipped } =
                        resolve_import_entries(entries, |query| catalog.search_songs(default_source, query, 1))?;
                    let id = Library::open(&library_path)?.import_playlist(&name, &tracks, &untagged)?;
                    Ok((id, tracks.len(), skipped))
                });
                tx.send(match imported {
                    Ok((id, tracks, skipped)) => {
                        JobResult::PlaylistImported { id, name, tracks, skipped }
                    }
                    Err(err) => JobResult::Error(format!("playlist import failed: {err}")),
                });
            }
        }
    }
}

/// Normalizes a name for loose comparison (case, punctuation, spacing).
fn norm_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Splits a credit line such as `"A, B & C feat. D"` into individual names,
/// the full string first.
fn artist_candidates(credit: &str) -> Vec<String> {
    let mut out = vec![credit.trim().to_string()];
    let mut rest = credit.to_string();
    for sep in [" feat. ", " ft. ", " featuring ", " x ", " & ", ", ", " and ", " e "] {
        rest = rest.replace(sep, "\u{1f}");
    }
    for part in rest.split('\u{1f}') {
        let part = part.trim();
        if !part.is_empty() && !out.iter().any(|o| o == part) {
            out.push(part.to_string());
        }
    }
    out
}

/// Queries to try, in order, when resolving an artist credit: the whole
/// credit, then its first named artist.
fn artist_search_queries(credit: &str) -> Vec<String> {
    let cands = artist_candidates(credit);
    let mut out = vec![cands[0].clone()];
    if let Some(first) = cands.get(1)
        && first != &cands[0]
    {
        out.push(first.clone());
    }
    out
}

/// Chooses the artist matching a track credit: an exact (normalized) match on
/// the whole credit or on one of its names wins, otherwise the top result.
pub(super) fn pick_artist<'a>(artists: &'a [ArtistSummary], credit: &str) -> Option<&'a ArtistSummary> {
    let wanted: Vec<String> = artist_candidates(credit).iter().map(|c| norm_name(c)).collect();
    wanted
        .iter()
        .find_map(|w| artists.iter().find(|a| norm_name(&a.name) == *w))
        .or_else(|| artists.first())
}

/// Chooses the album matching a track's album title (and artist when known).
/// Requires a title match so "go to album" never opens an unrelated record.
pub(super) fn pick_album<'a>(
    albums: &'a [AlbumInfo],
    title: &str,
    artist: Option<&str>,
) -> Option<&'a AlbumInfo> {
    let want_title = norm_name(title);
    let want_artists: Vec<String> = artist
        .map(|a| artist_candidates(a).iter().map(|c| norm_name(c)).collect())
        .unwrap_or_default();
    let title_matches: Vec<&AlbumInfo> = albums
        .iter()
        .filter(|a| norm_name(&a.title) == want_title)
        .collect();
    title_matches
        .iter()
        .find(|a| {
            a.artist.as_deref().is_some_and(|al| {
                let al = norm_name(al);
                want_artists.iter().any(|w| al.contains(w.as_str()) || w.contains(al.as_str()))
            })
        })
        .or_else(|| title_matches.first())
        .copied()
}

fn lock(cache: &Cache) -> std::sync::MutexGuard<'_, HashMap<TrackRef, ResolvedTrack>> {
    cache.lock().unwrap_or_else(|e| e.into_inner())
}

fn resolve_for_play(
    track: &TrackInfo,
    local_override: Option<&std::path::Path>,
    force_refresh: bool,
    use_fallback_format: bool,
    ytdlp: &YtDlp,
    cache: &Cache,
) -> Result<MediaRequest, String> {
    if let Some(local_path) = local_override
        && local_path.is_file()
    {
        let mut info = track.clone();
        if let Ok(local_tags) = tags::read_local_detailed(local_path) {
            if info.duration.is_none() {
                info.duration = local_tags.info.duration;
            }
            if info.gain.track_lufs.is_none() && local_tags.info.gain.track_lufs.is_some() {
                info.gain = local_tags.info.gain;
            }
        }
        return Ok(MediaRequest {
            info,
            input: MediaInput::File(local_path.to_path_buf()),
        });
    }

    match &track.track_ref {
        TrackRef::Local(path) => {
            let info = match tags::read_local_detailed(path) {
                Ok(local_tags) => merge_local_track_info(track, &local_tags.info, local_tags.has_title_tag),
                Err(_) => track.clone(),
            };
            Ok(MediaRequest {
                info,
                input: MediaInput::File(path.clone()),
            })
        }
        TrackRef::Http(url) => Ok(MediaRequest {
            info: track.clone(),
            input: MediaInput::Http(HttpStream {
                url: url.clone(),
                headers: Vec::new(),
                content_length: None,
                container_hint: None,
                expires_at: None,
            }),
        }),
        TrackRef::YouTube(_) | TrackRef::SoundCloud(_) => {
            let cached = if force_refresh {
                lock(cache).remove(&track.track_ref);
                None
            } else {
                let cache = lock(cache);
                is_cached_fresh(&cache, &track.track_ref)
                    .then(|| cache.get(&track.track_ref).cloned())
                    .flatten()
            };
            let resolved = match cached {
                Some(resolved) => resolved,
                None => {
                    // The lock is not held while yt-dlp runs.
                    let fresh = ytdlp
                        .resolve_with_fallback(&track.track_ref, use_fallback_format)
                        .map_err(|e| e.to_string())?;
                    lock(cache).insert(track.track_ref.clone(), fresh.clone());
                    fresh
                }
            };
            let mut info = merge_track_info(track, &resolved.info);
            if info.gain.track_lufs.is_none() {
                info.gain = track.gain;
            }
            Ok(MediaRequest {
                info,
                input: resolved.input,
            })
        }
    }
}

/// Merges freshly read local file tags with the DB row so downloaded files
/// without embedded container tags (e.g. `.webm`) keep their clean title,
/// artist, album, duration, cover and loudness.
fn merge_local_track_info(
    stored: &TrackInfo,
    scanned: &TrackInfo,
    has_title_tag: bool,
) -> TrackInfo {
    let title = if has_title_tag && !scanned.title.is_empty() {
        scanned.title.clone()
    } else if !stored.title.is_empty() {
        stored.title.clone()
    } else {
        scanned.title.clone()
    };
    let gain = if scanned.gain.track_lufs.is_some() {
        scanned.gain
    } else {
        stored.gain
    };
    TrackInfo {
        track_ref: stored.track_ref.clone(),
        title,
        artist: scanned.artist.clone().or_else(|| stored.artist.clone()),
        album: scanned.album.clone().or_else(|| stored.album.clone()),
        track_number: scanned.track_number.or(stored.track_number),
        duration: scanned.duration.or(stored.duration),
        cover: scanned.cover.clone().or_else(|| stored.cover.clone()),
        gain,
    }
}

fn merge_track_info(existing: &TrackInfo, resolved: &TrackInfo) -> TrackInfo {
    TrackInfo {
        track_ref: existing.track_ref.clone(),
        title: if existing.has_placeholder_title() {
            resolved.title.clone()
        } else {
            existing.title.clone()
        },
        artist: existing.artist.clone().or_else(|| resolved.artist.clone()),
        album: existing.album.clone().or_else(|| resolved.album.clone()),
        track_number: existing.track_number.or(resolved.track_number),
        duration: existing.duration.or(resolved.duration),
        cover: existing.cover.clone().or_else(|| resolved.cover.clone()),
        gain: existing.gain,
    }
}

fn is_cached_fresh(cache: &HashMap<TrackRef, ResolvedTrack>, track_ref: &TrackRef) -> bool {
    let Some(resolved) = cache.get(track_ref) else {
        return false;
    };
    let expires_at = match &resolved.input {
        MediaInput::Http(s) | MediaInput::Hls(s) => s.expires_at,
        MediaInput::File(_) => None,
    };
    let Some(exp) = expires_at else {
        // Without an explicit `expire=` timestamp, do not assume the URL stays
        // valid across plays (both SoundCloud HLS and un-timestamped URLs can
        // expire quickly).
        return false;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    now.saturating_add(EXPIRY_MARGIN_SECS) < exp
}

#[derive(Debug, Default)]
struct ImportedTracks {
    tracks: Vec<TrackInfo>,
    /// Tracks named after their file.
    untagged: HashSet<TrackRef>,
    skipped: usize,
}

/// Finds the tracks of a playlist file. Fails if there are none at all.
fn resolve_import_entries(
    entries: Vec<PlaylistEntry>,
    search: impl Fn(&str) -> crate::Result<Vec<TrackInfo>>,
) -> crate::Result<ImportedTracks> {
    let mut found = ImportedTracks::default();
    let mut failure = None;

    for entry in entries {
        match entry {
            PlaylistEntry::LocalPath { path, title_hint } => {
                if let Ok(tags) = tags::read_local_detailed(&path) {
                    if !tags.has_title_tag {
                        found.untagged.insert(tags.info.track_ref.clone());
                    }
                    found.tracks.push(tags.info);
                } else if path.is_file() {
                    let title = title_hint.unwrap_or_else(|| {
                        path.file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string())
                    });
                    let info = TrackInfo::new(TrackRef::Local(path), title);
                    found.untagged.insert(info.track_ref.clone());
                    found.tracks.push(info);
                } else {
                    found.skipped += 1;
                }
            }
            PlaylistEntry::DirectRef {
                track_ref,
                title_hint,
            } => {
                let title = title_hint.unwrap_or_else(|| track_ref.placeholder_title());
                found.tracks.push(TrackInfo::new(track_ref, title));
            }
            PlaylistEntry::SearchQuery { query, artist, title } => {
                let results = search(&query).unwrap_or_else(|err| {
                    failure = Some(err);
                    Vec::new()
                });
                match results.into_iter().next() {
                    Some(mut info) => {
                        if info.artist.is_none() {
                            info.artist = artist;
                        }
                        if info.title.is_empty()
                            && let Some(t) = title
                        {
                            info.title = t;
                        }
                        found.tracks.push(info);
                    }
                    None => found.skipped += 1,
                }
            }
        }
    }

    if found.tracks.is_empty() {
        return Err(failure.unwrap_or_else(|| crate::Error::Media("no tracks found".into())));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use crate::catalog::ArtistSummary as Artist;

    fn artist(id: &str, name: &str) -> Artist {
        Artist {
            id: format!("ytm:{id}"),
            name: name.into(),
            subtitle: None,
            cover: None,
        }
    }

    fn album(id: &str, title: &str, artist: &str) -> AlbumInfo {
        AlbumInfo {
            id: format!("ytm:{id}"),
            title: title.into(),
            artist: Some(artist.into()),
            year: None,
            cover: None,
            saved: false,
        }
    }

    #[test]
    fn pick_artist_prefers_exact_name_then_first_credited_artist() {
        let results = [artist("UC1", "Deftones Tribute"), artist("UC2", "Deftones")];
        assert_eq!(pick_artist(&results, "deftones").unwrap().id, "ytm:UC2");

        let results = [artist("UC3", "Someone Else"), artist("UC4", "Simon & Garfunkel")];
        assert_eq!(
            pick_artist(&results, "Simon & Garfunkel").unwrap().id,
            "ytm:UC4",
            "names containing '&' match as a whole"
        );

        let results = [artist("UC5", "Random"), artist("UC6", "Drake")];
        assert_eq!(pick_artist(&results, "Drake feat. Rihanna").unwrap().id, "ytm:UC6");

        let results = [artist("UC7", "Closest guess")];
        assert_eq!(pick_artist(&results, "Unknown").unwrap().id, "ytm:UC7");
        assert!(pick_artist(&[], "Anyone").is_none());
    }

    #[test]
    fn artist_search_queries_try_whole_credit_then_first_name() {
        assert_eq!(artist_search_queries("Drake"), ["Drake"]);
        assert_eq!(
            artist_search_queries("Drake, Rihanna & Future"),
            ["Drake, Rihanna & Future", "Drake"]
        );
    }

    #[test]
    fn pick_album_requires_title_match_and_prefers_artist() {
        let results = [
            album("MPREb_a", "White Pony", "Tribute Band"),
            album("MPREb_b", "White Pony (Deluxe)", "Deftones"),
            album("MPREb_c", "White Pony", "Deftones"),
        ];
        assert_eq!(
            pick_album(&results, "white pony", Some("Deftones")).unwrap().id,
            "ytm:MPREb_c"
        );
        assert_eq!(pick_album(&results, "White Pony", None).unwrap().id, "ytm:MPREb_a");
        assert!(pick_album(&results, "Diamond Eyes", Some("Deftones")).is_none());
    }

    use super::*;

    fn youtube_resolved(expires_at: Option<u64>) -> ResolvedTrack {
        let track_ref = TrackRef::YouTube("abc12345678".into());
        ResolvedTrack {
            info: TrackInfo::new(track_ref, "Song"),
            input: MediaInput::Http(HttpStream {
                url: "https://example.invalid/audio".into(),
                headers: Vec::new(),
                content_length: None,
                container_hint: Some("webm".into()),
                expires_at,
            }),
        }
    }

    #[test]
    fn cache_freshness_requires_future_explicit_expiry() {
        let track_ref = TrackRef::YouTube("abc12345678".into());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        let mut cache = HashMap::new();
        cache.insert(track_ref.clone(), youtube_resolved(None));
        assert!(!is_cached_fresh(&cache, &track_ref));

        cache.insert(track_ref.clone(), youtube_resolved(Some(now + 10)));
        assert!(!is_cached_fresh(&cache, &track_ref));

        cache.insert(
            track_ref.clone(),
            youtube_resolved(Some(now + EXPIRY_MARGIN_SECS + 120)),
        );
        assert!(is_cached_fresh(&cache, &track_ref));
    }

    #[test]
    fn importing_a_playlist_keeps_titles_and_reports_failures() {
        let dir = std::env::temp_dir().join(format!("musicah-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Deftones - Change [hzRltUL5].webm");
        std::fs::write(&file, [0x1a, 0x45, 0xdf, 0xa3]).unwrap();
        let library = Library::open_in_memory().unwrap();
        let entries = [PlaylistEntry::LocalPath { path: file, title_hint: None }];
        let found = resolve_import_entries(entries.to_vec(), |_| unreachable!()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let downloaded = TrackInfo::new(found.tracks[0].track_ref.clone(), "Change");
        library.upsert_track(&downloaded).unwrap();
        let id = library.import_playlist("Mix", &found.tracks, &found.untagged).unwrap();
        assert_eq!(library.list_playlist_tracks(id).unwrap()[0].info.title, "Change");

        let query = |query: &str| PlaylistEntry::SearchQuery { query: query.into(), artist: None, title: None };
        let offline = |_: &str| Err(crate::Error::Media("offline".into()));
        let err = resolve_import_entries(vec![query("a"), query("b")], offline).unwrap_err();
        assert!(err.to_string().contains("offline"));
        assert!(resolve_import_entries(vec![query("a")], |_| Ok(Vec::new())).is_err());
        let one = |query: &str| match query {
            "a" => Ok(vec![TrackInfo::new(TrackRef::YouTube("a".into()), "A")]),
            _ => Err(crate::Error::Media("offline".into())),
        };
        let found = resolve_import_entries(vec![query("a"), query("b")], one).unwrap();
        assert_eq!((found.tracks.len(), found.skipped), (1, 1));
    }
}
