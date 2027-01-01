//! Background work of the interface: everything that waits for the network or
//! the disk.
//!
//! Six threads run the same code on separate queues, so that slow work never
//! delays what the user is waiting for:
//! - **playback**: play a track, renew an expired stream;
//! - **browsing**: searches, albums, artists, track details;
//! - **soundcloud**: what it adds to a search of every source;
//! - **preload**: resolve the next track in advance;
//! - **ahead**: look up the track the user may be about to play;
//! - **library**: folder scans and playlist imports.
//!
//! They share the cache of resolved stream URLs; its lock is never held while
//! yt-dlp runs.

mod ahead;
mod jobs;
mod lookup;
mod resolve;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::catalog::{
    AlbumWithTracks, ArtistMoreRef, ArtistPage, ArtistSummary, Catalog, FoundSong, SharedSong,
};
use crate::config::SearchSource;
use crate::engine::Playing;
use crate::library::AlbumInfo;
use crate::source::StreamRefresh;
use crate::source::ytdlp::YtDlp;
use crate::track_details::TrackDetails;
use crate::tui::state::{ArtistSection, SearchMode};
use crate::types::{MediaRequest, SourceKind, TrackInfo, TrackRef};

use ahead::Ahead;
use jobs::JobRunner;
use resolve::{Streams, lock};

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
    /// Keeps the stream of a YouTube track at hand, in case it is played.
    LookAhead {
        track_ref: TrackRef,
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
    /// What SoundCloud adds to the results of [`Job::SearchBest`].
    SearchSoundCloudToo {
        /// Only the last one asked for is of any use.
        number: u64,
        query: String,
        found: Vec<TrackInfo>,
    },
    SearchSongs {
        query: String,
        mode: SearchMode,
    },
    /// A search is being typed.
    Connect,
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
    /// Looks here for a song of a playlist that is being imported.
    FindSong {
        playlist_id: i64,
        /// Of the song in the original playlist.
        position: i64,
        song: SharedSong,
    },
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
    LookAheadFailed {
        source: SourceKind,
        error: crate::Error,
    },
    /// The next queued track, ready to be preloaded by the engine.
    PreResolved {
        request: Box<MediaRequest>,
    },
    SongsFound {
        mode: SearchMode,
        query: String,
        tracks: Vec<TrackInfo>,
    },
    SoundCloudFound {
        number: u64,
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
        more: crate::Result<ArtistMore>,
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
    SongFound {
        playlist_id: i64,
        position: i64,
        answer: crate::Result<Option<FoundSong>>,
    },
    Failed(Failure, crate::Error),
}

/// What could not be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Search,
    Album,
    Artist,
    Scan,
    Import,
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
                | JobResult::Failed(..)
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
type Cache = Arc<Mutex<Streams>>;

/// Cached extended track details shared by the worker threads.
type DetailsCache = Arc<Mutex<HashMap<TrackRef, TrackDetails>>>;

/// Handle to the TUI worker threads.
pub struct Worker {
    playback: Sender<Request>,
    browsing: Sender<Request>,
    soundcloud: Sender<Request>,
    preload: Sender<Request>,
    ahead: Sender<Request>,
    library: Sender<Request>,
    imports: Sender<Request>,
    rx: Receiver<Reply>,
    cache: Cache,
    looking_ahead: Arc<Ahead>,
    latest_play_generation: Arc<AtomicU64>,
    latest_soundcloud_search: Arc<AtomicU64>,
}

impl Worker {
    /// `db_path` is the library that scans and imports write to.
    pub fn spawn(db_path: &Path) -> Self {
        let (res_tx, res_rx) = mpsc::channel();
        let cache: Cache = Arc::default();
        let details_cache: DetailsCache = Arc::default();
        let looking_ahead: Arc<Ahead> = Arc::default();
        let latest_play_generation = Arc::new(AtomicU64::new(0));
        let latest_soundcloud_search = Arc::new(AtomicU64::new(0));
        // Nobody waits for the threads, as yt-dlp may take long: they end once
        // the worker is gone and with it their queues.
        let queue = |name: &str| {
            let (job_tx, job_rx) = mpsc::channel();
            let replies = res_tx.clone();
            let runner = JobRunner {
                db_path: db_path.to_path_buf(),
                ytdlp: YtDlp::default(),
                catalog: Catalog::default(),
                cache: cache.clone(),
                details_cache: details_cache.clone(),
                ahead: looking_ahead.clone(),
                latest_play_generation: latest_play_generation.clone(),
                latest_soundcloud_search: latest_soundcloud_search.clone(),
            };
            thread::Builder::new()
                .name(name.into())
                .spawn(move || runner.run(&job_rx, &replies))
                .expect("spawn tui worker");
            job_tx
        };
        let playback = queue("musicah-playback");
        let browsing = queue("musicah-browsing");
        let soundcloud = queue("musicah-soundcloud");
        let preload = queue("musicah-preload");
        let ahead = queue("musicah-ahead");
        let library = queue("musicah-library");
        let imports = queue("musicah-imports");
        Self {
            playback,
            browsing,
            soundcloud,
            preload,
            ahead,
            library,
            imports,
            rx: res_rx,
            cache,
            looking_ahead,
            latest_play_generation,
            latest_soundcloud_search,
        }
    }

    /// Asks SoundCloud what it adds to `found`. Returns the number its answer
    /// will have; earlier searches still waiting are skipped.
    pub fn search_soundcloud_too(&self, query: String, found: Vec<TrackInfo>) -> u64 {
        let number = self.latest_soundcloud_search.fetch_add(1, Ordering::AcqRel) + 1;
        self.send(Job::SearchSoundCloudToo {
            number,
            query,
            found,
        });
        number
    }

    /// Updates the current play generation so queued stale `ResolveAndPlay`
    /// jobs are skipped immediately without invoking `yt-dlp`.
    pub fn set_play_generation(&self, generation: u64) {
        self.latest_play_generation
            .store(generation, Ordering::Release);
    }

    /// Forgets the stream URL and the audio of `track_ref`, after something
    /// went wrong with them.
    pub fn invalidate_cache(&self, track_ref: &TrackRef) {
        lock(&self.cache).forget(track_ref);
    }

    /// Another track plays: keeps its audio, to play it again.
    pub fn now_playing(&self, playing: &Playing) {
        lock(&self.cache).now_playing(&playing.info, playing.audio.clone());
    }

    /// The track that plays is this one, and is still being downloaded.
    pub fn is_arriving(&self, track_ref: &TrackRef) -> bool {
        lock(&self.cache).arriving(track_ref)
    }

    /// Looks up an online track in the background. Only the last one asked for
    /// counts.
    pub fn look_ahead(&self, track_ref: &TrackRef) {
        self.looking_ahead.want(track_ref);
        self.send(Job::LookAhead {
            track_ref: track_ref.clone(),
        });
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
            | Job::Connect
            | Job::SearchAlbums { .. }
            | Job::FetchAlbum { .. }
            | Job::SearchArtists { .. }
            | Job::FetchArtist { .. }
            | Job::FetchArtistMore { .. }
            | Job::FetchAlbumForQueue { .. }
            | Job::GoToArtist { .. }
            | Job::GoToAlbum { .. }
            | Job::FetchTrackDetails { .. } => &self.browsing,
            Job::SearchSoundCloudToo { .. } => &self.soundcloud,
            Job::PreResolve { .. } => &self.preload,
            Job::LookAhead { .. } => &self.ahead,
            Job::ScanLocal { .. } | Job::ImportPlaylist { .. } => &self.library,
            Job::FindSong { .. } => &self.imports,
        };
        let _ = queue.send(Request { activity, job });
    }

    pub fn try_recv(&self) -> Option<Reply> {
        self.rx.try_recv().ok()
    }
}

#[cfg(test)]
mod tests;
