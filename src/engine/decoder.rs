//! The engine thread: commands, demux/decode, normalization, ring writes,
//! preloading of the next track, gapless transitions and loudness metering.
//!
//! This thread may block (disk, waiting for network data after a seek); the
//! real-time callback never waits for it. What needs data that may not have
//! been downloaded yet (opening a track, seeking in a stream) runs on separate
//! threads, so commands are always answered.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{
    FormatOptions, FormatReader, SeekMode, SeekTo, SeekedTo, TrackType,
};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};

use super::output::{OutputBackend, OutputStream, StreamSpec};
use super::render::{Controls, Renderer};
use super::ring::{RingShared, SampleWriter, ring};
use super::{
    Command, Event, Msg, PendingSwitch, PlaybackState, Playing, RING_DURATION, Shared,
    inside_track, moved,
};
use crate::dsp::gain::{self, Normalization};
use crate::dsp::loudness::LoudnessMeter;
use crate::error::{Error, Result};
use crate::logging;
use crate::source::helper::HelperReader;
use crate::source::identify::{self, Content, has_extension};
use crate::source::{self, Download, NetSource, StreamRefresh};
use crate::types::{GainOrigin, MediaInput, MediaRequest, StreamFormat, TrackInfo, TrackRef};

/// How long to wait for ring space before trying again.
const RING_POLL: Duration = Duration::from_millis(40);
/// Idle wait when there is nothing to decode (commands still wake us).
const IDLE_POLL: Duration = Duration::from_millis(500);
/// Wait while the last samples of a track are being played.
const DRAIN_POLL: Duration = Duration::from_millis(20);
/// A pause longer than this also stops the output stream.
const REST_AFTER: Duration = Duration::from_secs(3);
/// Network inputs: bytes that must be buffered ahead before decoding, so a
/// stall becomes an interruptible wait instead of a blocked read.
const NET_READY_BYTES: u64 = 64 * 1024;
/// Wait for network data.
const NET_POLL: Duration = Duration::from_millis(20);
/// After losing the output device: attempts to open one again, and the time
/// between them (the system needs a moment to choose another device).
const REOPEN_ATTEMPTS: u32 = 6;
const REOPEN_POLL: Duration = Duration::from_millis(500);
/// An output that fails sooner than this did not really work.
const OUTPUT_SETTLED: Duration = Duration::from_secs(3);
/// Formats beyond these come from damaged files, and would only ask for
/// absurd amounts of memory.
const MAX_SAMPLE_RATE: u32 = 768_000;
const MAX_CHANNELS: usize = 32;
/// Half of 48 kHz: the rest comes from what Symphonia ignores.
const HE_AAC_MAX_RATE: u32 = 24_000;
/// Names of files made only of MPEG frames.
const BARE_EXTENSIONS: &[&str] = &["mp3", "mp2", "mp1", "mpa", "mpga", "aac", "adts"];

/// Symphonia codecs plus Opus through system libopus.
fn codecs() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
        registry
    })
}

/// A track opened and ready to decode: input, demuxer and decoder. Built by
/// [`open_track`] on any thread (it is `Send`).
pub(super) struct OpenedTrack {
    info: TrackInfo,
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    format: StreamFormat,
    duration: Option<Duration>,
    net: Option<Arc<dyn NetSource>>,
    audio: Option<Download>,
}

impl OpenedTrack {
    fn spec(&self) -> StreamSpec {
        StreamSpec {
            sample_rate: self.format.sample_rate,
            channels: self.format.channels,
        }
    }

    /// MPEG frames without a container: found by chance, perhaps.
    fn is_bare(&self) -> bool {
        matches!(
            self.reader.format_info().short_name,
            "mp1" | "mp2" | "mp3" | "aac"
        )
    }

    /// HE-AAC keeps the high frequencies apart, and Symphonia ignores them.
    /// The file may not declare it, but its rate is always a low one.
    fn may_lack_treble(&self) -> bool {
        self.format.codec == "aac" && self.format.sample_rate <= HE_AAC_MAX_RATE
    }
}

