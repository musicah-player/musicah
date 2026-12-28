//! Engine integration tests on the null output (no sound card needed).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use musicah::engine::output::{NullOutput, OutputBackend, OutputStream, Pace, StreamSpec};
use musicah::engine::render::Renderer;
use musicah::engine::ring::RingShared;
use musicah::engine::{Command, Engine, Event, PlaybackState};
use musicah::types::{GainInfo, GainOrigin, MediaInput, MediaRequest, TrackInfo, TrackRef};

mod common;

use common::{RATE, frame_of, ramp_wav};

fn request(path: PathBuf, gain: GainInfo) -> MediaRequest {
    let mut info = TrackInfo::new(TrackRef::Local(path.clone()), "ramp");
    info.gain = gain;
    MediaRequest {
        info,
        input: MediaInput::File(path),
    }
}

fn wait_for(events: &Receiver<Event>, what: &str, pred: impl Fn(&Event) -> bool) -> Event {
    loop {
        match events.recv_timeout(Duration::from_secs(10)) {
            Ok(ev) if pred(&ev) => return ev,
            Ok(ev @ (Event::Error(_) | Event::LoadFailed { .. })) => {
                panic!("{ev:?} while waiting for {what}")
            }
            Ok(_) => {}
            Err(e) => panic!("timeout waiting for {what}: {e}"),
        }
    }
}

fn engine_with_capture() -> (Engine, Receiver<Event>, Arc<Mutex<Vec<f32>>>) {
    let capture = Arc::new(Mutex::new(Vec::new()));
    let out = NullOutput::new(Pace::Fast).capturing(capture.clone());
    let (engine, events) = Engine::spawn(Box::new(out));
    // Unity volume and no normalization: the output must equal the source.
    engine.send(Command::SetNormalization(
        musicah::dsp::gain::Normalization {
            enabled: false,
            ..Default::default()
        },
    ));
    (engine, events, capture)
}

#[test]
fn plays_a_file_bit_exact_to_the_end() {
    let frames = RATE; // 1 s
    let path = ramp_wav("full.wav", frames);
    let (engine, events, capture) = engine_with_capture();
    engine.load(request(path, GainInfo::default()));

    let loaded = wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    if let Event::Loaded {
        format,
        duration,
        gain_db,
        ..
    } = loaded
    {
        assert_eq!(format.codec, "pcm_s16le");
        assert_eq!((format.sample_rate, format.channels), (RATE, 2));
        assert_eq!(duration, Some(Duration::from_secs(1)));
        assert_eq!(gain_db, 0.0);
    }
    wait_for(&events, "Ended", |e| matches!(e, Event::Ended));

    let out = capture.lock().unwrap();
    assert_eq!(out.len(), frames as usize * 2, "every frame played once");
    // The first 10 ms fade in (ramp); after that the output is bit-exact.
    let fade = (RATE / 100) as usize + 1;
    for (i, f) in out.as_chunks::<2>().0.iter().enumerate().skip(fade) {
        assert_eq!(frame_of(f[0]), i as u32 % 30_000, "frame {i}");
        assert_eq!(f[1], -f[0]);
    }
    assert_eq!(engine.status().state, PlaybackState::Stopped);
    assert_eq!(engine.status().underruns, 0);
}

#[test]
fn seek_while_paused_is_sample_accurate() {
    let frames = 2 * RATE;
    let path = ramp_wav("seek.wav", frames);
    let (engine, events, capture) = engine_with_capture();
    engine.send(Command::Load {
        id: 0,
        request: Box::new(request(path, GainInfo::default())),
        paused: true,
    });
    wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));

    let target = Duration::from_millis(1250); // frame 60_000
    engine.send(Command::Seek(target));
    let seeked = wait_for(&events, "Seeked", |e| matches!(e, Event::Seeked(_)));
    assert!(matches!(seeked, Event::Seeked(d) if d == target));

    // Position reflects the seek even before playback resumes.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while engine.status().position != target {
        assert!(
            std::time::Instant::now() < deadline,
            "position stuck at {:?}",
            engine.status().position
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    engine.send(Command::Play);
    wait_for(&events, "Ended", |e| matches!(e, Event::Ended));
    let out = capture.lock().unwrap();
    let played = out.len() / 2;
    let expected = (frames - 60_000) as usize;
    // Paused at load: nothing is played before the seek.
    assert_eq!(played, expected);
    let last = out.as_chunks::<2>().0.iter().last().unwrap();
    assert_eq!(frame_of(last[0]), (frames - 1) % 30_000);
    let first_full = out.as_chunks::<2>().0.get(RATE as usize / 100 + 1).unwrap();
    assert_eq!(frame_of(first_full[0]), (60_000 + RATE / 100 + 1) % 30_000);
}

