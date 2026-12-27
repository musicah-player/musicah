//! The engine thread: commands, demux/decode, normalization, ring writes,
//! preloading of the next track, gapless transitions and loudness metering.
//!
//! This thread may block (disk, network, waiting for ring space); the
//! real-time callback never waits for it. Opening a preloaded track (network
//! download, probe) happens on a separate thread.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};

use super::output::{OutputBackend, OutputStream, StreamSpec};
use super::render::{Controls, Renderer};
use super::ring::{RingShared, SampleWriter, ring};
use super::{Command, Event, Msg, PendingSwitch, PlaybackState, RING_DURATION, Shared};
use crate::dsp::gain::{self, Normalization};
use crate::dsp::loudness::LoudnessMeter;
use crate::error::{Error, Result};
use crate::source::{self, NetSource, StreamRefresh};
use crate::types::{GainOrigin, MediaRequest, StreamFormat, TrackInfo, TrackRef};

/// How long to wait for ring space before trying again.
const RING_POLL: Duration = Duration::from_millis(40);
/// Idle wait when there is nothing to decode (commands still wake us).
const IDLE_POLL: Duration = Duration::from_millis(500);
/// Wait while the last samples of a track are being played.
const DRAIN_POLL: Duration = Duration::from_millis(20);
/// Network inputs: bytes that must be buffered ahead before decoding, so a
/// stall becomes an interruptible wait instead of a blocked read.
const NET_READY_BYTES: u64 = 64 * 1024;
/// Wait for network data.
const NET_POLL: Duration = Duration::from_millis(20);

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
}

impl OpenedTrack {
    fn spec(&self) -> StreamSpec {
        StreamSpec { sample_rate: self.format.sample_rate, channels: self.format.channels }
    }
}

/// Opens the input of `request` and prepares its decoder. Blocking (disk,
/// network, HLS download): never call it from the real-time thread.
pub(super) fn open_track(request: MediaRequest) -> Result<OpenedTrack> {
    let opened = source::open(&request.input)?;
    let net = opened.net.clone();
    let opened_duration = opened.duration_hint;
    let reader = symphonia::default::get_probe().probe(
        &opened.hint,
        opened.stream,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    let track = reader
        .default_track(TrackType::Audio)
        .ok_or_else(|| Error::Media("no audio track".into()))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| Error::Media("missing audio codec parameters".into()))?;
    let decoder = codecs().make_audio_decoder(params, &AudioDecoderOptions::default())?;
    let sample_rate = params.sample_rate.ok_or_else(|| Error::Media("unknown sample rate".into()))?;
    let channels = params.channels.as_ref().map_or(0, |c| c.count());
    if channels == 0 || channels > usize::from(u16::MAX) {
        return Err(Error::Media("unknown channel layout".into()));
    }
    let format = StreamFormat {
        codec: decoder.codec_info().short_name.to_string(),
        sample_rate,
        channels: channels as u16,
        bits_per_sample: params.bits_per_sample,
    };
    // A duration known by the source (HLS EXTINF sum) wins: in fragmented
    // MP4 the track only describes the first fragment.
    let duration = opened_duration.or_else(|| match (track.num_frames, track.time_base, track.duration) {
        (Some(frames), _, _) => Some(Duration::from_secs_f64(frames as f64 / f64::from(sample_rate))),
        (None, Some(tb), Some(d)) => tb.calc_duration(d).map(|t| Duration::from_secs_f64(t.as_secs_f64().max(0.0))),
        _ => request.info.duration,
    });
    let track_id = track.id;
    let time_base = track.time_base;
    Ok(OpenedTrack { info: request.info, reader, decoder, track_id, time_base, format, duration, net })
}

struct Output {
    _stream: Box<dyn OutputStream>,
    writer: SampleWriter,
    ring: Arc<RingShared>,
    spec: StreamSpec,
}

/// The track being decoded.
struct Track {
    info: TrackInfo,
    reader: Box<dyn FormatReader>,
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
    /// Download state, for network inputs.
    net: Option<Arc<dyn NetSource>>,
    /// `StreamExpired` was sent for the current expiry.
    expiry_reported: bool,
    /// Measures loudness when the track has none; dropped on seek or error,
    /// so a result always covers the whole track.
    meter: Option<LoudnessMeter>,
}

impl Track {
    fn new(opened: OpenedTrack, norm: &Normalization) -> Self {
        let OpenedTrack { info, reader, decoder, track_id, time_base, format, net, .. } = opened;
        let gain = gain::track_gain(&info.gain, norm);
        let meter = (info.gain.origin == GainOrigin::Unknown)
            .then(|| LoudnessMeter::new(format.sample_rate, format.channels).ok())
            .flatten();
        Track {
            info,
            reader,
            decoder,
            track_id,
            time_base,
            sample_rate: format.sample_rate,
            channels: usize::from(format.channels),
            gain,
            skip_frames: 0,
            input_done: false,
            net,
            expiry_reported: false,
            meter,
        }
    }