/// Opens the input of `request` and prepares its decoder. Blocking (disk,
/// network, HLS download): never call it from the real-time thread.
///
/// What musicah does not read, or reads badly, goes through ffmpeg.
pub(super) fn open_track(request: MediaRequest) -> Result<OpenedTrack> {
    let MediaInput::File(path) = &request.input else {
        return open_native(request);
    };
    let path = path.clone();
    let content = identify::content(&path)?;
    if matches!(content, Content::Rare | Content::Dsd) {
        return open_with_helper(request, &path, content);
    }
    let info = request.info.clone();
    let by_helper = |input| open_with_helper(MediaRequest { info, input }, &path, content);
    let input = request.input.clone();
    match open_native(request) {
        Ok(opened) if content == Content::Unknown && opened.is_bare() => match by_helper(input) {
            // Without a second opinion, only the name can tell.
            Err(Error::NoFfmpeg) if has_extension(&path, BARE_EXTENSIONS) => Ok(opened),
            other => other,
        },
        Ok(opened) if opened.may_lack_treble() => by_helper(input).or(Ok(opened)),
        Ok(opened) => Ok(opened),
        // About a damaged file, the first error says more.
        Err(error) => by_helper(input).map_err(|_| error),
    }
}

/// Opens a file through ffmpeg.
fn open_with_helper(request: MediaRequest, path: &Path, content: Content) -> Result<OpenedTrack> {
    let (reader, description) = HelperReader::open(path, content == Content::Dsd)?;
    let mut opened = prepare(request.info, Box::new(reader), description.duration)?;
    if let Some(codec) = description.codec {
        opened.format.codec = codec;
    }
    // Those of the samples in the pipe mean nothing.
    opened.format.bits_per_sample = None;
    Ok(opened)
}

fn open_native(request: MediaRequest) -> Result<OpenedTrack> {
    let opened = source::open(&request.input)?;
    let reader = symphonia::default::get_probe().probe(
        &opened.hint,
        opened.stream,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    let mut track = prepare(request.info, reader, opened.duration_hint)?;
    track.net = opened.net;
    track.audio = opened.audio;
    Ok(track)
}

/// Prepares the decoder for the audio of `reader`. A duration known by the
/// source (HLS EXTINF sum) wins: in fragmented MP4 the track only describes
/// the first fragment.
fn prepare(
    info: TrackInfo,
    reader: Box<dyn FormatReader>,
    known_duration: Option<Duration>,
) -> Result<OpenedTrack> {
    let track = reader
        .default_track(TrackType::Audio)
        .ok_or_else(|| Error::Media("no audio track".into()))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| Error::Media("missing audio codec parameters".into()))?;
    let decoder = codecs().make_audio_decoder(params, &AudioDecoderOptions::default())?;
    let sample_rate = params
        .sample_rate
        .ok_or_else(|| Error::Media("unknown sample rate".into()))?;
    let channels = params.channels.as_ref().map_or(0, |c| c.count());
    if channels == 0 {
        return Err(Error::Media("unknown channel layout".into()));
    }
    if sample_rate == 0 || sample_rate > MAX_SAMPLE_RATE || channels > MAX_CHANNELS {
        return Err(Error::Media(format!(
            "impossible audio format: {sample_rate} Hz, {channels} channels"
        )));
    }
    let format = StreamFormat {
        codec: decoder.codec_info().short_name.to_string(),
        sample_rate,
        channels: channels as u16,
        bits_per_sample: params.bits_per_sample,
    };
    let duration =
        known_duration.or_else(
            || match (track.num_frames, track.time_base, track.duration) {
                (Some(frames), _, _) => Some(Duration::from_secs_f64(
                    frames as f64 / f64::from(sample_rate),
                )),
                (None, Some(tb), Some(d)) => tb
                    .calc_duration(d)
                    .map(|t| Duration::from_secs_f64(t.as_secs_f64().max(0.0))),
                _ => info.duration,
            },
        );
    let track_id = track.id;
    let time_base = track.time_base;
    Ok(OpenedTrack {
        info,
        reader,
        decoder,
        track_id,
        time_base,
        format,
        duration,
        net: None,
        audio: None,
    })
}

struct Output {
    stream: Box<dyn OutputStream>,
    running: bool,
    writer: SampleWriter,
    ring: Arc<RingShared>,
    spec: StreamSpec,
    opened_at: Instant,
    last_used: Instant,
}

impl Output {
    fn set_running(&mut self, running: bool) {
        if self.running == running {
            return;
        }
        self.running = running;
        if let Err(e) = self.stream.set_running(running) {
            logging::warn("engine", &format!("output stream: {e}"));
            self.ring.set_output_lost();
        }
    }

    /// Wakes the stream, if a long pause had stopped it.
    fn wake(&mut self) {
        self.last_used = Instant::now();
        self.set_running(true);
    }
}

