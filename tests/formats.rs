//! The rarer formats, which go through ffmpeg. Files are made with it too:
//! without ffmpeg these tests are skipped.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use common::{capturing_engine, ramp_wav_custom};
use musicah::engine::{Command, Event, Playing};
use musicah::source::identify::{is_audio_file, is_audio_name};
use musicah::source::tags;
use musicah::types::{MediaInput, MediaRequest, TrackInfo, TrackRef};

const RATE: u32 = 44_100;
const SECONDS: u32 = 3;

fn request(path: &Path) -> MediaRequest {
    MediaRequest {
        info: TrackInfo::new(TrackRef::Local(path.to_path_buf()), "test"),
        input: MediaInput::File(path.to_path_buf()),
    }
}

/// Converts three seconds of a ramp into `name`. `None` without ffmpeg, or if
/// it cannot write that format.
fn converted(name: &str, args: &[&str]) -> Option<PathBuf> {
    let source = ramp_wav_custom(&format!("{name}.wav"), RATE, 0, RATE * SECONDS);
    let path = source.with_file_name(name);
    let status = Process::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-i"])
        .arg(&source)
        .args(["-metadata", "title=Slow Harbour"])
        .args(["-metadata", "artist=Nightbus", "-metadata", "track=3/12"])
        .args(args)
        .arg(&path)
        .status();
    match status {
        Ok(status) if status.success() => Some(path),
        _ => {
            eprintln!("skipped: ffmpeg cannot write {name}");
            None
        }
    }
}

fn wait_for(events: &Receiver<Event>, pred: impl Fn(&Event) -> bool) -> Event {
    loop {
        match events.recv_timeout(Duration::from_secs(10)) {
            Ok(event) if pred(&event) => return event,
            Ok(event @ (Event::Error(_) | Event::LoadFailed { .. })) => panic!("{event:?}"),
            Ok(_) => {}
            Err(error) => panic!("no answer: {error}"),
        }
    }
}

/// Plays a file to its end: what the engine knew about it, and its samples.
fn played(path: &Path) -> (Playing, Vec<f32>) {
    let (engine, events, capture) = capturing_engine();
    engine.load(request(path));
    let loaded = wait_for(&events, |event| matches!(event, Event::Loaded { .. }));
    let Event::Loaded { playing, .. } = loaded else {
        unreachable!()
    };
    wait_for(&events, |event| matches!(event, Event::Ended));
    let samples = capture.lock().unwrap().clone();
    (*playing, samples)
}

/// Where the small ffmpeg is tried, it must be the one in use.
#[test]
fn the_formats_of_musicah_come_first() {
    if std::env::var_os("MUSICAH_TEST_OWN_FORMATS").is_none() {
        return;
    }
    let program = musicah::source::helper::program().unwrap();
    assert!(program.to_string_lossy().contains("musicah-formats"));
}

#[test]
fn a_rare_lossless_file_plays_every_sample() {
    let Some(path) = converted("song.wv", &["-c:a", "wavpack"]) else {
        return;
    };
    let (playing, samples) = played(&path);
    assert_eq!(playing.format.codec, "wavpack");
    assert_eq!(
        (playing.format.sample_rate, playing.format.channels),
        (RATE, 2)
    );
    assert_eq!(
        playing.duration,
        Some(Duration::from_secs(u64::from(SECONDS)))
    );
    assert_eq!(samples.len() as u32, RATE * SECONDS * 2);
    // After the first instants, which fade in.
    for (i, frame) in samples.as_chunks::<2>().0.iter().enumerate().skip(1000) {
        assert_eq!(common::frame_of(frame[0]), i as u32 % 30_000, "frame {i}");
    }
}

#[test]
fn a_seek_in_a_rare_file_is_exact() {
    let Some(path) = converted("seek.tta", &["-c:a", "tta"]) else {
        return;
    };
    let (engine, events, capture) = capturing_engine();
    let mut paused = request(&path);
    paused.info.title = "paused".into();
    engine.load(paused);
    engine.send(Command::Pause);
    wait_for(&events, |event| matches!(event, Event::Loaded { .. }));
    engine.send(Command::Seek(Duration::from_secs(2)));
    let sought = wait_for(&events, |event| {
        matches!(event, Event::Seeked(_) | Event::SeekFailed(_))
    });
    assert!(matches!(sought, Event::Seeked(at) if at == Duration::from_secs(2)));
    engine.send(Command::Play);
    wait_for(&events, |event| matches!(event, Event::Ended));
    let samples = capture.lock().unwrap();
    // What was played before the jump is not known, the last second is.
    let last = &samples[samples.len() - RATE as usize..];
    let first = common::frame_of(last[0]);
    assert_eq!(first, (RATE * SECONDS - RATE / 2) % 30_000);
}

#[test]
fn sound_that_musicah_reads_badly_goes_through_ffmpeg() {
    // Six channels of AAC, reduced to two.
    let Some(path) = converted("six.m4a", &["-ac", "6", "-c:a", "aac"]) else {
        return;
    };
    let (playing, samples) = played(&path);
    assert_eq!(playing.format.codec, "aac");
    assert_eq!(playing.format.channels, 2);
    assert!(samples.len() as u32 >= RATE * SECONDS * 2);
}

#[test]
fn a_rare_file_is_recognized_whatever_its_name() {
    let Some(path) = converted("named.wma", &["-c:a", "wmav2"]) else {
        return;
    };
    let tags = tags::read_local(&path).unwrap();
    assert_eq!(tags.title, "Slow Harbour");
    assert_eq!(tags.artist.as_deref(), Some("Nightbus"));
    assert_eq!(tags.track_number, Some(3));
    assert!(tags.duration.unwrap() >= Duration::from_secs(u64::from(SECONDS)));

    let Some(path) = converted("plain.flac", &[]) else {
        return;
    };
    for name in ["without extension", "wrong.xyz", "wrong.mp3"] {
        let renamed = path.with_file_name(name);
        std::fs::copy(&path, &renamed).unwrap();
        assert!(is_audio_file(&renamed), "{name}");
        assert_eq!(tags::read_local(&renamed).unwrap().title, "Slow Harbour");
        assert_eq!(played(&renamed).0.format.codec, "flac");
    }
    assert!(!is_audio_name(Path::new("wrong.xyz")));
}

#[test]
fn what_is_not_audio_is_refused() {
    let path = ramp_wav_custom("text.mp3", RATE, 0, 1);
    std::fs::write(&path, "this is only a text, ".repeat(500)).unwrap();
    let (engine, events, _) = capturing_engine();
    engine.load(request(&path));
    let answer = events.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(answer, Event::LoadFailed { .. }), "{answer:?}");
}

#[test]
fn the_duration_of_a_rare_file_is_the_real_one() {
    // The bytes of DTS have by chance what looks like MP3.
    let Some(path) = converted("cinema.dts", &["-c:a", "dca", "-strict", "-2"]) else {
        return;
    };
    let read = tags::read_local(&path).unwrap().duration.unwrap();
    assert!(read.abs_diff(Duration::from_secs(u64::from(SECONDS))) < Duration::from_millis(200));
}
