//! The terminal interface: library, playlists and search on the left, the
//! current list in the middle, queue and cover on the right.

pub mod downloader;
mod keys;
mod resume;
pub mod state;
pub mod ui;
mod views;
pub mod worker;

use std::io::{self, Stdout};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui_image::picker::Picker;

use crate::Error;
use crate::config::{
    Config, SessionState, default_config_path, default_data_dir, default_tools_dir,
};
use crate::covers::{CoverKey, CoverLoader, CoverSlot};
use crate::engine::output::CpalOutput;
use crate::engine::{Command, Engine, Event, PlaybackState};
use crate::i18n;
use crate::library::Library;
use crate::logging::{self, Level};
use crate::mpris::{MprisAction, MprisHandle, MprisSnapshot};
use crate::queue::{Queue, RepeatMode};
use crate::source::ytdlp::{stream_retry_backoff, use_fallback_format_for_attempt};
use crate::tools::{self, ToolEvent};
use crate::types::{TrackInfo, TrackRef};

use downloader::{DownloadEvent, Downloader};
use keys::{KeyCtx, handle_key};
use resume::QueueSaver;
use state::{
    ActivityKind, AlbumListKind, AlbumSummary, AppState, ArtistListKind, ArtistSection, MainView,
    Overlay, Pane, PreviewTarget, SearchMode, TrackListKind, TrackRow,
};
use ui::{CoverProtocols, MeterState};
use views::{
    refresh_library_views, refresh_local_files_view, reload_downloaded_refs, reload_playlists,
};
use worker::{ArtistMore, Job, JobResult, NotFoundKind, Reply, Worker};

const ACTIVE_TICK_RATE: Duration = Duration::from_millis(50);
const IDLE_TICK_RATE: Duration = Duration::from_millis(250);
const DEFAULT_TOAST_DURATION: Duration = Duration::from_secs(4);
const FAILURE_TOAST_DURATION: Duration = Duration::from_secs(8);
/// Unplayable tracks skipped in a row before giving up.
const MAX_SKIPPED_FAILURES: usize = 5;
const MID_STREAM_REFRESH_RESET: Duration = Duration::from_secs(30);
/// How often the playback position is saved while playing.
const POSITION_SAVE_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingStage {
    /// Worker is resolving the stream URL via `yt-dlp`.
    Resolving,
    /// `engine.load(...)` was sent; waiting for `Event::Loaded` or `Event::LoadFailed`.
    Loading,
    /// Waiting briefly before dispatching the next fresh resolve attempt.
    WaitingRetry { until: Instant },
}

#[derive(Clone, Debug)]
struct PendingPlay {
    generation: u64,
    track: TrackInfo,
    local_override: Option<PathBuf>,
    attempt: u32,
    max_attempts: u32,
    stage: PendingStage,
}

#[derive(Debug)]
enum FailureOutcome {
    ScheduledRetry {
        attempt: u32,
        max_attempts: u32,
        title: String,
        error: Error,
    },
    Exhausted {
        attempts: u32,
        title: String,
        error: Error,
    },
}

/// Coordinates track start attempts so online streams keep re-fetching a fresh
/// URL until playback actually starts (`Event::Loaded`), up to `max_attempts`.
#[derive(Debug)]
struct PlayControl {
    generation: u64,
    pending: Option<PendingPlay>,
    max_attempts: u32,
    /// Position to start the pending track from (resumed session).
    start_at: Option<Duration>,
    /// Tracks in a row that could not be played.
    failures: usize,
    /// The playing track met an error.
    broken: bool,
    /// Tracks in a row that ended because of an error.
    broken_in_a_row: usize,
}

impl PlayControl {
    fn new(max_attempts: u32) -> Self {
        Self {
            generation: 0,
            pending: None,
            max_attempts: max_attempts.max(1),
            start_at: None,
            failures: 0,
            broken: false,
            broken_in_a_row: 0,
        }
    }

    fn begin(&mut self, track: TrackInfo, local_override: Option<PathBuf>) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.start_at = None;
        let max_attempts = if is_retryable_online_track(&track, local_override.as_deref()) {
            self.max_attempts
        } else {
            1
        };
        self.pending = Some(PendingPlay {
            generation: self.generation,
            track,
            local_override,
            attempt: 1,
            max_attempts,
            stage: PendingStage::Resolving,
        });
        self.generation
    }

    fn cancel(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
        self.start_at = None;
        self.generation
    }

    /// Marks the currently pending play as handed to the engine when the
    /// resolved generation matches.
    fn on_resolved(&mut self, generation: u64) -> bool {
        let Some(p) = &mut self.pending else {
            return false;
        };
        if p.generation == generation
            && generation == self.generation
            && p.stage == PendingStage::Resolving
        {
            p.stage = PendingStage::Loading;
            true
        } else {
            false
        }
    }

    /// Handles `Event::Loaded`. Returns `false` if another track was chosen in
    /// the meantime.
    fn on_loaded(&mut self, generation: u64) -> bool {
        match &self.pending {
            Some(pending) if pending.generation != generation => false,
            _ => {
                self.pending = None;
                self.failures = 0;
                true
            }
        }
    }

    /// Records a resolve failure for `generation`. Returns `None` if the error
    /// belonged to an already-superseded attempt.
    fn on_resolve_error(
        &mut self,
        generation: u64,
        error: Error,
        now: Instant,
    ) -> Option<(TrackRef, FailureOutcome)> {
        let matches = self.pending.as_ref().is_some_and(|p| {
            p.generation == generation
                && generation == self.generation
                && p.stage == PendingStage::Resolving
        });
        if !matches {
            return None;
        }
        Some(self.fail_pending(error, now))
    }

    /// Records an `Event::LoadFailed` from the engine. Returns `None` if it
    /// belongs to a track that is no longer wanted.
    fn on_load_failed(
        &mut self,
        generation: u64,
        error: Error,
        now: Instant,
    ) -> Option<(TrackRef, FailureOutcome)> {
        let matches = self
            .pending
            .as_ref()
            .is_some_and(|p| p.generation == generation && p.stage == PendingStage::Loading);
        matches.then(|| self.fail_pending(error, now))
    }

    /// Whether the track that just ended is the last of many broken ones. With
    /// repeat on they would follow each other forever.
    fn nothing_plays(&mut self) -> bool {
        self.broken_in_a_row = if std::mem::take(&mut self.broken) {
            self.broken_in_a_row + 1
        } else {
            0
        };
        let nothing_plays = self.broken_in_a_row >= MAX_SKIPPED_FAILURES;
        if nothing_plays {
            self.broken_in_a_row = 0;
        }
        nothing_plays
    }

    /// What follows a track that played to its end. While another one is on
    /// its way the queue already points at it, and must not move again.
    fn after_end(&mut self, queue: &mut Queue) -> Option<TrackInfo> {
        if self.nothing_plays() || self.pending.is_some() {
            return None;
        }
        queue.advance_auto().cloned()
    }

    /// The engine moved on to the preloaded `track_ref` by itself: brings the
    /// queue in step with it.
    fn after_advance(&mut self, track_ref: &TrackRef, queue: &mut Queue) -> AfterAdvance {
        let nothing_plays = self.nothing_plays();
        if let Some(pending) = &self.pending {
            if pending.track.track_ref == *track_ref {
                self.pending = None;
            }
            return AfterAdvance::Continue;
        }
        if nothing_plays {
            return AfterAdvance::Stop;
        }
        match queue.advance_auto() {
            Some(expected) if expected.track_ref == *track_ref => AfterAdvance::Continue,
            // The queue changed after the preload: play what it says.
            Some(expected) => AfterAdvance::Play(Box::new(expected.clone())),
            None => AfterAdvance::Stop,
        }
    }

    fn fail_pending(&mut self, error: Error, now: Instant) -> (TrackRef, FailureOutcome) {
        let p = self.pending.as_mut().expect("checked pending");
        let track_ref = p.track.track_ref.clone();
        if p.attempt < p.max_attempts && error.is_retryable() {
            p.attempt += 1;
            let delay = stream_retry_backoff(p.attempt);
            p.stage = PendingStage::WaitingRetry { until: now + delay };
            let outcome = FailureOutcome::ScheduledRetry {
                attempt: p.attempt,
                max_attempts: p.max_attempts,
                title: p.track.title.clone(),
                error,
            };
            (track_ref, outcome)
        } else {
            let p = self.pending.take().expect("checked pending");
            let outcome = FailureOutcome::Exhausted {
                attempts: p.attempt,
                title: p.track.title,
                error,
            };
            (track_ref, outcome)
        }
    }

    /// If a retry backoff timer has elapsed, advances to `Resolving` and
    /// returns the next `Job::ResolveAndPlay` to dispatch along with display info.
    fn take_due_retry(&mut self, now: Instant) -> Option<(Job, u32, u32, String)> {
        let p = self.pending.as_mut()?;
        let PendingStage::WaitingRetry { until } = p.stage else {
            return None;
        };
        if now < until {
            return None;
        }
        p.stage = PendingStage::Resolving;
        let job = Job::ResolveAndPlay {
            generation: p.generation,
            track: p.track.clone(),
            local_override: p.local_override.clone(),
            force_refresh: true,
            use_fallback_format: use_fallback_format_for_attempt(p.attempt, p.max_attempts),
        };
        Some((job, p.attempt, p.max_attempts, p.track.title.clone()))
    }
}

