//! The running interface: it collects the news from every part of the program,
//! draws, and waits for a key.

mod downloads;
mod engine_events;
mod worker_results;

use std::io;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyEventKind};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui_image::picker::Picker;

use crate::config::Config;
use crate::covers::{CoverKey, CoverLoaded, CoverLoader, CoverSlot};
use crate::engine::output::CpalOutput;
use crate::engine::{Command, Engine, Event, PlaybackState, Status};
use crate::i18n::{self, Language, Text};
use crate::library::Library;
use crate::logging;
use crate::media_controls::{MediaAction, MediaControls, MediaSnapshot};
use crate::paths::{default_tools_dir, display_dir};
use crate::queue::RepeatMode;
use crate::tools;
use crate::types::{TrackInfo, TrackRef};

use super::FAILURE_TOAST_DURATION;
use super::actions::KeyCtx;
use super::download_pool::Downloader;
use super::keys::handle_key;
use super::library_views::refresh_library_views;
use super::play_control::{FailureOutcome, PlayControl};
use super::playback::{
    apply_failure_outcome, attach_stored_gain, clamp_seek, resolve_local_override, start_track,
    toggle_play,
};
use super::resume::QueueSaver;
use super::session::SessionState;
use super::state::{AppState, Overlay, PreviewTarget};
use super::ui::{self, CoverProtocols, MeterState};
use super::worker::{Job, Worker};

const ACTIVE_TICK_RATE: Duration = Duration::from_millis(50);
const IDLE_TICK_RATE: Duration = Duration::from_millis(250);
const MID_STREAM_REFRESH_RESET: Duration = Duration::from_secs(30);
/// How often the playback position is saved while playing.
const POSITION_SAVE_INTERVAL: Duration = Duration::from_secs(30);

pub(super) struct App {
    // Dropped in this order: who uses the library stops before it closes.
    covers: CoverLoader,
    media_controls: MediaControls,
    downloader: Downloader,
    worker: Worker,
    events: Receiver<Event>,
    engine: Engine,
    library: Library,

    config: Config,
    state: AppState,
    play_ctrl: PlayControl,
    cover_protocols: CoverProtocols,
    meters: MeterState,
    queue_saver: QueueSaver,
    last_queue_save: Instant,
    /// Length and position of the queue when it was last saved.
    saved_shape: (usize, Option<usize>),
    /// The track loaded in the engine, or about to be.
    active_ref: Option<TrackRef>,
    /// Renewals in a row of the stream being played.
    mid_refreshes: u32,
    last_mid_refresh: Option<Instant>,
    last_preview_key: Option<CoverKey>,
    /// Next track last sent for preloading (pre-resolve, then engine Preload).
    preload_for: Option<TrackRef>,
    last_download_error: Option<String>,
    /// Language chosen in the interface, which wins over the settings.
    session_language_override: Option<Language>,
}

impl App {
    pub(super) fn new(config: Config, library: Library, db_path: &Path) -> Self {
        let session = SessionState::load_default();
        let volume = session.as_ref().map_or(config.volume, |s| s.volume);
        let session_language_override = session.as_ref().and_then(|s| s.language);

        let (engine, events) = Engine::spawn(Box::new(CpalOutput::on_device(
            config.audio_device.as_deref(),
        )));
        engine.send(Command::SetVolume(volume));
        engine.send(Command::SetNormalization(config.normalization));

        tools::start(default_tools_dir(), config.update_tools);
        let worker = Worker::spawn(db_path);
        let downloader = Downloader::spawn(config.music_dir.clone(), config.download_parallel);
        let media_controls = MediaControls::spawn();
        // Asks the terminal what images it can show (sixel on foot): it must
        // happen before raw mode.
        let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
        let covers = CoverLoader::spawn(picker);
        let cover_protocols = CoverProtocols {
            font_size: covers.font_size(),
            ..CoverProtocols::default()
        };

        let language = session_language_override.unwrap_or(config.language);
        let mut state = AppState::new(config.default_source, language);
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
        let saved_shape = (state.queue.len(), state.queue.current_index());
        refresh_library_views(&library, &mut state);

        Self {
            covers,
            media_controls,
            downloader,
            worker,
            events,
            engine,
            library,
            play_ctrl: PlayControl::new(config.stream_resolve_attempts),
            config,
            state,
            cover_protocols,
            meters: MeterState::default(),
            queue_saver,
            last_queue_save: Instant::now(),
            saved_shape,
            active_ref: None,
            mid_refreshes: 0,
            last_mid_refresh: None,
            last_preview_key: None,
            preload_for: None,
            last_download_error: None,
            session_language_override,
        }
    }