    fn ts_to_frames(&self, ts: Timestamp) -> u64 {
        match self.time_base {
            Some(tb) => tb
                .calc_time(ts)
                .map_or(0, |t| (t.as_secs_f64().max(0.0) * f64::from(self.sample_rate)).round() as u64),
            None => ts.get().max(0) as u64,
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

struct Player {
    backend: Box<dyn OutputBackend>,
    events: Sender<Event>,
    /// Our own inbox, for preload threads to report back.
    inbox: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    controls: Arc<Controls>,
    norm: Normalization,
    output: Option<Output>,
    track: Option<Track>,
    /// Decoded samples not yet in the ring, from `pending_pos`.
    pending: Vec<f32>,
    pending_pos: usize,
    /// Identifies the current preload; results of older ones are dropped.
    preload_token: u64,
    /// Track being opened by a preload thread.
    preloading: Option<TrackRef>,
    /// Next track, opened and ready.
    preloaded: Option<OpenedTrack>,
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
        preload_token: 0,
        preloading: None,
        preloaded: None,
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
            match inbox_rx.recv_timeout(timeout) {
                Ok(Msg::Cmd(Command::Shutdown)) | Err(RecvTimeoutError::Disconnected) => return player.stop(false),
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
        let cmd = match msg {
            Msg::Cmd(cmd) => cmd,
            Msg::Preloaded { token, result } => return self.preload_done(token, result),
        };
        match cmd {
            Command::Load { request, paused } => {
                // A preload belongs to the track that was playing: drop it,
                // unless it is the very track requested now.
                let opened = match self.take_preloaded_for(&request.info.track_ref) {
                    Some(mut opened) => {
                        opened.info = request.info;
                        Ok(opened)
                    }
                    None => {
                        self.clear_preload();
                        self.track = None;
                        self.set_state(PlaybackState::Loading);
                        open_track(*request)
                    }
                };
                if let Err(e) = opened.and_then(|o| self.start_track(o, paused, false)) {
                    self.stop(false);
                    self.emit(Event::Error(e.to_string()));
                }
            }
            Command::Preload(request) => self.preload(*request),
            Command::Play => self.set_paused(false),
            Command::Pause => self.set_paused(true),
            Command::TogglePause => self.set_paused(!self.controls.paused()),
            Command::Stop => self.stop(true),
            Command::Seek(pos) => self.seek(pos),
            Command::SetVolume(v) => self.controls.set_volume(v),
            Command::SetNormalization(norm) => {
                self.norm = norm;
                if let Some(t) = &mut self.track {
                    t.gain = gain::track_gain(&t.info.gain, &norm);
                    self.shared.lock().unwrap().gain_db = gain::linear_to_db(t.gain);
                }
            }
            Command::Shutdown => unreachable!("handled by the loop"),
        }
    }

    fn set_paused(&mut self, paused: bool) {
        if self.track.is_none() {
            return;
        }
        self.controls.set_paused(paused);
        self.set_state(if paused { PlaybackState::Paused } else { PlaybackState::Playing });
    }

    /// Drops the track, the preload and the output stream.
    fn stop(&mut self, notify: bool) {
        self.clear_preload();
        self.track = None;
        self.output = None;
        self.pending.clear();
        self.pending_pos = 0;
        {
            let mut s = self.shared.lock().unwrap();
            s.state = PlaybackState::Stopped;
            s.set_ring(None);
            s.track = None;
            s.format = None;
            s.duration = None;
            s.gain_db = 0.0;
            s.pending_switch = None;
        }
        if notify {
            self.emit(Event::Stopped);
        }
    }

    // ---------------------------------------------------------------------
    // Preloading

    fn preload(&mut self, request: MediaRequest) {
        self.clear_preload();
        let token = self.preload_token;
        self.preloading = Some(request.info.track_ref.clone());
        let inbox = self.inbox.clone();
        let spawned = thread::Builder::new().name("musicah-preload".into()).spawn(move || {
            let track_ref = request.info.track_ref.clone();
            let result = open_track(request).map(Box::new).map_err(|e| (track_ref, e.to_string()));
            let _ = inbox.send(Msg::Preloaded { token, result });
        });
        if let Err(e) = spawned {
            let track_ref = self.preloading.take().expect("just set");
            self.emit(Event::PreloadFailed { track_ref, message: e.to_string() });
        }
    }

    fn preload_done(&mut self, token: u64, result: std::result::Result<Box<OpenedTrack>, (TrackRef, String)>) {
        if token != self.preload_token {
            return; // superseded: dropping it closes its input
        }
        self.preloading = None;
        match result {
            Ok(opened) => self.preloaded = Some(*opened),
            Err((track_ref, message)) => self.emit(Event::PreloadFailed { track_ref, message }),
        }
    }

    /// Forgets any preload; a result still in flight will be ignored.
    fn clear_preload(&mut self) {
        self.preload_token += 1;
        self.preloading = None;
        self.preloaded = None;
    }

    fn take_preloaded_for(&mut self, track_ref: &TrackRef) -> Option<OpenedTrack> {
        if self.preloaded.as_ref().is_some_and(|p| &p.info.track_ref == track_ref) {
            let opened = self.preloaded.take();
            self.clear_preload();
            opened
        } else {
            None
        }
    }

    // ---------------------------------------------------------------------
    // Starting tracks

    /// Starts `opened` now: reuses the stream when the format matches
    /// (flush), otherwise reopens it at the track's native rate (PipeWire
    /// resamples if it must). `advanced`: the engine moved on by itself.
    fn start_track(&mut self, opened: OpenedTrack, paused: bool, advanced: bool) -> Result<()> {
        self.pending.clear();
        self.pending_pos = 0;
        let spec = opened.spec();
        let (format, duration) = (opened.format.clone(), opened.duration);
        self.controls.set_paused(paused);
        let first_sample = match &mut self.output {
            Some(out) if out.spec == spec => out.writer.flush(),
            _ => {
                self.output = None;
                let channels = usize::from(spec.channels);
                let frames = (RING_DURATION.as_secs_f64() * f64::from(spec.sample_rate)).ceil() as usize;
                let (writer, reader, ring_shared) = ring(frames, channels);
                let renderer = Renderer::new(reader, self.controls.clone(), spec.sample_rate);
                let stream = self.backend.open(spec, renderer, ring_shared.clone())?;
                self.output = Some(Output { _stream: stream, writer, ring: ring_shared, spec });
                0
            }
        };
        let ring_shared = self.output.as_ref().map(|o| o.ring.clone());
        let track = Track::new(opened, &self.norm);
        let info = track.info.clone();
        let gain_db = gain::linear_to_db(track.gain);
        self.track = Some(track);
        {
            let mut s = self.shared.lock().unwrap();
            s.set_ring_if_new(ring_shared);
            s.timeline.reset(first_sample, 0);
            s.pending_switch = None;
            s.track = Some(info.clone());
            s.format = Some(format.clone());
            s.duration = duration;
            s.gain_db = gain_db;
            s.state = if paused { PlaybackState::Paused } else { PlaybackState::Playing };
        }
        let info = Box::new(info);
        self.emit(if advanced {
            Event::Advanced { info, format, duration, gain_db }
        } else {
            Event::Loaded { info, format, duration, gain_db }
        });
        Ok(())
    }

    /// Gapless: the next track continues in the same ring right after the
    /// last sample of the current one. Status and `Advanced` follow when the
    /// first new sample is actually played.
    fn switch_gapless(&mut self, opened: OpenedTrack) {
        let Some(out) = &mut self.output else { return };
        let first = out.writer.written_total();
        out.writer.set_end_of_input(false);
        let (format, duration) = (opened.format.clone(), opened.duration);
        let track = Track::new(opened, &self.norm);
        let switch = PendingSwitch {
            sample: first,
            info: track.info.clone(),
            format,
            duration,
            gain_db: gain::linear_to_db(track.gain),
        };
        self.track = Some(track);
        let mut s = self.shared.lock().unwrap();
        s.timeline.mark(first, 0);
        s.pending_switch = Some(switch);
    }

    /// Promotes a gapless switch once its first sample is being played.
    fn promote_switch(&mut self) {
        let Some(out) = &self.output else { return };
        let read = out.ring.read_total();
        let mut s = self.shared.lock().unwrap();
        if s.pending_switch.as_ref().is_none_or(|p| read < p.sample) {
            return;
        }
        let PendingSwitch { info, format, duration, gain_db, .. } = s.pending_switch.take().expect("checked");
        s.track = Some(info.clone());
        s.format = Some(format.clone());
        s.duration = duration;
        s.gain_db = gain_db;
        drop(s);
        self.emit(Event::Advanced { info: Box::new(info), format, duration, gain_db });
    }

    /// Reports the measured loudness of a track decoded to its end.
    fn finish_loudness(&mut self) {
        let Some(track) = &mut self.track else { return };
        let Some(meter) = track.meter.take() else { return };
        if let Ok(gain) = meter.finish()
            && gain.origin == GainOrigin::Measured
        {
            let track_ref = track.info.track_ref.clone();
            self.emit(Event::LoudnessMeasured { track_ref, gain });
        }
    }

    // ---------------------------------------------------------------------

    fn seek(&mut self, pos: Duration) {
        let (Some(track), Some(out)) = (&mut self.track, &mut self.output) else {
            return;
        };
        let Some(time) = Time::try_from_secs_f64(pos.as_secs_f64()) else {
            return;
        };
        let to = SeekTo::Time { time, track_id: Some(track.track_id) };
        match track.reader.seek(SeekMode::Accurate, to) {
            Ok(seeked) => {
                track.decoder.reset();
                track.input_done = false;
                // A partial measurement would be wrong: give up on this play.
                track.meter = None;
                let required = track.ts_to_frames(seeked.required_ts);
                let actual = track.ts_to_frames(seeked.actual_ts);
                track.skip_frames = required.saturating_sub(actual);
                self.pending.clear();
                self.pending_pos = 0;
                let first = out.writer.flush();
                let mut s = self.shared.lock().unwrap();
                // Seeking right after a gapless switch: the new track is
                // the one being heard from now on.
                if let Some(p) = s.pending_switch.take() {
                    s.track = Some(p.info);
                    s.format = Some(p.format);
                    s.duration = p.duration;
                    s.gain_db = p.gain_db;
                }
                s.timeline.mark(first, required);
                drop(s);
                let at = Duration::from_secs_f64(required as f64 / f64::from(track.sample_rate));
                self.emit(Event::Seeked(at));
            }
            Err(e) => self.emit(Event::Error(format!("seek failed: {e}"))),
        }
    }

    /// One unit of work: write pending samples, decode one packet, or handle
    /// the end of the track (gapless switch, reopen, or `Ended`).
    fn step(&mut self) -> Next {
        self.promote_switch();
        let (Some(track), Some(out)) = (&mut self.track, &mut self.output) else {
            return Next::Wait(IDLE_POLL);
        };

        if self.pending_pos < self.pending.len() {
            self.pending_pos += out.writer.write(&self.pending[self.pending_pos..]);
            return if self.pending_pos < self.pending.len() { Next::Wait(RING_POLL) } else { Next::Continue };
        }

        if track.input_done {
            return self.end_of_track();
        }

        if let Some(net) = track.net.clone() {
            let expired = net.expired();
            if !expired {
                track.expiry_reported = false;
            }
            if !net.ready_ahead(NET_READY_BYTES) {
                if expired && !track.expiry_reported {
                    track.expiry_reported = true;
                    let position = self.shared.lock().unwrap().position().0;
                    let refresh = StreamRefresh::new(net);
                    let _ = self.events.send(Event::StreamExpired { position, refresh });
                }
                return Next::Wait(NET_POLL);
            }
        }
        let packet = match track.reader.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(SymError::ResetRequired) => {
                track.end_input(true);
                return Next::Continue;
            }
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                track.end_input(true);
                return Next::Continue;
            }
            Err(e) => {
                track.end_input(false);
                let msg = format!("read error: {e}");
                self.emit(Event::Error(msg));
                return Next::Continue;
            }
        };
        if packet.track_id != track.track_id {
            return Next::Continue;
        }
        let buf = match track.decoder.decode(&packet) {
            Ok(buf) => buf,
            // A corrupted packet: skip it, like every player does.
            Err(SymError::DecodeError(_)) => return Next::Continue,
            Err(e) => {
                track.end_input(false);
                let msg = format!("decode error: {e}");
                self.emit(Event::Error(msg));
                return Next::Continue;
            }
        };
        if buf.spec().rate() != track.sample_rate || buf.spec().channels().count() != track.channels {
            track.end_input(false);
            self.emit(Event::Error("audio format changed mid-stream (unsupported)".into()));
            return Next::Continue;
        }
        self.pending.resize(buf.samples_interleaved(), 0.0);
        buf.copy_to_slice_interleaved(&mut self.pending);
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

    /// The current track has no more packets.
    fn end_of_track(&mut self) -> Next {
        self.finish_loudness();
        let Some(out) = &self.output else { return Next::Wait(IDLE_POLL) };
        let spec = out.spec;
        if self.preloaded.as_ref().is_some_and(|next| next.spec() == spec) {
            let next = self.preloaded.take().expect("checked");
            self.switch_gapless(next);
            return Next::Continue;
        }
        // No gapless successor: the ring may now report its end.
        out.writer.set_end_of_input(true);
        let drained = out.ring.drained();

        if let Some(next) = self.preloaded.take() {
            if !drained {
                // Different format: let the current track play out first.
                self.preloaded = Some(next);
                return Next::Wait(DRAIN_POLL);
            }
            let paused = self.controls.paused();
            if let Err(e) = self.start_track(next, paused, true) {
                self.stop(false);
                self.emit(Event::Error(e.to_string()));
            }
            return Next::Continue;
        }
        if !drained {
            return Next::Wait(DRAIN_POLL);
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
        }
        self.emit(Event::Ended);
        Next::Wait(IDLE_POLL)
    }
}
