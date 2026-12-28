//! The terminal interface: library, playlists and search on the left, the
//! current list in the middle, queue and cover on the right.

mod actions;
pub mod downloader;
mod keys;
mod play_control;
mod playback;
mod resume;
mod session;
mod sort;
pub mod state;
mod terminal;
pub mod ui;
mod views;
pub mod worker;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyEventKind};
use ratatui_image::picker::Picker;

use crate::config::Config;
use crate::covers::{CoverKey, CoverLoader, CoverSlot};
use crate::engine::output::CpalOutput;
use crate::engine::{Command, Engine, Event, PlaybackState};
use crate::i18n;
use crate::library::Library;
use crate::logging::{self, Level};
use crate::media_controls::{MediaAction, MediaControls, MediaSnapshot};
use crate::paths::{default_config_path, default_data_dir, default_tools_dir, display_dir};
use crate::queue::RepeatMode;
use crate::tools::{self, ToolEvent};
use crate::tui::session::SessionState;
use crate::types::TrackRef;

use actions::KeyCtx;
use downloader::{DownloadEvent, Downloader};
use keys::handle_key;
use play_control::{AfterAdvance, PlayControl};
use playback::{
    apply_failure_outcome, attach_stored_gain, clamp_seek, resolve_local_override, start_track,
    toggle_play,
};
use resume::QueueSaver;
use state::{
    ActivityKind, AlbumListKind, AlbumSummary, AppState, ArtistListKind, ArtistSection, MainView,
    Overlay, Pane, PreviewTarget, SearchMode, TrackListKind, TrackRow,
};
use terminal::TerminalGuard;
use ui::{CoverProtocols, MeterState};
use views::{
    refresh_library_views, refresh_local_files_view, reload_downloaded_refs, reload_playlists,
};
use worker::{ArtistMore, Job, JobResult, NotFoundKind, Reply, Worker};

const ACTIVE_TICK_RATE: Duration = Duration::from_millis(50);
const IDLE_TICK_RATE: Duration = Duration::from_millis(250);
const FAILURE_TOAST_DURATION: Duration = Duration::from_secs(8);
const MID_STREAM_REFRESH_RESET: Duration = Duration::from_secs(30);
/// How often the playback position is saved while playing.
const POSITION_SAVE_INTERVAL: Duration = Duration::from_secs(30);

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
    let mpris = MediaControls::spawn();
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
    let mut last_download_error: Option<String> = None;

    if let Some(err) = config_error {
        let t = i18n::text(state.language);
        let reason = err.to_string();
        let reason = reason.lines().next().unwrap_or_default();
        let msg = format!("{}: {reason}", t.toast_config_ignored);
        state.set_toast_for(msg, FAILURE_TOAST_DURATION);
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
                        state.set_toast(t.toast_refreshing_stream);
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
                        state.set_toast(msg);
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
                    state.set_toast(t.toast_stream_refreshed);
                }
                JobResult::Refreshed(Err(err)) => {
                    state.set_toast(format!("{}: {err}", t.toast_refresh_failed));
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
                    state.set_toast(format!("{}: {count}", t.toast_found_tracks));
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
                    state.set_toast(format!("{}: {count}", t.toast_found_albums));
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
                    state.set_toast(format!("{}: {count}", t.toast_found_artists));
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
                            state.set_toast(msg);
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
                            state
                                .set_toast(format!("{}: {}", t.toast_shuffle_playing, album.title));
                            start_track(&library, &worker, &mut state, &mut play_ctrl, first);
                        }
                    } else {
                        actions::enqueue_tracks(&mut state, full.tracks, play_next);
                        actions::album_queued_toast(&mut state, &album.title, count, play_next);
                    }
                }
                JobResult::NotFound(kind) => {
                    let msg = match kind {
                        NotFoundKind::Artist => t.toast_artist_not_found,
                        NotFoundKind::Album => t.toast_album_not_found,
                    };
                    state.set_toast(msg);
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
                    state.set_toast(msg);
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
                    state.set_toast(msg);
                }
                JobResult::Error(msg) => {
                    logging::warn("worker", &msg);
                    state.set_toast(msg);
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
                        state.set_toast(msg);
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
            state.set_toast_for(message, FAILURE_TOAST_DURATION);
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
                MediaAction::Play if engine.status().state != PlaybackState::Stopped => {
                    engine.send(Command::Play);
                }
                MediaAction::Pause => engine.send(Command::Pause),
                MediaAction::Play | MediaAction::PlayPause => {
                    toggle_play(&engine, &library, &worker, &mut state, &mut play_ctrl);
                }
                MediaAction::Stop => {
                    let new_gen = play_ctrl.cancel();
                    worker.set_play_generation(new_gen);
                    state.starting_message = None;
                    engine.send(Command::Stop);
                }
                MediaAction::Next => {
                    if let Some(next) = state.queue.next_manual().cloned() {
                        start_track(&library, &worker, &mut state, &mut play_ctrl, next);
                    }
                }
                MediaAction::Previous => {
                    if let Some(prev) = state.queue.prev().cloned() {
                        start_track(&library, &worker, &mut state, &mut play_ctrl, prev);
                    }
                }
                MediaAction::Seek(offset_us) => {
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
                MediaAction::SetPosition(pos) => {
                    let clamped = clamp_seek(pos, engine.status().duration);
                    engine.send(Command::Seek(clamped));
                }
                MediaAction::SetVolume(vol) => engine.send(Command::SetVolume(vol)),
                MediaAction::Quit => state.should_quit = true,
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

        state.expire_toast(Instant::now());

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
        let mut snapshot = MediaSnapshot::from_status(&status, can_next, can_prev);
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