    /// Tells the user that the settings file was ignored.
    pub(super) fn report_config_error(&mut self, error: &crate::Error) {
        let reason = error.to_string();
        let reason = reason.lines().next().unwrap_or_default();
        let message = format!("{}: {reason}", self.text().toast_config_ignored);
        self.state.set_toast_for(message, FAILURE_TOAST_DURATION);
    }

    /// Runs until the user quits.
    pub(super) fn run<W: io::Write>(&mut self, terminal: &mut Terminal<CrosstermBackend<W>>) {
        while !self.state.should_quit {
            while let Ok(event) = self.events.try_recv() {
                self.on_engine_event(event);
            }
            while let Some(reply) = self.worker.try_recv() {
                self.on_reply(reply);
            }
            self.retry_if_due();
            while let Some(event) = self.downloader.try_recv() {
                self.on_download(event);
            }
            while let Some(event) = tools::next_event() {
                self.on_tool_event(event);
            }
            while let Some(cover) = self.covers.try_recv() {
                self.on_cover(cover);
            }
            while let Some(action) = self.media_controls.try_recv() {
                self.on_media_action(action);
            }
            self.sync_preload();
            self.state.expire_toast(Instant::now());

            let status = self.publish_status();
            self.sync_preview_cover(&status);
            if let Err(err) = self.draw(terminal, &status) {
                logging::error("tui", &format!("draw failed: {err}"));
                break;
            }
            if let Err(err) = self.handle_input(&status) {
                logging::error("tui", &format!("input error: {err}"));
                break;
            }
        }
        self.finish();
    }