#[test]
fn normalization_attenuates_loud_tracks() {
    let path = ramp_wav("gain.wav", RATE / 10);
    let (engine, events, _capture) = engine_with_capture();
    engine.send(Command::SetNormalization(Default::default())); // -14 LUFS target
    let gain = GainInfo {
        track_lufs: Some(-8.0),
        track_peak: None,
        origin: GainOrigin::ReplayGain,
    };
    engine.load(request(path, gain));
    let loaded = wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    let Event::Loaded { gain_db, .. } = loaded else {
        unreachable!()
    };
    assert!((gain_db + 6.0).abs() < 1e-3, "gain {gain_db}");
    wait_for(&events, "Ended", |e| matches!(e, Event::Ended));
}

#[test]
fn missing_file_reports_an_error() {
    let (engine, events, _capture) = engine_with_capture();
    engine.load(request(
        PathBuf::from("/nonexistent/musicah.flac"),
        GainInfo::default(),
    ));
    let ev = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(ev, Event::LoadFailed { .. }), "{ev:?}");
    assert_eq!(engine.status().state, PlaybackState::Stopped);
}

/// Output played by hand: nothing is heard until the test asks for it.
#[derive(Clone, Default)]
struct ManualOutput {
    streams: Arc<Mutex<Vec<(Renderer, Arc<RingShared>)>>>,
    running: Arc<AtomicBool>,
}

struct ManualStream {
    running: Arc<AtomicBool>,
}

impl OutputStream for ManualStream {
    fn set_running(&self, running: bool) -> musicah::Result<()> {
        self.running.store(running, Ordering::SeqCst);
        Ok(())
    }
}

impl OutputBackend for ManualOutput {
    fn open(
        &mut self,
        _spec: StreamSpec,
        renderer: Renderer,
        shared: Arc<RingShared>,
    ) -> musicah::Result<Box<dyn OutputStream>> {
        self.streams.lock().unwrap().push((renderer, shared));
        self.running.store(true, Ordering::SeqCst);
        Ok(Box::new(ManualStream {
            running: self.running.clone(),
        }))
    }

    fn describe(&self) -> String {
        "manual".into()
    }
}

