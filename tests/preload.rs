//! Preloading, gapless transitions and loudness measurement (null output).

mod common;

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{
    RATE, ServerOpts, capturing_engine, frame_of, ramp_wav_bytes_custom, ramp_wav_custom, serve,
};
use musicah::engine::output::{NullOutput, Pace};
use musicah::engine::{Command, Engine, Event, PlaybackState};
use musicah::source::Download;
use musicah::types::{
    GainInfo, GainOrigin, HttpStream, MediaInput, MediaRequest, TrackInfo, TrackRef,
};

fn local(path: PathBuf, title: &str) -> MediaRequest {
    MediaRequest {
        info: TrackInfo::new(TrackRef::Local(path.clone()), title),
        input: MediaInput::File(path),
    }
}

/// Collects events until `Ended` (panics on errors or timeout).
fn until_ended(events: &Receiver<Event>) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        match events
            .recv_timeout(Duration::from_secs(10))
            .expect("engine event")
        {
            ev @ (Event::Error(_) | Event::LoadFailed { .. }) => panic!("{ev:?}"),
            Event::Ended => return seen,
            ev => seen.push(ev),
        }
    }
}

fn names(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|e| match e {
            Event::Loaded { playing, .. } => format!("loaded {}", playing.info.title),
            Event::Advanced(playing) => format!("advanced {}", playing.info.title),
            Event::LoudnessMeasured { .. } => "loudness".into(),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn same_format_tracks_play_gapless() {
    let a = ramp_wav_custom("gapless-a.wav", RATE, 0, RATE / 2);
    let b = ramp_wav_custom("gapless-b.wav", RATE, 20_000, RATE / 2);
    let (engine, events, capture) = capturing_engine();
    engine.load(local(a, "A"));
    engine.send(Command::Preload(Box::new(local(b, "B"))));
    let seen = names(&until_ended(&events));
    assert!(
        seen.contains(&"loaded A".to_string()) && seen.contains(&"advanced B".to_string()),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|e| e.contains("Ended")),
        "no Ended between A and B: {seen:?}"
    );

    let out = capture.lock().unwrap();
    let frames = out.as_chunks::<2>().0;
    assert_eq!(frames.len(), RATE as usize, "A and B, every frame once");
    // Bit-exact across the boundary: no gap, no fade, no repeated frame.
    let fade = RATE as usize / 100 + 1;
    for (i, f) in frames.iter().enumerate().skip(fade) {
        let expected = if i < RATE as usize / 2 {
            i as u32
        } else {
            20_000 + (i as u32 - RATE / 2)
        };
        assert_eq!(frame_of(f[0]), expected % 30_000, "frame {i}");
    }
    assert_eq!(engine.status().underruns, 0);
}

#[test]
fn different_rate_advances_after_reopening() {
    let a = ramp_wav_custom("rate-a.wav", RATE, 0, RATE / 4);
    let b = ramp_wav_custom("rate-b.wav", 44_100, 5_000, 44_100 / 4);
    let (engine, events, capture) = capturing_engine();
    engine.load(local(a, "A"));
    engine.send(Command::Preload(Box::new(local(b, "B"))));
    let seen = until_ended(&events);
    let advanced = seen.iter().find_map(|e| match e {
        Event::Advanced(playing) => Some((playing.info.title.clone(), playing.format.sample_rate)),
        _ => None,
    });
    assert_eq!(advanced, Some(("B".to_string(), 44_100)));
    assert_eq!(
        capture.lock().unwrap().len() / 2,
        (RATE / 4 + 44_100 / 4) as usize
    );
    let status = engine.status();
    assert_eq!(status.state, PlaybackState::Stopped);
}

#[test]
fn status_follows_the_gapless_switch() {
    let a = ramp_wav_custom("status-a.wav", RATE, 0, RATE / 2);
    let b = ramp_wav_custom("status-b.wav", RATE, 0, 2 * RATE);
    let capture = Arc::new(Mutex::new(Vec::new()));
    // Real-time pace, so the switch can be observed while B plays.
    let (engine, events) =
        Engine::spawn(Box::new(NullOutput::new(Pace::Realtime).capturing(capture)));
    engine.load(local(a, "A"));
    engine.send(Command::Preload(Box::new(local(b, "B"))));
    loop {
        match events.recv_timeout(Duration::from_secs(5)).expect("event") {
            Event::Advanced(playing) => {
                assert_eq!(playing.info.title, "B");
                break;
            }
            ev @ (Event::Error(_) | Event::LoadFailed { .. } | Event::PreloadFailed { .. }) => {
                panic!("{ev:?}")
            }
            Event::Ended => panic!("ended instead of advancing"),
            _ => {}
        }
    }
    let status = engine.status();
    assert_eq!(status.track.map(|t| t.title).as_deref(), Some("B"));
    assert!(
        status.position < Duration::from_millis(300),
        "position restarts with B: {:?}",
        status.position
    );
    assert_eq!(status.duration, Some(Duration::from_secs(2)));
}

#[test]
fn loading_the_preloaded_track_reuses_it() {
    let server = serve(
        ramp_wav_bytes_custom(RATE, 0, RATE / 2),
        ServerOpts {
            ranges: true,
            ..Default::default()
        },
    );
    let http = MediaRequest {
        info: TrackInfo::new(TrackRef::Http(server.url.clone()), "over http"),
        input: MediaInput::Http(HttpStream {
            container_hint: Some("wav".into()),
            ..HttpStream::new(server.url.as_str())
        }),
    };
    let (engine, events, capture) = capturing_engine();
    engine.send(Command::Preload(Box::new(http.clone())));
    // Wait until the preload opened the stream (one request), then load it.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while server.ranges.lock().unwrap().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "preload never opened the stream"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    engine.load(http);
    let seen = names(&until_ended(&events));
    assert!(seen.contains(&"loaded over http".to_string()), "{seen:?}");
    assert_eq!(server.ranges.lock().unwrap().len(), 1, "no second download");
    assert_eq!(capture.lock().unwrap().len() / 2, RATE as usize / 2);
}

#[test]
fn loudness_is_measured_for_tracks_without_gain() {
    let path = ramp_wav_custom("loud.wav", RATE, 0, 2 * RATE);
    let (engine, events, _capture) = capturing_engine();
    engine.load(local(path.clone(), "untagged"));
    let measured = until_ended(&events).into_iter().find_map(|e| match e {
        Event::LoudnessMeasured { track_ref, gain } => Some((track_ref, gain)),
        _ => None,
    });
    let (track_ref, gain) = measured.expect("LoudnessMeasured");
    assert_eq!(track_ref, TrackRef::Local(path.clone()));
    assert_eq!(gain.origin, GainOrigin::Measured);
    let lufs = gain.track_lufs.expect("lufs");
    assert!(lufs.is_finite() && lufs < 0.0, "{lufs}");
    // Ramp up to 29_999/32_768 of full scale.
    let peak = gain.track_peak.expect("peak");
    assert!((peak - 29_999.0 / 32_768.0).abs() < 1e-3, "{peak}");

    // Known gain: nothing to measure.
    let mut known = local(path.clone(), "tagged");
    known.info.gain = GainInfo {
        track_lufs: Some(-10.0),
        track_peak: None,
        origin: GainOrigin::ReplayGain,
    };
    engine.load(known);
    assert!(
        !until_ended(&events)
            .iter()
            .any(|e| matches!(e, Event::LoudnessMeasured { .. }))
    );

    // A seek makes the measurement partial: it is dropped.
    engine.send(Command::Load {
        id: 0,
        request: Box::new(local(path, "seeked")),
        paused: true,
    });
    engine.send(Command::Seek(Duration::from_secs(1)));
    engine.send(Command::Play);
    assert!(
        !until_ended(&events)
            .iter()
            .any(|e| matches!(e, Event::LoudnessMeasured { .. }))
    );
}

/// Loads an HTTP track without starting it, and waits for all its audio.
fn downloaded(engine: &Engine, events: &Receiver<Event>, request: MediaRequest) -> Download {
    engine.send(Command::Load {
        id: 0,
        request: Box::new(request),
        paused: true,
    });
    let audio = match events.recv_timeout(Duration::from_secs(5)) {
        Ok(Event::Loaded { playing, .. }) => playing.audio.expect("its audio"),
        other => panic!("{other:?}"),
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while audio.arriving() {
        assert!(std::time::Instant::now() < deadline, "never complete");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(audio.complete());
    audio
}

#[test]
fn a_repeated_track_plays_gapless_from_memory() {
    let frames = RATE / 2;
    let opts = ServerOpts {
        ranges: true,
        ..Default::default()
    };
    let server = serve(ramp_wav_bytes_custom(RATE, 0, frames), opts);
    let info = TrackInfo::new(TrackRef::Http(server.url.clone()), "again");
    let request = |input| MediaRequest {
        info: info.clone(),
        input,
    };
    let (engine, events, capture) = capturing_engine();
    let first = request(MediaInput::Http(HttpStream::new(server.url.as_str())));
    let audio = downloaded(&engine, &events, first);
    let asked = server.ranges.lock().unwrap().len();

    let again = request(MediaInput::Downloaded(audio.clone()));
    // A preload that is dropped does not disturb the track that plays.
    engine.send(Command::Preload(Box::new(again.clone())));
    std::thread::sleep(Duration::from_millis(50));
    engine.send(Command::ClearPreload);
    engine.send(Command::Preload(Box::new(again)));
    engine.send(Command::Play);
    let seen = names(&until_ended(&events));
    assert!(seen.contains(&"advanced again".to_string()), "{seen:?}");
    assert_eq!(server.ranges.lock().unwrap().len(), asked, "asked again");
    {
        let out = capture.lock().unwrap();
        let played = out.as_chunks::<2>().0;
        assert_eq!(played.len(), 2 * frames as usize, "twice, every frame once");
        for (i, frame) in played.iter().enumerate().skip(RATE as usize / 100 + 1) {
            assert_eq!(frame_of(frame[0]), i as u32 % frames, "frame {i}");
        }
    }

    // The engine closed the stream: its audio can still be played.
    engine.load(request(MediaInput::Downloaded(audio)));
    until_ended(&events);
    assert_eq!(server.ranges.lock().unwrap().len(), asked, "asked again");
    assert_eq!(engine.status().underruns, 0);
}

#[test]
fn explicit_load_discards_a_foreign_preload() {
    let a = ramp_wav_custom("discard-a.wav", RATE, 0, RATE / 4);
    let b = ramp_wav_custom("discard-b.wav", RATE, 0, RATE / 4);
    let c = ramp_wav_custom("discard-c.wav", RATE, 0, RATE / 4);
    let (engine, events, _capture) = capturing_engine();
    engine.load(local(a, "A"));
    engine.send(Command::Preload(Box::new(local(b, "B"))));
    // The user picks C instead: B must not follow it.
    engine.load(local(c, "C"));
    let seen = names(&until_ended(&events));
    assert!(seen.contains(&"loaded C".to_string()), "{seen:?}");
    assert!(!seen.iter().any(|e| e == "advanced B"), "{seen:?}");
}