#[derive(Debug, PartialEq)]
enum AfterAdvance {
    Continue,
    Play(Box<TrackInfo>),
    Stop,
}

fn is_retryable_online_track(track: &TrackInfo, local_override: Option<&std::path::Path>) -> bool {
    if local_override.is_some_and(std::path::Path::is_file) {
        return false;
    }
    matches!(
        track.track_ref,
        TrackRef::YouTube(_) | TrackRef::SoundCloud(_)
    )
}

/// Runs the terminal interface until the user quits.
pub fn run() -> ExitCode {
    let _ = logging::init_default(Level::Info);
    logging::info("tui", "starting musicah TUI");

    let (config, config_error) = Config::load_or_default(&default_config_path());
    if let Some(err) = &config_error {
        logging::warn("config", &format!("falling back to defaults: {err}"));
    }

    let db_path = default_data_dir().join("library.db");
    let library = match Library::open(&db_path) {
        Ok(lib) => lib,
        Err(err) => {
            eprintln!("error: cannot open library {}: {err}", db_path.display());
            return ExitCode::FAILURE;
        }
    };

    let session = SessionState::load_default();
    let initial_volume = session.as_ref().map_or(config.volume, |s| s.volume);
    let mut session_language_override = session.as_ref().and_then(|s| s.language);
    let initial_language = session_language_override.unwrap_or(config.language);

    let (engine, events) = Engine::spawn(Box::new(CpalOutput::on_device(
        config.audio_device.as_deref(),
    )));
    engine.send(Command::SetVolume(initial_volume));
    engine.send(Command::SetNormalization(config.normalization));

    tools::start(default_tools_dir(), config.update_tools);
    let worker = Worker::spawn(&db_path);
    let downloader = Downloader::spawn(config.music_dir.clone(), config.download_parallel);
    let mpris = MprisHandle::spawn();
    // Query terminal graphics capabilities (sixel on foot) before entering raw/alt screen.
    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    let covers = CoverLoader::spawn(picker);
    let mut cover_protocols = CoverProtocols {
        font_size: covers.font_size(),
        ..CoverProtocols::default()
    };

    let mut state = AppState::new(config.default_source, initial_language);
    state.music_dir = display_dir(&config.music_dir);
    let mut shuffle = false;
    if let Some(s) = session {
        shuffle = s.shuffle;
        state.queue.set_repeat(s.repeat);
        state.queue.set_shuffle(s.shuffle);
        state.view_sorts = s.view_sorts;
        state.show_meters = s.show_meters;
    }
    // The previous queue comes back paused; nothing is fetched until Space.
    let mut queue_saver = QueueSaver::new();
    state.resume = queue_saver.load(&mut state.queue, shuffle);
    state.queue_selected = state.queue.current_index().unwrap_or(0);
    let mut last_queue_save = Instant::now();
    let mut saved_shape = (state.queue.len(), state.queue.current_index());
    refresh_library_views(&library, &mut state);

    let mut term = match TerminalGuard::enter() {
        Ok(guard) => guard,
        Err(err) => {
            eprintln!("error: cannot initialize terminal: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut play_ctrl = PlayControl::new(config.stream_resolve_attempts);
    let mut active_ref: Option<TrackRef> = None;
    let mut consecutive_mid_refreshes: u32 = 0;
    let mut last_mid_refresh: Option<Instant> = None;
    let mut last_preview_key: Option<CoverKey> = None;
    let mut meters = MeterState::default();
    // Next track last sent for preloading (pre-resolve, then engine Preload).
    let mut preload_for: Option<TrackRef> = None;
    let mut toast_until: Option<Instant> = None;
    let mut last_download_error: Option<String> = None;

    if let Some(err) = config_error {
        let t = i18n::text(state.language);
        let reason = err.to_string();
        let reason = reason.lines().next().unwrap_or_default();
        let msg = format!("{}: {reason}", t.toast_config_ignored);
        set_toast_for(&mut state, &mut toast_until, msg, FAILURE_TOAST_DURATION);
    }

    while !state.should_quit {
        let t = i18n::text(state.language);

        // 1. Drain engine events.
        while let Ok(ev) = events.try_recv() {
            match ev {
                Event::Loaded { id, info, .. } => {
                    let _ = library.upsert_track(&info);
                    let _ = library.record_play(&info.track_ref);
                    active_ref = Some(info.track_ref.clone());
                    consecutive_mid_refreshes = 0;
                    last_mid_refresh = None;
                    cover_protocols.now_playing = None;
                    covers.request_track(CoverSlot::NowPlaying, (*info).clone());
                    if play_ctrl.on_loaded(id) {
                        state.starting_message = None;
                        if let Some(position) = play_ctrl.start_at.take() {
                            engine.send(Command::Seek(position));
                            engine.send(Command::Play);
                        }
                    }
                    // A load drops (or consumes) the engine's preload.
                    preload_for = None;
                }
                Event::Advanced { info, .. } => {
                    // The engine moved on to the preloaded track by itself
                    // (gapless when the format matches).
                    let _ = library.upsert_track(&info);
                    let _ = library.record_play(&info.track_ref);
                    active_ref = Some(info.track_ref.clone());
                    consecutive_mid_refreshes = 0;
                    last_mid_refresh = None;
                    cover_protocols.now_playing = None;
                    covers.request_track(CoverSlot::NowPlaying, (*info).clone());
                    preload_for = None;
                    let was_pending = play_ctrl.pending.is_some();
                    match play_ctrl.after_advance(&info.track_ref, &mut state.queue) {
                        AfterAdvance::Continue => {}
                        AfterAdvance::Play(track) => {
                            start_track(&library, &worker, &mut state, &mut play_ctrl, *track);
                        }
                        AfterAdvance::Stop => engine.send(Command::Stop),
                    }
                    if was_pending && play_ctrl.pending.is_none() {
                        state.starting_message = None;
                    }
                }
                Event::LoudnessMeasured { track_ref, gain } => {
                    // Accurate normalization from the next play on (also sync
                    // to the local downloaded file if one exists for this ref).
                    if let Err(err) = library.update_gain(&track_ref, gain) {
                        logging::warn("library", &format!("cannot store loudness: {err}"));
                    }
                    if let Some(local_path) = state.downloaded_refs.get(&track_ref) {
                        let _ = library.update_gain(&TrackRef::Local(local_path.clone()), gain);
                    }
                }
                Event::PreloadFailed { track_ref, error } => {
                    // Not fatal: drop any stale cached URL so the track fetches
                    // a fresh one when its turn comes.
                    worker.invalidate_cache(&track_ref);
                    logging::warn("engine", &format!("preload failed: {error}"));
                }
                Event::Ended => {
                    if let Some(next) = play_ctrl.after_end(&mut state.queue) {
                        start_track(&library, &worker, &mut state, &mut play_ctrl, next);
                    }
                }
                Event::StreamExpired { track_ref, refresh } => {
                    if last_mid_refresh.is_some_and(|t0| t0.elapsed() >= MID_STREAM_REFRESH_RESET) {
                        consecutive_mid_refreshes = 0;
                    }
                    if consecutive_mid_refreshes < config.stream_resolve_attempts {
                        consecutive_mid_refreshes += 1;
                        last_mid_refresh = Some(Instant::now());
                        set_toast(&mut state, &mut toast_until, t.toast_refreshing_stream);
                        worker.send(Job::RefreshExpired {
                            generation: play_ctrl.generation,
                            track_ref,
                            refresh,
                            max_attempts: config.stream_resolve_attempts,
                        });
                    } else {
                        refresh.give_up(t.toast_refresh_failed);
                    }
                }
                Event::LoadFailed { id, error } => {
                    match play_ctrl.on_load_failed(id, error, Instant::now()) {
                        Some((track_ref, outcome)) => {
                            worker.invalidate_cache(&track_ref);
                            apply_failure_outcome(
                                outcome,
                                &library,
                                &worker,
                                &mut state,
                                &mut play_ctrl,
                                &mut toast_until,
                            );
                        }
                        None => logging::warn("engine", "a track no longer wanted did not load"),
                    }
                }
                Event::Error(message) => {
                    logging::error("engine", &message);
                    play_ctrl.broken = true;
                    if play_ctrl.pending.is_none() {
                        let msg = format!("{}: {message}", t.toast_audio_error);
                        set_toast(&mut state, &mut toast_until, msg);
                    }
                }
                Event::SeekFailed(message) => {
                    logging::warn("engine", &format!("seek failed: {message}"))
                }
                Event::Seeked(_) | Event::Stopped => {}
            }
        }

        // 2. Drain background worker results.
        while let Some(Reply { activity, result }) = worker.try_recv() {
            let t = i18n::text(state.language);
            let finished = state.finish_activity(activity);
            if result.is_wanted_only_by_user() && finished.is_none() {
                continue;
            }
            // For library changes: whether to show them right away.
            let awaited = finished == Some(ActivityKind::Library);
            match result {
                JobResult::Resolved {
                    generation,
                    request,
                } => {
                    if play_ctrl.on_resolved(generation) {
                        active_ref = Some(request.info.track_ref.clone());
                        // A resumed track stays silent until it is at its position.
                        engine.send(Command::Load {
                            id: generation,
                            request,
                            paused: play_ctrl.start_at.is_some(),
                        });
                    }
                }
                JobResult::ResolveError { generation, error } => {
                    if let Some((track_ref, outcome)) =
                        play_ctrl.on_resolve_error(generation, error, Instant::now())
                    {
                        worker.invalidate_cache(&track_ref);
                        apply_failure_outcome(
                            outcome,
                            &library,
                            &worker,
                            &mut state,
                            &mut play_ctrl,
                            &mut toast_until,
                        );
                    }
                }
                JobResult::PreResolved { request } => {
                    // Only if it is still the next track in the queue.
                    let still_next = state
                        .queue
                        .peek_next()
                        .is_some_and(|tr| tr.track_ref == request.info.track_ref);
                    if still_next && preload_for.as_ref() == Some(&request.info.track_ref) {
                        engine.send(Command::Preload(request));
                    }
                }
                JobResult::Refreshed(Ok(())) => {
                    set_toast(&mut state, &mut toast_until, t.toast_stream_refreshed);
                }
                JobResult::Refreshed(Err(err)) => {
                    set_toast(
                        &mut state,
                        &mut toast_until,
                        format!("{}: {err}", t.toast_refresh_failed),
                    );
                }
                JobResult::SongsFound {
                    mode,
                    query,
                    tracks,
                } => {
                    let count = tracks.len();
                    let title = format!("{} — {query}", mode.label(state.language));
                    state.show_tracks(title, TrackListKind::Results, TrackRow::from_infos(tracks));
                    state.pane = Pane::Main;
                    set_toast(
                        &mut state,
                        &mut toast_until,
                        format!("{}: {count}", t.toast_found_tracks),
                    );
                }
                JobResult::AlbumListFound { query, albums } => {
                    let count = albums.len();
                    let summaries: Vec<AlbumSummary> = albums
                        .into_iter()
                        .map(|mut info| {
                            if let Ok(Some((stored, _))) = library.get_album(&info.id) {
                                info.saved = stored.saved;
                            }
                            AlbumSummary { info, tracks: None }
                        })
                        .collect();
                    let title = format!(
                        "{} — {query}",
                        SearchMode::YouTubeMusicAlbums.label(state.language)
                    );
                    state.show_albums(title, AlbumListKind::Results, summaries);
                    state.pane = Pane::Main;
                    set_toast(
                        &mut state,
                        &mut toast_until,
                        format!("{}: {count}", t.toast_found_albums),
                    );
                }
                JobResult::AlbumFetched(full) => {
                    let saved = library
                        .get_album(&full.album.id)
                        .ok()
                        .flatten()
                        .is_some_and(|(a, _)| a.saved);
                    let mut album = full.album;
                    album.saved = saved;
                    let _ = library.upsert_album(&album, &full.tracks);
                    state.enter_album(album, full.tracks);
                }
                JobResult::ArtistListFound { query, artists } => {
                    let count = artists.len();
                    let title = format!(
                        "{} — {query}",
                        SearchMode::YouTubeMusicArtists.label(state.language)
                    );
                    state.show_artists(title, ArtistListKind::Results, artists);
                    state.pane = Pane::Main;
                    set_toast(
                        &mut state,
                        &mut toast_until,
                        format!("{}: {count}", t.toast_found_artists),
                    );
                }
                JobResult::ArtistFetched(page) => {
                    let mut page = *page;
                    mark_saved_albums(&library, &mut page.albums);
                    mark_saved_albums(&library, &mut page.singles);
                    state.push_view(MainView::artist(page));
                    state.pane = Pane::Main;
                }
                JobResult::ArtistMoreFetched {
                    artist_id,
                    section,
                    more,
                } => {
                    let more = match more {
                        Ok(ArtistMore::Albums(mut albums)) => {
                            mark_saved_albums(&library, &mut albums);
                            ArtistMore::Albums(albums)
                        }
                        Ok(songs) => songs,
                        Err(msg) => {
                            // Give the "Show all" row back.
                            state.update_artist_page(&artist_id, section, |_| {});
                            logging::warn("worker", &msg);
                            set_toast(&mut state, &mut toast_until, msg);
                            continue;
                        }
                    };
                    state.update_artist_page(&artist_id, section, |page| match (section, more) {
                        (ArtistSection::TopSongs, ArtistMore::Songs(songs)) => {
                            if !songs.is_empty() {
                                page.top_songs = songs;
                            }
                            page.more_songs = None;
                        }
                        (ArtistSection::Albums, ArtistMore::Albums(albums)) => {
                            if !albums.is_empty() {
                                page.albums = albums;
                            }
                            page.more_albums = None;
                        }
                        (ArtistSection::Singles, ArtistMore::Albums(albums)) => {
                            if !albums.is_empty() {
                                page.singles = albums;
                            }
                            page.more_singles = None;
                        }
                        _ => {}
                    });
                }
                JobResult::AlbumForQueue {
                    full,
                    play_next,
                    shuffle_play,
                } => {
                    let mut album = full.album;
                    album.saved = library
                        .get_album(&album.id)
                        .ok()
                        .flatten()
                        .is_some_and(|(a, _)| a.saved)
                        || album.saved;
                    let _ = library.upsert_album(&album, &full.tracks);
                    let count = full.tracks.len();
                    if shuffle_play {
                        if let Some(first) = state.replace_queue_shuffled(full.tracks) {
                            set_toast(
                                &mut state,
                                &mut toast_until,
                                format!("{}: {}", t.toast_shuffle_playing, album.title),
                            );
                            start_track(&library, &worker, &mut state, &mut play_ctrl, first);
                        }
                    } else {
                        keys::enqueue_tracks(&mut state, full.tracks, play_next);
                        keys::album_queued_toast(
                            &mut state,
                            &mut toast_until,
                            &album.title,
                            count,
                            play_next,
                        );
                    }
                }
                JobResult::NotFound(kind) => {
                    let msg = match kind {
                        NotFoundKind::Artist => t.toast_artist_not_found,
                        NotFoundKind::Album => t.toast_album_not_found,
                    };
                    set_toast(&mut state, &mut toast_until, msg);
                }
                JobResult::TrackDetailsFetched { track_ref, details } => {
                    if let Overlay::TrackInfo {
                        track,
                        details: slot,
                        loading,
                        error,
                        ..
                    } = &mut state.overlay
                        && track.track_ref == track_ref
                    {
                        *loading = false;
                        match details {
                            Ok(d) => *slot = Some(Box::new(d)),
                            Err(err) => *error = Some(err),
                        }
                    }
                }
                JobResult::LocalScanned { tracks, errors } => {
                    reload_downloaded_refs(&library, &mut state);
                    if awaited {
                        views::load_local_files_view(&library, &mut state);
                    } else {
                        refresh_local_files_view(&library, &mut state);
                    }
                    let mut msg = format!("{}: {tracks}", t.toast_scan_done);
                    if errors > 0 {
                        msg.push_str(&format!(" ({errors} {})", t.toast_scan_errors));
                    }
                    set_toast(&mut state, &mut toast_until, msg);
                }
                JobResult::PlaylistImported {
                    id,
                    name,
                    tracks,
                    skipped,
                } => {
                    reload_playlists(&library, &mut state);
                    let playlist = state.playlists.iter().find(|p| p.id == id).cloned();
                    if awaited && let Some(playlist) = playlist {
                        let _ = views::open_playlist_view(&library, &mut state, &playlist);
                        state.pane = Pane::Main;
                    }
                    let msg = format!(
                        "{} \"{name}\": {} ({skipped} {})",
                        t.toast_imported,
                        t.tracks(tracks),
                        t.toast_imported_skipped
                    );
                    set_toast(&mut state, &mut toast_until, msg);
                }
                JobResult::Error(msg) => {
                    logging::warn("worker", &msg);
                    set_toast(&mut state, &mut toast_until, msg);
                }
            }
        }

        // 2x. Dispatch a scheduled online stream retry once its backoff elapses.
        if let Some((job, attempt, max_attempts, title)) = play_ctrl.take_due_retry(Instant::now())
        {
            let t = i18n::text(state.language);
            state.starting_message = Some(format!(
                "{} ({attempt}/{max_attempts}): {title}…",
                t.busy_retrying
            ));
            worker.send(job);
        }

        // 2a. Drain explicit offline download completions (no autoplay).
        while let Some(ev) = downloader.try_recv() {
            let t = i18n::text(state.language);
            match ev {
                DownloadEvent::Finished {
                    origin,
                    title,
                    outcome,
                } => {
                    state.pending_downloads.remove(&origin);
                    match outcome {
                        Ok(dl) => {
                            if let Err(err) =
                                library.upsert_downloaded_track(&dl.local_info, &dl.origin)
                            {
                                logging::warn(
                                    "library",
                                    &format!("cannot register downloaded track: {err}"),
                                );
                            }
                            state.downloaded_refs.insert(dl.origin, dl.path);
                            state.download_batch_done += 1;
                            refresh_local_files_view(&library, &mut state);
                            if state.offline_only {
                                state.apply_view_transform();
                            }
                        }
                        Err(err) => {
                            state.download_batch_failed += 1;
                            last_download_error = Some(format!("{title}: {err}"));
                        }
                    }

                    if state.pending_downloads.is_empty() && state.download_batch_total > 0 {
                        let done = state.download_batch_done;
                        let failed = state.download_batch_failed;
                        let total = state.download_batch_total;
                        let msg = if failed == 0 && total == 1 {
                            format!("{}: {title}", t.toast_download_done_one)
                        } else if failed == 0 {
                            format!("{}: {done}", t.toast_download_done_many)
                        } else if done == 0 {
                            let detail = last_download_error
                                .as_deref()
                                .unwrap_or(t.toast_download_failed);
                            format!("{}: {detail}", t.toast_download_failed)
                        } else {
                            format!(
                                "{}: {done}/{total} ({failed} {})",
                                t.toast_download_done_many, t.toast_scan_errors
                            )
                        };
                        set_toast(&mut state, &mut toast_until, msg);
                        state.download_batch_total = 0;
                        state.download_batch_done = 0;
                        state.download_batch_failed = 0;
                        last_download_error = None;
                    }
                }
            }
        }

        // 2a. News about yt-dlp.
        while let Some(event) = tools::next_event() {
            let t = i18n::text(state.language);
            let message = match event {
                ToolEvent::Installing => t.tools_installing.to_string(),
                ToolEvent::Updated(version) => format!("{} {version}", t.tools_updated),
                ToolEvent::InstallFailed(reason) => format!("{}: {reason}", t.tools_failed),
                ToolEvent::RolledBack(version) => format!("{} {version}", t.tools_rolled_back),
            };
            set_toast_for(
                &mut state,
                &mut toast_until,
                message,
                FAILURE_TOAST_DURATION,
            );
        }

        // 2b. Drain loaded cover art for all three slots.
        while let Some(loaded) = covers.try_recv() {
            match loaded.slot {
                CoverSlot::NowPlaying => {
                    if active_ref
                        .as_ref()
                        .is_some_and(|r| CoverKey::Track(r.clone()) == loaded.key)
                    {
                        cover_protocols.now_playing = loaded.protocol;
                    }
                }
                CoverSlot::Preview => {
                    if last_preview_key.as_ref() == Some(&loaded.key) {
                        cover_protocols.preview = loaded.protocol;
                    }
                }
                CoverSlot::Detail => {
                    if let Overlay::TrackInfo { track, .. } = &state.overlay
                        && CoverKey::Track(track.track_ref.clone()) == loaded.key
                    {
                        cover_protocols.detail = loaded.protocol;
                    }
                }
            }
        }

        // 2c. Drain MPRIS desktop media-key actions.
        while let Some(action) = mpris.try_recv() {
            match action {
                MprisAction::Play if engine.status().state != PlaybackState::Stopped => {
                    engine.send(Command::Play);
                }
                MprisAction::Pause => engine.send(Command::Pause),
                MprisAction::Play | MprisAction::PlayPause => {
                    toggle_play(&engine, &library, &worker, &mut state, &mut play_ctrl);
                }
                MprisAction::Stop => {
                    let new_gen = play_ctrl.cancel();
                    worker.set_play_generation(new_gen);
                    state.starting_message = None;
                    engine.send(Command::Stop);
                }
                MprisAction::Next => {
                    if let Some(next) = state.queue.next_manual().cloned() {
                        start_track(&library, &worker, &mut state, &mut play_ctrl, next);
                    }
                }
                MprisAction::Previous => {
                    if let Some(prev) = state.queue.prev().cloned() {
                        start_track(&library, &worker, &mut state, &mut play_ctrl, prev);
                    }
                }
                MprisAction::Seek(offset_us) => {
                    let status = engine.status();
                    let target = if offset_us >= 0 {
                        status
                            .position
                            .saturating_add(Duration::from_micros(offset_us as u64))
                    } else {
                        status
                            .position
                            .saturating_sub(Duration::from_micros(offset_us.unsigned_abs()))
                    };
                    let clamped = clamp_seek(target, status.duration);
                    engine.send(Command::Seek(clamped));
                }
                MprisAction::SetPosition(pos) => {
                    let clamped = clamp_seek(pos, engine.status().duration);
                    engine.send(Command::Seek(clamped));
                }
                MprisAction::SetVolume(vol) => engine.send(Command::SetVolume(vol)),
                MprisAction::Quit => state.should_quit = true,
            }
        }

        // 2d. Keep the engine's preload in step with the queue: track changes,
        // reordering, shuffle, repeat and "play next" all change peek_next().
        // While a track is starting, the only useful preload is that track.
        let wanted = match &play_ctrl.pending {
            Some(pending) if preload_for.as_ref() == Some(&pending.track.track_ref) => {
                Some(pending.track.clone())
            }
            None if active_ref.is_some() => state.queue.peek_next().cloned(),
            _ => None,
        };
        let wanted_ref = wanted.as_ref().map(|tr| tr.track_ref.clone());
        if wanted_ref != preload_for {
            engine.send(Command::ClearPreload);
            preload_for = wanted_ref;
            if let Some(mut track) = wanted {
                let local_override = resolve_local_override(&library, &mut state, &mut track);
                attach_stored_gain(&library, &mut track, local_override.as_deref());
                worker.send(Job::PreResolve {
                    track,
                    local_override,
                });
            }
        }

        if let Some(until) = toast_until
            && Instant::now() >= until
        {
            state.toast = None;
            toast_until = None;
        }

        // 3. Publish MPRIS state, update live meters, sync preview cover, and draw frame.
        let mut status = engine.status();
        state.starting = play_ctrl
            .pending
            .as_ref()
            .map(|p| Box::new(p.track.clone()));
        let shape = (state.queue.len(), state.queue.current_index());
        if shape != saved_shape
            || (status.state == PlaybackState::Playing
                && last_queue_save.elapsed() >= POSITION_SAVE_INTERVAL)
        {
            saved_shape = shape;
            last_queue_save = Instant::now();
            save_queue(&mut queue_saver, &state, &play_ctrl, &status);
        }
        // Show the track left in the previous session as paused.
        if status.track.is_none()
            && let Some(position) = state.resume
            && let Some(track) = state.queue.current()
        {
            status.state = PlaybackState::Paused;
            status.position = position;
            status.duration = track.duration;
            status.track = Some(track.clone());
        }
        meters.update(engine.meters(), status.state == PlaybackState::Playing);
        let can_next = state.queue.peek_next().is_some();
        let can_prev = state.queue.current_index().is_some_and(|i| i > 0)
            || (state.queue.repeat() == RepeatMode::All && !state.queue.is_empty());
        let mut snapshot = MprisSnapshot::from_status(&status, can_next, can_prev);
        if let Some(track) = &state.starting {
            // Desktop players show the next track right away, like the TUI.
            snapshot.state = PlaybackState::Loading;
            snapshot.position = Duration::ZERO;
            snapshot.duration = track.duration;
            snapshot.track = Some((**track).clone());
        }
        mpris.update(snapshot);

        // 3b. Sync bottom-right preview cover with the currently highlighted track/album.
        let preview_target = state.preview_target(status.track.as_ref());
        let new_preview_key = preview_target.as_ref().map(PreviewTarget::key);
        if new_preview_key != last_preview_key {
            last_preview_key = new_preview_key;
            cover_protocols.preview = None;
            if let Some(target) = &preview_target {
                let (title, sub) = target.caption_parts();
                cover_protocols.preview_title = Some(title);
                cover_protocols.preview_subtitle = Some(sub);
            } else {
                cover_protocols.preview_title = None;
                cover_protocols.preview_subtitle = None;
            }
            if let Some(target) = preview_target {
                match target {
                    PreviewTarget::Track(track) => {
                        covers.request_track(CoverSlot::Preview, *track);
                    }
                    PreviewTarget::Album { cover_url, .. } => {
                        covers.request_url(CoverSlot::Preview, cover_url);
                    }
                }
            }
        }

        if let Err(err) = term
            .terminal
            .draw(|f| ui::draw(f, &state, &status, &meters, &mut cover_protocols))
        {
            logging::error("tui", &format!("draw failed: {err}"));
            break;
        }

        // 4. Handle keyboard input (adaptive poll rate: 20 Hz while the meters
        // move, 4 Hz when idle or without meters to save battery).
        let poll_timeout = if (state.show_meters
            && (status.state == PlaybackState::Playing || !meters.is_idle()))
            || state.starting.is_some()
            || state.busy_message().is_some()
            || !state.pending_downloads.is_empty()
        {
            ACTIVE_TICK_RATE
        } else {
            IDLE_TICK_RATE
        };
        match event::poll(poll_timeout) {
            Ok(true) => match event::read() {
                Ok(TermEvent::Key(key))
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                {
                    let mut ctx = KeyCtx {
                        engine: &engine,
                        library: &library,
                        worker: &worker,
                        downloader: &downloader,
                        covers: &covers,
                        cover_protocols: &mut cover_protocols,
                        config: &config,
                        play_ctrl: &mut play_ctrl,
                        toast_until: &mut toast_until,
                        session_language_override: &mut session_language_override,
                    };
                    handle_key(key, &mut state, &mut ctx);
                }
                Ok(_) => {}
                Err(err) => {
                    logging::error("tui", &format!("input read error: {err}"));
                    break;
                }
            },
            Ok(false) => {}
            Err(err) => {
                logging::error("tui", &format!("input poll error: {err}"));
                break;
            }
        }
    }

    let final_session = SessionState {
        volume: engine.status().volume,
        repeat: state.queue.repeat(),
        shuffle: state.queue.shuffle(),
        language: session_language_override,
        view_sorts: state.view_sorts.clone(),
        show_meters: state.show_meters,
    };
    save_queue(&mut queue_saver, &state, &play_ctrl, &engine.status());
    tools::stop();
    if let Err(err) = final_session.save_default() {
        logging::warn("session", &format!("cannot persist session state: {err}"));
    }

    engine.send(Command::Stop);
    logging::info("tui", "exiting musicah TUI");
    ExitCode::SUCCESS
}

/// Marks albums already saved in the library (artist pages do not know it).
fn mark_saved_albums(library: &Library, albums: &mut [crate::library::AlbumInfo]) {
    for album in albums {
        if let Ok(Some((stored, _))) = library.get_album(&album.id) {
            album.saved = stored.saved;
        }
    }
}

fn start_track(
    library: &Library,
    worker: &Worker,
    state: &mut AppState,
    play_ctrl: &mut PlayControl,
    mut track: TrackInfo,
) {
    let t = i18n::text(state.language);
    state.resume = None;
    let local_override = resolve_local_override(library, state, &mut track);
    attach_stored_gain(library, &mut track, local_override.as_deref());
    let title = track.title.clone();
    let generation = play_ctrl.begin(track.clone(), local_override.clone());
    worker.set_play_generation(generation);
    state.starting_message = Some(format!("{}: {title}…", t.busy_loading));
    worker.send(Job::ResolveAndPlay {
        generation,
        track,
        local_override,
        force_refresh: false,
        use_fallback_format: false,
    });
}

/// Space: pauses or resumes; with nothing loaded, plays the current queue
/// entry (from where the previous session left it) or the first one.
fn toggle_play(
    engine: &Engine,
    library: &Library,
    worker: &Worker,
    state: &mut AppState,
    play_ctrl: &mut PlayControl,
) {
    if engine.status().state != PlaybackState::Stopped || play_ctrl.pending.is_some() {
        engine.send(Command::TogglePause);
        return;
    }
    let (track, start_at) = match state.queue.current().cloned() {
        Some(track) => (track, state.resume.filter(|position| !position.is_zero())),
        None => {
            let next = state.queue.next_manual().cloned();
            match next.or_else(|| state.queue.select(0).cloned()) {
                Some(track) => (track, None),
                None => return,
            }
        }
    };
    start_track(library, worker, state, play_ctrl, track);
    play_ctrl.start_at = start_at;
}

/// Saves the queue with the position of its current track.
fn save_queue(
    saver: &mut QueueSaver,
    state: &AppState,
    play_ctrl: &PlayControl,
    status: &crate::engine::Status,
) {
    let playing_current = status
        .track
        .as_ref()
        .zip(state.queue.current())
        .is_some_and(|(playing, current)| playing.track_ref == current.track_ref);
    let position = if let Some(position) = play_ctrl.start_at.or(state.resume) {
        position
    } else if playing_current {
        status.position
    } else {
        Duration::ZERO
    };
    if let Err(err) = saver.save(&state.queue, position) {
        logging::warn("session", &format!("cannot save the queue: {err}"));
    }
}

/// `dir` with the home directory shortened to `~`.
fn display_dir(dir: &std::path::Path) -> String {
    crate::config::home_dir()
        .and_then(|home| {
            dir.strip_prefix(home)
                .ok()
                .map(|rest| format!("~/{}", rest.display()))
        })
        .unwrap_or_else(|| dir.display().to_string())
}

/// Why a track could not be played, in words the user can act on, and whether
/// the next one is worth trying.
fn failure_reason(error: &Error, t: &i18n::Text) -> (String, bool) {
    match error {
        // Something on this computer: the error says what, skipping won't help.
        Error::Output(_) | Error::NoYtDlp(_) => (error.to_string(), false),
        // The next track would fail as well.
        Error::Offline(_) => (t.fail_offline.into(), false),
        Error::AgeRestricted => (t.fail_age.into(), true),
        Error::Protected => (t.fail_protected.into(), true),
        Error::Unavailable(_) => (t.fail_unavailable.into(), true),
        _ => (t.fail_generic.into(), true),
    }
}

/// Reports a failed start: announces the next attempt, or gives up on the
/// track and moves on to the one after it.
fn apply_failure_outcome(
    outcome: FailureOutcome,
    library: &Library,
    worker: &Worker,
    state: &mut AppState,
    play_ctrl: &mut PlayControl,
    toast_until: &mut Option<Instant>,
) {
    let t = i18n::text(state.language);
    match outcome {
        FailureOutcome::ScheduledRetry {
            attempt,
            max_attempts,
            title,
            error,
        } => {
            logging::warn(
                "playback",
                &format!("retrying \"{title}\" (attempt {attempt}/{max_attempts}) after: {error}"),
            );
            state.starting_message = Some(format!(
                "{} ({attempt}/{max_attempts}): {title}…",
                t.busy_retrying
            ));
        }
        FailureOutcome::Exhausted {
            attempts,
            title,
            error,
        } => {
            logging::error(
                "playback",
                &format!("failed to play \"{title}\" after {attempts} attempt(s): {error}"),
            );
            state.starting_message = None;
            state.resume = play_ctrl.start_at.take();
            play_ctrl.failures += 1;
            let (reason, skippable) = failure_reason(&error, t);
            let may_skip =
                skippable && play_ctrl.failures < MAX_SKIPPED_FAILURES.min(state.queue.len());
            let next = if may_skip {
                state.queue.next_manual().cloned()
            } else {
                None
            };
            let toast = if next.is_some() {
                format!("\"{title}\": {reason}, {}", t.fail_skipping)
            } else {
                format!("\"{title}\": {reason}")
            };
            match next {
                Some(next) => start_track(library, worker, state, play_ctrl, next),
                None => play_ctrl.failures = 0,
            }
            set_toast_for(state, toast_until, toast, FAILURE_TOAST_DURATION);
        }
    }
}

/// The downloaded file of an online track, if it is still there: it plays
/// instead of the stream.
fn resolve_local_override(
    library: &Library,
    state: &mut AppState,
    track: &mut TrackInfo,
) -> Option<PathBuf> {
    if matches!(track.track_ref, TrackRef::Local(_)) {
        return None;
    }
    if let Some(cached) = state.downloaded_refs.get(&track.track_ref) {
        if cached.is_file() {
            return Some(cached.clone());
        }
        state.downloaded_refs.remove(&track.track_ref);
    }
    if let Ok(Some(path)) = library.find_downloaded_path(&track.track_ref) {
        state
            .downloaded_refs
            .insert(track.track_ref.clone(), path.clone());
        return Some(path);
    }
    None
}

/// Attaches the loudness stored in the library (tags or a previous
/// measurement) to a track that carries none, also checking a downloaded local
/// copy if one is being played transparently.
fn attach_stored_gain(
    library: &Library,
    track: &mut TrackInfo,
    local_override: Option<&std::path::Path>,
) {
    if track.gain.track_lufs.is_none()
        && let Ok(Some(stored)) = library.get_track(&track.track_ref)
        && stored.info.gain.track_lufs.is_some()
    {
        track.gain = stored.info.gain;
    }
    if track.gain.track_lufs.is_none()
        && let Some(local_path) = local_override
        && let Ok(Some(stored)) = library.get_track(&TrackRef::Local(local_path.to_path_buf()))
        && stored.info.gain.track_lufs.is_some()
    {
        track.gain = stored.info.gain;
    }
}

/// Keeps a seek inside the track: the last second still plays, so going past
/// the end moves on to the next track instead of failing.
fn clamp_seek(target: Duration, duration: Option<Duration>) -> Duration {
    duration.map_or(target, |total| {
        target.min(total.saturating_sub(Duration::from_secs(1)))
    })
}

fn seek_by(engine: &Engine, delta_seconds: i64) {
    let status = engine.status();
    let target = if delta_seconds >= 0 {
        status
            .position
            .saturating_add(Duration::from_secs(delta_seconds as u64))
    } else {
        status
            .position
            .saturating_sub(Duration::from_secs(delta_seconds.unsigned_abs()))
    };
    let clamped = clamp_seek(target, status.duration);
    engine.send(Command::Seek(clamped));
}

fn step_engine_volume(engine: &Engine, delta_pct: i32) {
    let current = engine.status().volume;
    let pct = ((current * 100.0).round() as i32 + delta_pct).clamp(0, 100);
    engine.send(Command::SetVolume(pct as f32 / 100.0));
}

fn set_toast(state: &mut AppState, until: &mut Option<Instant>, msg: impl Into<String>) {
    set_toast_for(state, until, msg, DEFAULT_TOAST_DURATION);
}

fn set_toast_for(
    state: &mut AppState,
    until: &mut Option<Instant>,
    msg: impl Into<String>,
    duration: Duration,
) {
    state.toast = Some(msg.into());
    *until = Some(Instant::now() + duration);
}

/// Restores terminal alternate screen and raw mode even on panic.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        // First of all the guard, so that a failure below is undone too.
        let mut guard = Self {
            terminal: Terminal::new(CrosstermBackend::new(io::stdout()))?,
        };
        terminal::enable_raw_mode()?;
        execute!(guard.terminal.backend_mut(), EnterAlternateScreen)?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yt_track(id: &str, title: &str) -> TrackInfo {
        TrackInfo::new(TrackRef::YouTube(id.into()), title)
    }

    #[test]
    fn online_track_retries_resolve_and_open_errors_until_loaded() {
        let mut ctrl = PlayControl::new(5);
        let track = yt_track("vid00000001", "Test Song");
        let now = Instant::now();

        let generation = ctrl.begin(track.clone(), None);

        // Attempt 1: resolve succeeds, engine fails on open ("stream URL expired").
        assert!(ctrl.on_resolved(generation));
        let failure = ctrl.on_load_failed(generation, Error::StreamExpired, now);
        assert!(matches!(
            failure,
            Some((
                _,
                FailureOutcome::ScheduledRetry {
                    attempt: 2,
                    max_attempts: 5,
                    ..
                }
            ))
        ));

        // Before backoff elapses, no retry is dispatched yet.
        assert!(ctrl.take_due_retry(now).is_none());

        // Once backoff elapses, attempt 2 forces a fresh resolve (primary format).
        let (job, attempt, max, _) = ctrl
            .take_due_retry(now + Duration::from_secs(1))
            .expect("retry due");
        assert_eq!((attempt, max), (2, 5));
        assert!(matches!(
            job,
            Job::ResolveAndPlay {
                force_refresh: true,
                use_fallback_format: false,
                ..
            }
        ));

        // Attempt 2: yt-dlp resolve itself fails -> schedules attempt 3.
        let (_, outcome) = ctrl
            .on_resolve_error(
                generation,
                Error::Offline("yt-dlp timed out".into()),
                now + Duration::from_secs(1),
            )
            .expect("matching generation");
        assert!(matches!(
            outcome,
            FailureOutcome::ScheduledRetry {
                attempt: 3,
                max_attempts: 5,
                ..
            }
        ));

        // Attempt 3: resolve ok, engine fails -> schedules attempt 4 (fallback format).
        let _ = ctrl
            .take_due_retry(now + Duration::from_secs(5))
            .expect("attempt 3 due");
        assert!(ctrl.on_resolved(generation));
        let _ = ctrl.on_load_failed(
            generation,
            Error::StreamExpired,
            now + Duration::from_secs(5),
        );
        let (job, attempt, _, _) = ctrl
            .take_due_retry(now + Duration::from_secs(10))
            .expect("attempt 4 due");
        assert_eq!(attempt, 4);
        assert!(matches!(
            job,
            Job::ResolveAndPlay {
                force_refresh: true,
                use_fallback_format: true,
                ..
            }
        ));

        // Attempt 4 succeeds -> Event::Loaded clears pending state.
        assert!(ctrl.on_resolved(generation));
        assert!(ctrl.on_loaded(generation));
        assert!(ctrl.pending.is_none());
    }

    #[test]
    fn online_track_exhausts_after_max_attempts_and_reports_warning() {
        let mut ctrl = PlayControl::new(3);
        let track = yt_track("vid00000002", "Broken Song");
        let mut now = Instant::now();
        let generation = ctrl.begin(track, None);

        // Attempt 1 fails -> schedules attempt 2.
        assert!(ctrl.on_resolved(generation));
        assert!(matches!(
            ctrl.on_load_failed(generation, Error::StreamExpired, now),
            Some((_, FailureOutcome::ScheduledRetry { attempt: 2, .. }))
        ));

        // Attempt 2 fails -> schedules attempt 3.
        now += Duration::from_secs(5);
        assert!(ctrl.take_due_retry(now).is_some());
        assert!(ctrl.on_resolved(generation));
        assert!(matches!(
            ctrl.on_load_failed(generation, Error::StreamExpired, now),
            Some((_, FailureOutcome::ScheduledRetry { attempt: 3, .. }))
        ));

        // Attempt 3 fails -> exhausted!
        now += Duration::from_secs(5);
        assert!(ctrl.take_due_retry(now).is_some());
        assert!(ctrl.on_resolved(generation));
        match ctrl.on_load_failed(generation, Error::StreamExpired, now) {
            Some((
                _,
                FailureOutcome::Exhausted {
                    attempts,
                    title,
                    error,
                },
            )) => {
                assert_eq!(attempts, 3);
                assert_eq!(title, "Broken Song");
                assert!(matches!(error, Error::StreamExpired));
            }
            other => panic!("expected Exhausted, got {other:?}"),
        }
        assert!(ctrl.pending.is_none());
    }

    #[test]
    fn local_track_and_non_retryable_errors_do_not_retry() {
        let mut ctrl = PlayControl::new(5);
        let local = TrackInfo::new(TrackRef::Local(PathBuf::from("/tmp/missing.flac")), "Local");
        let now = Instant::now();
        let generation = ctrl.begin(local, None);
        assert!(ctrl.on_resolved(generation));
        match ctrl.on_load_failed(generation, Error::Io(io::ErrorKind::NotFound.into()), now) {
            Some((_, FailureOutcome::Exhausted { attempts: 1, .. })) => {}
            other => panic!("expected immediate failure, got {other:?}"),
        }

        // Audio output error on online track also fails immediately without retrying URL fetch.
        let yt = yt_track("vid00000003", "Online");
        let gen2 = ctrl.begin(yt, None);
        assert!(ctrl.on_resolved(gen2));
        match ctrl.on_load_failed(gen2, Error::Output("device busy".into()), now) {
            Some((_, FailureOutcome::Exhausted { attempts: 1, .. })) => {}
            other => panic!("expected immediate failure on audio output error, got {other:?}"),
        }
    }

    #[test]
    fn switching_tracks_ignores_errors_from_superseded_load() {
        let mut ctrl = PlayControl::new(5);
        let now = Instant::now();

        let track_a = yt_track("vidA0000000", "Track A");
        let track_b = yt_track("vidB0000000", "Track B");

        let gen_a = ctrl.begin(track_a, None);
        assert!(ctrl.on_resolved(gen_a));

        // The user chooses B before A fails: A's error changes nothing,
        // whatever stage B has reached.
        let gen_b = ctrl.begin(track_b.clone(), None);
        assert!(
            ctrl.on_load_failed(gen_a, Error::StreamExpired, now)
                .is_none()
        );
        assert!(ctrl.on_resolved(gen_b));
        assert!(
            ctrl.on_load_failed(gen_a, Error::StreamExpired, now)
                .is_none()
        );
        assert!(ctrl.pending.is_some());

        assert!(!ctrl.on_loaded(gen_a), "A started while B was on its way");
        assert!(ctrl.pending.is_some());
        assert!(ctrl.on_loaded(gen_b));
        assert!(ctrl.pending.is_none());
    }

    fn queue_of(titles: &[&str], start: usize) -> Queue {
        let mut queue = Queue::new();
        queue.set_tracks(
            titles.iter().map(|title| yt_track(title, title)).collect(),
            start,
        );
        queue
    }

    #[test]
    fn a_track_ending_while_another_starts_does_not_move_the_queue() {
        let mut ctrl = PlayControl::new(5);
        let mut queue = queue_of(&["a", "b", "c", "d"], 0);
        let chosen = queue.select(2).unwrap().clone();
        ctrl.begin(chosen, None);

        assert_eq!(ctrl.after_end(&mut queue), None);
        let preloaded = TrackRef::YouTube("b".into());
        assert_eq!(
            ctrl.after_advance(&preloaded, &mut queue),
            AfterAdvance::Continue
        );
        assert_eq!(queue.current_index(), Some(2));
        assert!(
            ctrl.pending.is_some(),
            "the chosen track is still on its way"
        );

        let chosen = TrackRef::YouTube("c".into());
        assert_eq!(
            ctrl.after_advance(&chosen, &mut queue),
            AfterAdvance::Continue
        );
        assert_eq!(queue.current_index(), Some(2));
        assert!(ctrl.pending.is_none(), "it started without waiting");
    }

    #[test]
    fn the_queue_follows_the_preloaded_track() {
        let mut ctrl = PlayControl::new(5);
        let mut queue = queue_of(&["a", "b"], 0);
        let b = TrackRef::YouTube("b".into());
        assert_eq!(ctrl.after_advance(&b, &mut queue), AfterAdvance::Continue);
        assert_eq!(queue.current_index(), Some(1));
        assert_eq!(ctrl.after_advance(&b, &mut queue), AfterAdvance::Stop);

        let mut changed = queue_of(&["a", "x"], 0);
        assert!(matches!(
            ctrl.after_advance(&b, &mut changed),
            AfterAdvance::Play(_)
        ));
    }

    #[test]
    fn a_resumed_track_chosen_again_starts() {
        let mut ctrl = PlayControl::new(5);
        let track = yt_track("vid00000001", "Song");
        let resumed = ctrl.begin(track.clone(), None);
        ctrl.start_at = Some(Duration::from_secs(60));
        assert!(ctrl.on_resolved(resumed));
        let chosen = ctrl.begin(track, None);
        assert!(
            !ctrl.on_loaded(resumed),
            "the paused load is not the one wanted"
        );
        assert!(ctrl.on_resolved(chosen));
        assert!(ctrl.on_loaded(chosen));
    }

    #[test]
    fn repeating_broken_tracks_ends() {
        let mut ctrl = PlayControl::new(5);
        let mut queue = queue_of(&["a"], 0);
        while queue.repeat() != RepeatMode::One {
            queue.cycle_repeat();
        }
        let mut plays = 0;
        while ctrl.after_end(&mut queue).is_some() {
            plays += 1;
            assert!(plays < 100, "it never ends");
            ctrl.broken = true;
        }
        for _ in 0..100 {
            assert!(ctrl.after_end(&mut queue).is_some(), "a good track repeats");
        }
    }

    #[test]
    fn failures_are_explained_and_only_track_problems_skip() {
        let t = i18n::text(i18n::Language::En);
        for (error, reason, skip) in [
            (Error::AgeRestricted, t.fail_age, true),
            (Error::Protected, t.fail_protected, true),
            (
                Error::Unavailable("removed".into()),
                t.fail_unavailable,
                true,
            ),
            (Error::Media("HTTP status 418".into()), t.fail_generic, true),
            (Error::Offline("unreachable".into()), t.fail_offline, false),
            (
                Error::Output("busy".into()),
                "audio output error: busy",
                false,
            ),
        ] {
            assert_eq!(
                failure_reason(&error, t),
                (reason.to_string(), skip),
                "{error}"
            );
        }
    }

    #[test]
    fn seeks_stay_inside_the_track() {
        let secs = Duration::from_secs;
        assert_eq!(clamp_seek(secs(500), Some(secs(200))), secs(199));
        assert_eq!(clamp_seek(secs(20), Some(secs(200))), secs(20));
        assert_eq!(clamp_seek(secs(20), None), secs(20));
    }
}