#[test]
fn a_seek_in_the_last_instants_does_not_move_the_next_track() {
    let output = ManualOutput::default();
    let (engine, events) = Engine::spawn(Box::new(output.clone()));
    let first = ramp_wav("switch-a.wav", RATE / 20); // fits in the ring
    let second = ramp_wav("switch-b.wav", RATE);
    engine.load(request(first, GainInfo::default()));
    engine.send(Command::Preload(Box::new(request(
        second.clone(),
        GainInfo::default(),
    ))));
    wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    // Both tracks are in the ring now, and nothing was played.
    let ring = output.streams.lock().unwrap()[0].1.clone();
    let deadline = Instant::now() + Duration::from_secs(5);
    while ring.written_total() <= u64::from(RATE / 20) * 2 {
        assert!(
            Instant::now() < deadline,
            "the second track was not appended"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    engine.send(Command::Seek(Duration::from_millis(500)));
    let mut heard = vec![0.0; RATE as usize / 5];
    output.streams.lock().unwrap()[0].0.render(&mut heard);
    wait_for(&events, "Advanced", |e| matches!(e, Event::Advanced { .. }));
    let status = engine.status();
    assert_eq!(status.track.unwrap().track_ref, TrackRef::Local(second));
    assert!(
        status.position < Duration::from_millis(100),
        "{:?}",
        status.position
    );
}

#[test]
fn the_output_rests_during_a_long_pause_and_wakes_at_the_next_command() {
    let output = ManualOutput::default();
    let running = || output.running.load(Ordering::SeqCst);
    let wait_until_running_is = |wanted: bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while running() != wanted {
            assert!(Instant::now() < deadline, "still {}", running());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let (engine, events) = Engine::spawn(Box::new(output.clone()));
    engine.load(request(ramp_wav("rest.wav", 2 * RATE), GainInfo::default()));
    wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    engine.send(Command::Pause);
    std::thread::sleep(Duration::from_secs(1));
    assert!(running(), "a short pause does not stop it");
    wait_until_running_is(false);

    engine.send(Command::Seek(Duration::from_secs(1)));
    wait_for(&events, "Seeked", |e| matches!(e, Event::Seeked(_)));
    assert!(running());
    wait_until_running_is(false);

    engine.send(Command::Play);
    wait_until_running_is(true);
    assert_eq!(engine.status().state, PlaybackState::Playing);
}

#[test]
fn playback_resumes_on_a_new_output_when_the_device_is_lost() {
    let output = ManualOutput::default();
    let (engine, events) = Engine::spawn(Box::new(output.clone()));
    engine.load(request(ramp_wav("lost.wav", 2 * RATE), GainInfo::default()));
    engine.send(Command::Seek(Duration::from_secs(1)));
    wait_for(&events, "Seeked", |e| matches!(e, Event::Seeked(_)));

    output.streams.lock().unwrap()[0].1.set_output_lost();
    wait_for(&events, "Seeked again", |e| matches!(e, Event::Seeked(_)));
    assert_eq!(output.streams.lock().unwrap().len(), 2, "opened again");
    let status = engine.status();
    assert_eq!(status.state, PlaybackState::Playing);
    assert_eq!(status.position, Duration::from_secs(1), "from where it was");
}

/// Output that opens and dies at once, or that cannot even be opened.
struct DeadOutput {
    opened: Arc<AtomicUsize>,
}

impl OutputBackend for DeadOutput {
    fn open(
        &mut self,
        _spec: StreamSpec,
        _renderer: Renderer,
        shared: Arc<RingShared>,
    ) -> musicah::Result<Box<dyn OutputStream>> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        shared.set_output_lost();
        Ok(Box::new(ManualStream {
            running: Arc::default(),
        }))
    }

    fn describe(&self) -> String {
        "dead".into()
    }
}

#[test]
fn an_output_that_dies_at_once_is_given_up() {
    let opened = Arc::new(AtomicUsize::new(0));
    let (engine, events) = Engine::spawn(Box::new(DeadOutput {
        opened: opened.clone(),
    }));
    engine.load(request(ramp_wav("dead.wav", 2 * RATE), GainInfo::default()));
    wait_for(&events, "Error", |e| matches!(e, Event::Error(_)));
    assert!(
        opened.load(Ordering::SeqCst) < 10,
        "opened {opened:?} times"
    );
    assert_eq!(engine.status().state, PlaybackState::Stopped);
}

#[test]
fn a_seek_without_an_output_is_remembered() {
    let output = ManualOutput::default();
    let (engine, events) = Engine::spawn(Box::new(output.clone()));
    engine.load(request(
        ramp_wav("lost-seek.wav", 3 * RATE),
        GainInfo::default(),
    ));
    wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    // Lost right after opening: the next attempt waits a moment.
    output.streams.lock().unwrap()[0].1.set_output_lost();
    std::thread::sleep(Duration::from_millis(250));
    engine.send(Command::Seek(Duration::from_secs(2)));
    wait_for(&events, "Seeked", |e| matches!(e, Event::Seeked(_)));
    assert_eq!(engine.status().position, Duration::from_secs(2));
}

#[test]
fn absurd_formats_are_refused() {
    let path = ramp_wav("absurd.wav", RATE);
    let mut wav = std::fs::read(&path).unwrap();
    wav[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(&path, wav).unwrap();
    let (engine, events, _capture) = engine_with_capture();
    engine.load(request(path, GainInfo::default()));
    wait_for(&events, "LoadFailed", |e| {
        matches!(e, Event::LoadFailed { .. })
    });
}

#[test]
fn a_track_without_audio_is_an_error() {
    let (engine, events, _capture) = engine_with_capture();
    engine.load(request(ramp_wav("empty.wav", 0), GainInfo::default()));
    wait_for(&events, "Error", |e| matches!(e, Event::Error(_)));
    wait_for(&events, "Ended", |e| matches!(e, Event::Ended));
}