    fn text(&self) -> &'static Text {
        i18n::text(self.state.language)
    }

    fn start_track(&mut self, track: TrackInfo) {
        start_track(
            &self.library,
            &self.worker,
            &mut self.state,
            &mut self.play_ctrl,
            track,
        );
    }

    fn toggle_play(&mut self) {
        toggle_play(
            &self.engine,
            &self.library,
            &self.worker,
            &mut self.state,
            &mut self.play_ctrl,
        );
    }

    fn on_play_failure(&mut self, outcome: FailureOutcome) {
        apply_failure_outcome(
            outcome,
            &self.library,
            &self.worker,
            &mut self.state,
            &mut self.play_ctrl,
        );
    }

    /// Tries a track again once its pause is over.
    fn retry_if_due(&mut self) {
        let due = self.play_ctrl.take_due_retry(Instant::now());
        let Some((job, attempt, max_attempts, title)) = due else {
            return;
        };
        let t = self.text();
        self.state.starting_message = Some(format!(
            "{} ({attempt}/{max_attempts}): {title}…",
            t.busy_retrying
        ));
        self.worker.send(job);
    }

    fn on_cover(&mut self, loaded: CoverLoaded) {
        match loaded.slot {
            CoverSlot::NowPlaying => {
                if self
                    .active_ref
                    .as_ref()
                    .is_some_and(|r| CoverKey::Track(r.clone()) == loaded.key)
                {
                    self.cover_protocols.now_playing = loaded.protocol;
                }
            }
            CoverSlot::Preview => {
                if self.last_preview_key.as_ref() == Some(&loaded.key) {
                    self.cover_protocols.preview = loaded.protocol;
                }
            }
            CoverSlot::Detail => {
                if let Overlay::TrackInfo { track, .. } = &self.state.overlay
                    && CoverKey::Track(track.track_ref.clone()) == loaded.key
                {
                    self.cover_protocols.detail = loaded.protocol;
                }
            }
        }
    }

    fn on_media_action(&mut self, action: MediaAction) {
        match action {
            MediaAction::Play if self.engine.status().state != PlaybackState::Stopped => {
                self.engine.send(Command::Play);
            }
            MediaAction::Pause => self.engine.send(Command::Pause),
            MediaAction::Play | MediaAction::PlayPause => {
                self.toggle_play();
            }
            MediaAction::Stop => {
                let new_gen = self.play_ctrl.cancel();
                self.worker.set_play_generation(new_gen);
                self.state.starting_message = None;
                self.engine.send(Command::Stop);
            }
            MediaAction::Next => {
                if let Some(next) = self.state.queue.next_manual().cloned() {
                    self.start_track(next);
                }
            }
            MediaAction::Previous => {
                if let Some(prev) = self.state.queue.prev().cloned() {
                    self.start_track(prev);
                }
            }
            MediaAction::Seek(offset_us) => {
                let status = self.engine.status();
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
                self.engine.send(Command::Seek(clamped));
            }
            MediaAction::SetPosition(pos) => {
                let clamped = clamp_seek(pos, self.engine.status().duration);
                self.engine.send(Command::Seek(clamped));
            }
            MediaAction::SetVolume(vol) => self.engine.send(Command::SetVolume(vol)),
            MediaAction::Quit => self.state.should_quit = true,
        }
    }

    /// Keeps the engine's preload in step with the queue: track changes,
    /// reordering, shuffle, repeat and "play next" all change what comes next.
    fn sync_preload(&mut self) {
        // While a track is starting, the only useful preload is that track.
        let wanted = match &self.play_ctrl.pending {
            Some(pending) if self.preload_for.as_ref() == Some(&pending.track.track_ref) => {
                Some(pending.track.clone())
            }
            None if self.active_ref.is_some() => self.state.queue.peek_next().cloned(),
            _ => None,
        };
        let wanted_ref = wanted.as_ref().map(|tr| tr.track_ref.clone());
        if wanted_ref != self.preload_for {
            self.engine.send(Command::ClearPreload);
            self.preload_for = wanted_ref;
            if let Some(mut track) = wanted {
                let local_override =
                    resolve_local_override(&self.library, &mut self.state, &mut track);
                attach_stored_gain(&self.library, &mut track, local_override.as_deref());
                self.worker.send(Job::PreResolve {
                    track,
                    local_override,
                });
            }
        }
    }

    /// Reads the state of the engine, and passes it on to the meters, to the
    /// saved queue and to the desktop.
    fn publish_status(&mut self) -> Status {
        let mut status = self.engine.status();
        self.state.starting = self
            .play_ctrl
            .pending
            .as_ref()
            .map(|p| Box::new(p.track.clone()));
        let shape = (self.state.queue.len(), self.state.queue.current_index());
        if shape != self.saved_shape
            || (status.state == PlaybackState::Playing
                && self.last_queue_save.elapsed() >= POSITION_SAVE_INTERVAL)
        {
            self.saved_shape = shape;
            self.last_queue_save = Instant::now();
            self.save_queue(&status);
        }
        // Show the track left in the previous session as paused.
        if status.track.is_none()
            && let Some(position) = self.state.resume
            && let Some(track) = self.state.queue.current()
        {
            status.state = PlaybackState::Paused;
            status.position = position;
            status.duration = track.duration;
            status.track = Some(track.clone());
        }
        self.meters
            .update(self.engine.meters(), status.state == PlaybackState::Playing);
        let can_next = self.state.queue.peek_next().is_some();
        let can_prev = self.state.queue.current_index().is_some_and(|i| i > 0)
            || (self.state.queue.repeat() == RepeatMode::All && !self.state.queue.is_empty());
        let mut snapshot = MediaSnapshot::from_status(&status, can_next, can_prev);
        if let Some(track) = &self.state.starting {
            // Desktop players show the next track right away, like the TUI.
            snapshot.state = PlaybackState::Loading;
            snapshot.position = Duration::ZERO;
            snapshot.duration = track.duration;
            snapshot.track = Some((**track).clone());
        }
        self.media_controls.update(snapshot);
        status
    }

    /// Asks for the cover of the highlighted track or album when it changes.
    fn sync_preview_cover(&mut self, status: &Status) {
        let preview_target = self.state.preview_target(status.track.as_ref());
        let new_preview_key = preview_target.as_ref().map(PreviewTarget::key);
        if new_preview_key != self.last_preview_key {
            self.last_preview_key = new_preview_key;
            self.cover_protocols.preview = None;
            if let Some(target) = &preview_target {
                let (title, sub) = target.caption_parts();
                self.cover_protocols.preview_title = Some(title);
                self.cover_protocols.preview_subtitle = Some(sub);
            } else {
                self.cover_protocols.preview_title = None;
                self.cover_protocols.preview_subtitle = None;
            }
            if let Some(target) = preview_target {
                match target {
                    PreviewTarget::Track(track) => {
                        self.covers.request_track(CoverSlot::Preview, *track);
                    }
                    PreviewTarget::Album { cover_url, .. } => {
                        self.covers.request_url(CoverSlot::Preview, cover_url);
                    }
                }
            }
        }
    }

    fn draw<W: io::Write>(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<W>>,
        status: &Status,
    ) -> io::Result<()> {
        terminal.draw(|f| {
            ui::draw(
                f,
                &self.state,
                status,
                &self.meters,
                &mut self.cover_protocols,
            );
        })?;
        Ok(())
    }

    /// 20 times per second while something moves, 4 when idle or without
    /// meters, to save battery.
    fn poll_timeout(&self, status: &Status) -> Duration {
        if (self.state.show_meters
            && (status.state == PlaybackState::Playing || !self.meters.is_idle()))
            || self.state.starting.is_some()
            || self.state.busy_message().is_some()
            || !self.state.pending_downloads.is_empty()
        {
            ACTIVE_TICK_RATE
        } else {
            IDLE_TICK_RATE
        }
    }

    /// Waits a moment for a key, and carries it out.
    fn handle_input(&mut self, status: &Status) -> io::Result<()> {
        if !event::poll(self.poll_timeout(status))? {
            return Ok(());
        }
        if let TermEvent::Key(key) = event::read()?
            && matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
        {
            let mut ctx = KeyCtx {
                engine: &self.engine,
                library: &self.library,
                worker: &self.worker,
                downloader: &self.downloader,
                covers: &self.covers,
                cover_protocols: &mut self.cover_protocols,
                config: &self.config,
                play_ctrl: &mut self.play_ctrl,
                session_language_override: &mut self.session_language_override,
            };
            handle_key(key, &mut self.state, &mut ctx);
        }
        Ok(())
    }

    /// Saves the queue with the position of its current track.
    fn save_queue(&mut self, status: &Status) {
        let playing_current = status
            .track
            .as_ref()
            .zip(self.state.queue.current())
            .is_some_and(|(playing, current)| playing.track_ref == current.track_ref);
        let position = if let Some(position) = self.play_ctrl.start_at.or(self.state.resume) {
            position
        } else if playing_current {
            status.position
        } else {
            Duration::ZERO
        };
        if let Err(err) = self.queue_saver.save(&self.state.queue, position) {
            logging::warn("session", &format!("cannot save the queue: {err}"));
        }
    }

    fn finish(&mut self) {
        let status = self.engine.status();
        let session = SessionState {
            volume: status.volume,
            repeat: self.state.queue.repeat(),
            shuffle: self.state.queue.shuffle(),
            language: self.session_language_override,
            view_sorts: self.state.view_sorts.clone(),
            show_meters: self.state.show_meters,
        };
        self.save_queue(&status);
        tools::stop();
        if let Err(err) = session.save_default() {
            logging::warn("session", &format!("cannot persist session state: {err}"));
        }
        self.engine.send(Command::Stop);
    }
}