/// The track being decoded.
struct Track {
    info: TrackInfo,
    /// `None` while a thread is seeking with it.
    reader: Option<Box<dyn FormatReader>>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    sample_rate: u32,
    channels: usize,
    /// Linear normalization gain applied to decoded samples.
    gain: f32,
    /// Frames still to drop after an accurate seek.
    skip_frames: u64,
    /// The demuxer has no more packets.
    input_done: bool,
    /// Something was decoded.
    has_audio: bool,
    /// Download state, for network inputs.
    net: Option<Arc<dyn NetSource>>,
    /// Measures loudness when the track has none; dropped on seek or error,
    /// so a result always covers the whole track.
    meter: Option<LoudnessMeter>,
}

impl Track {
    fn new(opened: OpenedTrack, norm: &Normalization) -> (Self, Playing) {
        let OpenedTrack {
            info,
            reader,
            decoder,
            track_id,
            time_base,
            format,
            duration,
            net,
            audio,
        } = opened;
        let gain = gain::track_gain(&info.gain, norm);
        let meter = (info.gain.origin == GainOrigin::Unknown)
            .then(|| LoudnessMeter::new(format.sample_rate, format.channels).ok())
            .flatten();
        let playing = Playing {
            info: info.clone(),
            format: format.clone(),
            duration,
            gain_db: gain::linear_to_db(gain),
            audio,
        };
        let track = Track {
            info,
            reader: Some(reader),
            decoder,
            track_id,
            time_base,
            sample_rate: format.sample_rate,
            channels: usize::from(format.channels),
            gain,
            skip_frames: 0,
            input_done: false,
            has_audio: false,
            net,
            meter,
        };
        (track, playing)
    }

    fn ts_to_frames(&self, ts: Timestamp) -> u64 {
        match self.time_base {
            Some(tb) => tb.calc_time(ts).map_or(0, |t| {
                (t.as_secs_f64().max(0.0) * f64::from(self.sample_rate)).round() as u64
            }),
            None => ts.get().max(0) as u64,
        }
    }

    fn closed(&self) -> bool {
        self.net.as_ref().is_some_and(|net| net.closed())
    }

    /// Ends the download, also for a thread that is waiting for its data.
    fn close(&self) {
        if let Some(net) = &self.net {
            net.close();
        }
    }

    /// Marks the end of the input; `clean` is false after an error. The
    /// ring's end-of-input flag is set later by `end_of_track`, only when no
    /// gapless successor follows: setting it and clearing it again would let
    /// the callback see a phantom end and count a false underrun.
    fn end_input(&mut self, clean: bool) {
        self.input_done = true;
        if !clean {
            self.meter = None;
        }
    }
}

/// What the loop should do after one step of work.
enum Next {
    Continue,
    Wait(Duration),
}

/// The track requested by `Command::Load`, while a thread opens it.
struct Loading {
    token: u64,
    id: u64,
    info: TrackInfo,
    paused: bool,
    /// Seek received in the meantime.
    seek: Option<Duration>,
}

/// The next track, while a thread opens it.
struct Preloading {
    token: u64,
    track_ref: TrackRef,
}

/// A thread is moving the demuxer of the current track.
struct Seeking {
    token: u64,
    target: Duration,
    /// Seek received in the meantime.
    next: Option<Duration>,
}

/// Playback interrupted by the loss of the output device.
struct LostOutput {
    spec: StreamSpec,
    position: Duration,
    retry_at: Instant,
}

/// Moves `reader` to `time`. It is lost if the demuxer panics.
fn seek_reader(mut reader: Box<dyn FormatReader>, track_id: u32, time: Time) -> SeekOutcome {
    catch_unwind(AssertUnwindSafe(move || {
        let to = SeekTo::Time {
            time,
            track_id: Some(track_id),
        };
        let result = reader
            .seek(SeekMode::Accurate, to)
            .map_err(|e| e.to_string());
        SeekOutcome {
            reader: Some(reader),
            result,
        }
    }))
    .unwrap_or_else(|_| SeekOutcome {
        reader: None,
        result: Err("malformed audio file".into()),
    })
}

/// What comes back from [`seek_reader`].
pub(super) struct SeekOutcome {
    reader: Option<Box<dyn FormatReader>>,
    result: std::result::Result<SeekedTo, String>,
}

struct Player {
    backend: Box<dyn OutputBackend>,
    events: Sender<Event>,
    /// Our own inbox, for the opening threads to report back.
    inbox: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    controls: Arc<Controls>,
    norm: Normalization,
    output: Option<Output>,
    track: Option<Track>,
    /// Decoded samples not yet in the ring, from `pending_pos`.
    pending: Vec<f32>,
    pending_pos: usize,
    /// Last opening thread started; results nobody waits for are dropped.
    last_token: u64,
    loading: Option<Loading>,
    preloading: Option<Preloading>,
    /// Next track, opened and ready.
    preloaded: Option<OpenedTrack>,
    seeking: Option<Seeking>,
    lost_output: Option<LostOutput>,
    /// Outputs that failed in a row, while opening or right after.
    output_failures: u32,
}

