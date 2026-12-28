//! Background work of the interface: everything that waits for the network or
//! the disk.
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

mod jobs;
mod lookup;
mod resolve;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::catalog::{AlbumWithTracks, ArtistMoreRef, ArtistPage, ArtistSummary};
use crate::config::SearchSource;
use crate::library::AlbumInfo;
use crate::source::StreamRefresh;
use crate::source::ytdlp::ResolvedTrack;
use crate::track_details::TrackDetails;
use crate::tui::state::{ArtistSection, SearchMode};
use crate::types::{MediaRequest, TrackInfo, TrackRef};

use jobs::run_worker;
use resolve::lock;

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
        default_source: SearchSource,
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
        error: crate::Error,
    },
    Refreshed(crate::Result<()>),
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
                | JobResult::AlbumForQueue {
                    shuffle_play: true,
                    ..
                }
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
                .spawn(move || {
                    run_worker(
                        library_path,
                        job_rx,
                        res_tx,
                        cache,
                        details_cache,
                        latest_gen,
                    )
                })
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
                    let _ = queue.send(Request {
                        activity,
                        job: Job::Shutdown,
                    });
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

#[cfg(test)]
mod tests;