pub(super) fn run(
    inbox_rx: Receiver<Msg>,
    inbox: Sender<Msg>,
    events: Sender<Event>,
    backend: Box<dyn OutputBackend>,
    shared: Arc<Mutex<Shared>>,
    controls: Arc<Controls>,
) {
    let mut player = Player {
        backend,
        events,
        inbox,
        shared,
        controls,
        norm: Normalization::default(),
        output: None,
        track: None,
        pending: Vec::new(),
        pending_pos: 0,
        last_token: 0,
        loading: None,
        preloading: None,
        preloaded: None,
        seeking: None,
        lost_output: None,
        output_failures: 0,
    };
    loop {
        // Messages first, so commands are never delayed by decoding.
        loop {
            match inbox_rx.try_recv() {
                Ok(Msg::Cmd(Command::Shutdown)) => return player.stop(false),
                Ok(msg) => player.handle(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return player.stop(false),
            }
        }
        if let Next::Wait(timeout) = player.step() {
            let timeout = player.rest(timeout);
            match inbox_rx.recv_timeout(timeout) {
                Ok(Msg::Cmd(Command::Shutdown)) | Err(RecvTimeoutError::Disconnected) => {
                    return player.stop(false);
                }
                Ok(msg) => player.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl Player {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn set_state(&self, state: PlaybackState) {
        self.shared.lock().unwrap().state = state;
    }

    fn handle(&mut self, msg: Msg) {
        // Even a seek during a pause needs it, to drop the samples in the ring.
        if let Some(out) = &mut self.output {
            out.wake();
        }
        let cmd = match msg {
            Msg::Cmd(cmd) => cmd,
            Msg::Opened { token, result } => return self.opened(token, result),
            Msg::Sought { token, outcome } => return self.sought(token, outcome),
        };
        match cmd {
            Command::Load {
                id,
                request,
                paused,
            } => self.load(id, *request, paused),
            Command::Preload(request) => self.preload(*request),
            Command::ClearPreload => self.clear_preload(),
            Command::Play => self.set_paused(false),
            Command::Pause => self.set_paused(true),
            Command::TogglePause => {
                let paused = self
                    .loading
                    .as_ref()
                    .map_or(self.controls.paused(), |l| l.paused);
                self.set_paused(!paused);
            }
            Command::Stop => self.stop(true),
            Command::Seek(pos) => self.seek(pos),
            Command::SeekBy(offset) => self.seek_by(offset),
            Command::SetVolume(v) => self.controls.set_volume(v),
            Command::SetNormalization(norm) => {
                self.norm = norm;
                if let Some(t) = &mut self.track {
                    t.gain = gain::track_gain(&t.info.gain, &norm);
                    if let Some(playing) = &mut self.shared.lock().unwrap().playing {
                        playing.gain_db = gain::linear_to_db(t.gain);
                    }
                }
            }
            Command::Shutdown => unreachable!("handled by the loop"),
        }
    }

    /// During a pause there is nothing to do until the next command: waits
    /// longer than `timeout`, and after a while stops the output too.
    fn rest(&mut self, timeout: Duration) -> Duration {
        if !self.controls.paused() {
            return timeout;
        }
        if let Some(out) = &mut self.output
            && out.last_used.elapsed() >= REST_AFTER
        {
            out.set_running(false);
        }
        timeout.max(IDLE_POLL)
    }

    fn set_paused(&mut self, paused: bool) {
        if let Some(loading) = &mut self.loading {
            loading.paused = paused;
            return;
        }
        if self.track.is_none() {
            return;
        }
        self.controls.set_paused(paused);
        self.set_state(if paused {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        });
    }

    /// Drops the track, the preload and the output stream.
    fn stop(&mut self, notify: bool) {
        self.clear_preload();
        self.loading = None;
        self.lost_output = None;
        self.drop_track();
        self.output = None;
        self.pending.clear();
        {
            let mut s = self.shared.lock().unwrap();
            s.state = PlaybackState::Stopped;
            s.set_ring(None);
            s.playing = None;
            s.pending_switch = None;
            s.net = None;
        }
        if notify {
            self.emit(Event::Stopped);
        }
    }

    fn drop_track(&mut self) {
        self.seeking = None;
        if let Some(track) = self.track.take() {
            track.close();
        }
    }

    // ---------------------------------------------------------------------
    // Opening tracks

    /// Replaces the current track. Reuses the preload if it is the same one.
    fn load(&mut self, id: u64, request: MediaRequest, paused: bool) {
        let track_ref = &request.info.track_ref;
        self.loading = None;
        self.lost_output = None;
        if let Some(mut opened) = self.preloaded.take_if(|p| p.info.track_ref == *track_ref) {
            self.clear_preload();
            opened.info = request.info;
            return self.start_loaded(id, opened, paused);
        }

        let info = request.info.clone();
        let token = match self.preloading.take_if(|p| p.track_ref == *track_ref) {
            Some(preloading) => preloading.token,
            None => self.open_in_background(request),
        };
        self.clear_preload();
        self.loading = Some(Loading {
            token,
            id,
            info,
            paused,
            seek: None,
        });

        // What is in the ring plays out; the silence that follows is not a
        // dropout.
        self.drop_track();
        self.pending.clear();
        if let Some(out) = &self.output {
            out.writer.set_end_of_input(true);
        }
        let mut s = self.shared.lock().unwrap();
        s.state = PlaybackState::Loading;
        s.pending_switch = None;
        s.net = None;
    }

    fn preload(&mut self, request: MediaRequest) {
        self.clear_preload();
        let track_ref = request.info.track_ref.clone();
        let token = self.open_in_background(request);
        self.preloading = Some(Preloading { token, track_ref });
    }

    /// Opens a track on its own thread, which answers with [`Msg::Opened`].
    fn open_in_background(&mut self, request: MediaRequest) -> u64 {
        self.last_token += 1;
        let token = self.last_token;
        let inbox = self.inbox.clone();
        let spawned = thread::Builder::new()
            .name("musicah-open".into())
            .spawn(move || {
                // A demuxer may panic on a malformed file: that is one track
                // that cannot be played, not the end of the music.
                let result = catch_unwind(AssertUnwindSafe(|| open_track(request)))
                    .unwrap_or_else(|_| Err(Error::Media("malformed audio file".into())))
                    .map(Box::new);
                let _ = inbox.send(Msg::Opened { token, result });
            });
        if let Err(e) = spawned {
            let _ = self.inbox.send(Msg::Opened {
                token,
                result: Err(e.into()),
            });
        }
        token
    }

    fn opened(&mut self, token: u64, result: Result<Box<OpenedTrack>>) {
        if let Some(loading) = self.loading.take_if(|l| l.token == token) {
            match result {
                Ok(mut opened) => {
                    opened.info = loading.info;
                    self.start_loaded(loading.id, *opened, loading.paused);
                    if let Some(position) = loading.seek {
                        self.seek(position);
                    }
                }
                Err(error) => self.load_failed(loading.id, error),
            }
        } else if let Some(preloading) = self.preloading.take_if(|p| p.token == token) {
            match result {
                Ok(opened) => self.preloaded = Some(*opened),
                Err(error) => {
                    self.emit(Event::PreloadFailed {
                        track_ref: preloading.track_ref,
                        error,
                    });
                }
            }
        }
    }

    fn start_loaded(&mut self, id: u64, opened: OpenedTrack, paused: bool) {
        self.output_failures = 0;
        self.drop_track();
        if let Err(e) = self.start_track(opened, paused, Some(id)) {
            self.load_failed(id, e);
        }
    }

    fn load_failed(&mut self, id: u64, error: Error) {
        self.stop(false);
        self.emit(Event::LoadFailed { id, error });
    }

    /// Forgets any preload; a result still on its way will be ignored.
    fn clear_preload(&mut self) {
        self.preloading = None;
        self.preloaded = None;
    }

    /// Reports the expiry of the track's URL as soon as the download meets
    /// it, while there is still audio in the buffer.
    fn watch_expiry(&self, track: &Track) {
        let Some(net) = &track.net else { return };
        let events = self.events.clone();
        let track_ref = track.info.track_ref.clone();
        let source = Arc::downgrade(net);
        net.on_expired(Box::new(move || {
            if let Some(net) = source.upgrade() {
                let refresh = StreamRefresh::new(net);
                let _ = events.send(Event::StreamExpired {
                    track_ref: track_ref.clone(),
                    refresh,
                });
            }
        }));
    }

    // ---------------------------------------------------------------------
    // Starting tracks

    /// Starts `opened` now: reuses the stream when the format matches
    /// (flush), otherwise reopens it at the track's native rate (PipeWire
    /// resamples if it must). `load` is the command it answers, if the engine
    /// did not move on by itself.
    fn start_track(&mut self, opened: OpenedTrack, paused: bool, load: Option<u64>) -> Result<()> {
        self.pending.clear();
        let spec = opened.spec();
        self.controls.set_paused(paused);
        let first_sample = match &mut self.output {
            Some(out) if out.spec == spec && !out.ring.output_lost() => out.writer.flush(),
            _ => {
                self.open_output(spec)?;
                0
            }
        };
        let (track, playing) = Track::new(opened, &self.norm);
        self.watch_expiry(&track);
        {
            let mut s = self.shared.lock().unwrap();
            s.timeline.reset(first_sample, 0);
            s.pending_switch = None;
            s.net = track.net.clone();
            s.playing = Some(playing.clone());
            s.state = if paused {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
        }
        self.track = Some(track);
        let playing = Box::new(playing);
        self.emit(match load {
            Some(id) => Event::Loaded { id, playing },
            None => Event::Advanced(playing),
        });
        Ok(())
    }

    fn open_output(&mut self, spec: StreamSpec) -> Result<()> {
        self.output = None;
        let channels = usize::from(spec.channels);
        let frames = (RING_DURATION.as_secs_f64() * f64::from(spec.sample_rate)).ceil() as usize;
        let (writer, reader, ring) = ring(frames, channels);
        let renderer = Renderer::new(reader, self.controls.clone(), spec.sample_rate);
        let stream = self.backend.open(spec, renderer, ring.clone())?;
        {
            let mut s = self.shared.lock().unwrap();
            s.set_ring(Some(ring.clone()));
            s.timeline.reset(0, 0);
        }
        self.output = Some(Output {
            stream,
            running: true,
            writer,
            ring,
            spec,
            opened_at: Instant::now(),
            last_used: Instant::now(),
        });
        Ok(())
    }

    /// The output device is gone: remembers where playback was.
    fn output_lost(&mut self, spec: StreamSpec, opened_at: Instant) {
        self.output = None;
        if opened_at.elapsed() < OUTPUT_SETTLED {
            self.output_failures += 1;
        } else {
            self.output_failures = 0;
        }
        let mut s = self.shared.lock().unwrap();
        let position = s.position().0;
        let switch = s.pending_switch.take();
        drop(s);
        let position = match switch {
            // The next track was about to be heard.
            Some(switch) => {
                self.advance(switch);
                Duration::ZERO
            }
            None => position,
        };
        let wait = if self.output_failures > 0 {
            REOPEN_POLL
        } else {
            Duration::ZERO
        };
        self.lost_output = Some(LostOutput {
            spec,
            position,
            retry_at: Instant::now() + wait,
        });
    }

    /// Resumes playback on whatever output the system offers now.
    fn reopen_output(&mut self, mut lost: LostOutput) -> Next {
        if self.track.is_none() {
            return Next::Continue;
        }
        let wait = lost.retry_at.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            self.lost_output = Some(lost);
            return Next::Wait(wait);
        }
        let opened = if self.output_failures >= REOPEN_ATTEMPTS {
            Err(Error::Output("the audio output keeps failing".into()))
        } else {
            self.open_output(lost.spec)
        };
        if let Err(e) = opened {
            self.output_failures += 1;
            if self.output_failures >= REOPEN_ATTEMPTS {
                self.stop(false);
                self.emit(Event::Error(e.to_string()));
                return Next::Continue;
            }
            lost.retry_at = Instant::now() + REOPEN_POLL;
            self.lost_output = Some(lost);
            return Next::Continue;
        }
        // A seek in progress decides the position when it is done.
        if self.seeking.is_none() {
            self.seek(lost.position);
        }
        Next::Continue
    }

    /// Gapless: the next track continues in the same ring right after the
    /// last sample of the current one. Status and `Advanced` follow when the
    /// first new sample is actually played.
    fn switch_gapless(&mut self, opened: OpenedTrack) {
        let Some(out) = &mut self.output else { return };
        let first = out.writer.written_total();
        out.writer.set_end_of_input(false);
        let (track, playing) = Track::new(opened, &self.norm);
        self.watch_expiry(&track);
        let mut s = self.shared.lock().unwrap();
        s.timeline.mark(first, 0);
        s.pending_switch = Some(PendingSwitch {
            sample: first,
            playing,
        });
        s.net = track.net.clone();
        self.track = Some(track);
    }

    /// Promotes a gapless switch once its first sample is being played.
    fn promote_switch(&mut self) {
        let Some(out) = &self.output else { return };
        let read = out.ring.read_total();
        let mut s = self.shared.lock().unwrap();
        let heard = s.pending_switch.take_if(|switch| read >= switch.sample);
        drop(s);
        if let Some(switch) = heard {
            self.advance(switch);
        }
    }

    /// The track after a gapless switch is now the current one.
    fn advance(&self, switch: PendingSwitch) {
        self.shared.lock().unwrap().playing = Some(switch.playing.clone());
        self.emit(Event::Advanced(Box::new(switch.playing)));
    }

    /// Reports the measured loudness of a track decoded to its end.
    fn finish_loudness(&mut self) {
        let Some(track) = &mut self.track else { return };
        let Some(meter) = track.meter.take() else {
            return;
        };
        if let Ok(gain) = meter.finish()
            && gain.origin == GainOrigin::Measured
        {
            let track_ref = track.info.track_ref.clone();
            self.emit(Event::LoudnessMeasured { track_ref, gain });
        }
    }

    // ---------------------------------------------------------------------

    fn seek_by(&mut self, offset: i64) {
        let (from, duration) = if let Some(loading) = &self.loading {
            (loading.seek.unwrap_or_default(), loading.info.duration)
        } else {
            let shared = self.shared.lock().unwrap();
            let duration = shared.playing.as_ref().and_then(|p| p.duration);
            let from = if let Some(seeking) = &self.seeking {
                seeking.next.unwrap_or(seeking.target)
            } else if let Some(lost) = &self.lost_output {
                lost.position
            } else {
                shared.position().0
            };
            (from, duration)
        };
        self.seek(inside_track(moved(from, offset), duration));
    }

    fn seek(&mut self, pos: Duration) {
        if let Some(loading) = &mut self.loading {
            loading.seek = Some(pos);
            return;
        }
        if let Some(seeking) = &mut self.seeking {
            seeking.next = Some(pos);
            return;
        }
        if let Some(lost) = &mut self.lost_output {
            lost.position = pos;
            return;
        }
        // In the last instants before a gapless switch is heard, the position
        // is about a track that is already closed.
        if self.shared.lock().unwrap().pending_switch.is_some() {
            return;
        }
        let Some(time) = Time::try_from_secs_f64(pos.as_secs_f64()) else {
            return;
        };
        let (Some(track), Some(out)) = (&mut self.track, &self.output) else {
            return;
        };
        let Some(reader) = track.reader.take() else {
            return;
        };
        self.last_token += 1;
        let token = self.last_token;
        self.seeking = Some(Seeking {
            token,
            target: pos,
            next: None,
        });
        let track_id = track.track_id;
        if track.net.is_none() {
            return self.sought(token, seek_reader(reader, track_id, time));
        }
        // The silence while the data arrives is not a dropout.
        out.writer.set_end_of_input(true);
        let inbox = self.inbox.clone();
        let spawned = thread::Builder::new()
            .name("musicah-seek".into())
            .spawn(move || {
                let outcome = seek_reader(reader, track_id, time);
                let _ = inbox.send(Msg::Sought { token, outcome });
            });
        if let Err(e) = spawned {
            self.sought(
                token,
                SeekOutcome {
                    reader: None,
                    result: Err(e.to_string()),
                },
            );
        }
    }

    /// A seek is done: playback goes on from there.
    fn sought(&mut self, token: u64, outcome: SeekOutcome) {
        let Some(Seeking { next, .. }) = self.seeking.take_if(|seeking| seeking.token == token)
        else {
            return;
        };
        let Some(track) = &mut self.track else { return };
        track.reader = outcome.reader;
        if let Some(out) = &self.output {
            out.writer.set_end_of_input(false);
        }
        if let Some(position) = next
            && track.reader.is_some()
        {
            return self.seek(position);
        }
        match outcome.result {
            Ok(seeked) => {
                track.decoder.reset();
                track.input_done = false;
                // Nothing may be left to decode after the new position.
                track.has_audio = true;
                // A partial measurement would be wrong: give up on this play.
                track.meter = None;
                let required = track.ts_to_frames(seeked.required_ts);
                let actual = track.ts_to_frames(seeked.actual_ts);
                track.skip_frames = required.saturating_sub(actual);
                self.pending.clear();
                let at = Duration::from_secs_f64(required as f64 / f64::from(track.sample_rate));
                match &mut self.output {
                    Some(out) => {
                        let first = out.writer.flush();
                        self.shared.lock().unwrap().timeline.mark(first, required);
                    }
                    None => {
                        if let Some(lost) = &mut self.lost_output {
                            lost.position = at;
                        }
                    }
                }
                self.emit(Event::Seeked(at));
            }
            // Closed by a command that is about to arrive.
            Err(_) if track.closed() => {}
            Err(message) => self.emit(Event::SeekFailed(message)),
        }
    }

    /// One unit of work: write pending samples, decode one packet, or handle
    /// the end of the track (gapless switch, reopen, or `Ended`).
    fn step(&mut self) -> Next {
        if let Some(lost) = self.lost_output.take() {
            return self.reopen_output(lost);
        }
        if let Some(out) = &self.output
            && out.ring.output_lost()
        {
            let (spec, opened_at) = (out.spec, out.opened_at);
            self.output_lost(spec, opened_at);
            return Next::Continue;
        }
        self.promote_switch();
        let (Some(track), Some(out)) = (&mut self.track, &mut self.output) else {
            return Next::Wait(IDLE_POLL);
        };
        if self.seeking.is_some() {
            return Next::Wait(IDLE_POLL);
        }

        if self.pending_pos < self.pending.len() {
            self.pending_pos += out.writer.write(&self.pending[self.pending_pos..]);
            return if self.pending_pos < self.pending.len() {
                Next::Wait(RING_POLL)
            } else {
                Next::Continue
            };
        }

        if track.input_done {
            return self.end_of_track();
        }

        if track
            .net
            .as_ref()
            .is_some_and(|net| !net.ready_ahead(NET_READY_BYTES))
        {
            return Next::Wait(NET_POLL);
        }
        let Some(reader) = &mut track.reader else {
            track.end_input(false);
            return Next::Continue;
        };
        let packet = match reader.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(SymError::ResetRequired) => return self.end_of_packets(),
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return self.end_of_packets();
            }
            // Closed by a command that is about to arrive.
            Err(_) if track.closed() => return Next::Wait(NET_POLL),
            Err(e) => return self.fail_track(format!("read error: {e}")),
        };
        if packet.track_id != track.track_id {
            return Next::Continue;
        }
        let buf = match track.decoder.decode(&packet) {
            Ok(buf) => buf,
            // A corrupted packet: skip it, like every player does.
            Err(SymError::DecodeError(_)) => return Next::Continue,
            Err(e) => return self.fail_track(format!("decode error: {e}")),
        };
        if buf.spec().rate() != track.sample_rate || buf.spec().channels().count() != track.channels
        {
            return self.fail_track("audio format changed mid-stream (unsupported)".into());
        }
        self.pending.resize(buf.samples_interleaved(), 0.0);
        buf.copy_to_slice_interleaved(&mut self.pending);
        track.has_audio |= buf.frames() > 0;
        let skip = track.skip_frames.min(buf.frames() as u64);
        track.skip_frames -= skip;
        self.pending_pos = skip as usize * track.channels;
        let fresh = &mut self.pending[self.pending_pos..];
        // Loudness is measured before normalization and volume.
        if let Some(meter) = &mut track.meter
            && meter.add_frames(fresh).is_err()
        {
            track.meter = None;
        }
        gain::apply(fresh, track.gain);
        Next::Continue
    }

    /// Nothing more can be read from the current track.
    fn fail_track(&mut self, message: String) -> Next {
        if let Some(track) = &mut self.track {
            track.end_input(false);
        }
        self.emit(Event::Error(message));
        Next::Continue
    }

    fn end_of_packets(&mut self) -> Next {
        if let Some(track) = &mut self.track {
            track.end_input(true);
            if !track.has_audio {
                self.emit(Event::Error("there is no audio in this track".into()));
            }
        }
        Next::Continue
    }

    /// The current track has no more packets.
    fn end_of_track(&mut self) -> Next {
        self.finish_loudness();
        let Some(out) = &self.output else {
            return Next::Wait(IDLE_POLL);
        };
        let spec = out.spec;
        if let Some(next) = self.preloaded.take_if(|next| next.spec() == spec) {
            self.switch_gapless(next);
            return Next::Continue;
        }
        // No gapless successor: the ring may now report its end.
        out.writer.set_end_of_input(true);
        if !out.ring.drained() {
            return Next::Wait(DRAIN_POLL);
        }

        // A different format: the output has to be opened again.
        if let Some(next) = self.preloaded.take() {
            let paused = self.controls.paused();
            if let Err(e) = self.start_track(next, paused, None) {
                self.stop(false);
                self.emit(Event::Error(e.to_string()));
            }
            return Next::Continue;
        }
        if self.preloading.is_some() {
            // The next track is still being opened: wait for it (silence)
            // rather than ending and opening it a second time.
            return Next::Wait(DRAIN_POLL);
        }
        self.track = None;
        self.output = None;
        {
            let mut s = self.shared.lock().unwrap();
            s.state = PlaybackState::Stopped;
            s.set_ring(None);
            s.pending_switch = None;
            s.net = None;
        }
        self.emit(Event::Ended);
        Next::Wait(IDLE_POLL)
    }
}
