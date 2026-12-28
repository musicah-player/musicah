//! Live end-to-end check: yt-dlp resolution → network source
//! (HTTPS progressive or HLS) → engine on the null output, with a seek.
//! Silent and fast; nothing is written to disk.
//!
//! Usage: cargo run --release --example live_e2e -- <youtube id | soundcloud url> [seek seconds]
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use musicah::engine::output::{NullOutput, Pace};
use musicah::engine::{Command, Engine, Event};
use musicah::source::ytdlp::YtDlp;
use musicah::types::{MediaInput, MediaRequest, TrackRef};

fn main() {
    let target = std::env::args().nth(1).expect("youtube id or soundcloud url");
    let seek: f64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(120.0);
    let track_ref = if target.starts_with("https://") { TrackRef::SoundCloud(target) } else { TrackRef::YouTube(target) };

    let t0 = Instant::now();
    let resolved = YtDlp::default().resolve(&track_ref).expect("resolve");
    let kind = match &resolved.input {
        // Only the host: the full URL is a signed, transient token.
        MediaInput::Http(s) => format!("HTTPS {} ({:?}, {:?} bytes)", s.url.split('/').nth(2).unwrap_or("?"), s.container_hint, s.content_length),
        MediaInput::Hls(s) => format!("HLS ({:?})", s.container_hint),
        MediaInput::File(_) => unreachable!(),
    };
    println!("resolved in {:.1}s: {} · {:?} · {kind}", t0.elapsed().as_secs_f64(), resolved.info.title, resolved.info.artist);

    let capture = Arc::new(Mutex::new(Vec::new()));
    let (engine, events) = Engine::spawn(Box::new(NullOutput::new(Pace::Fast).capturing(capture.clone())));
    let t1 = Instant::now();
    engine.send(Command::Load { id: 0, request: Box::new(MediaRequest { info: resolved.info, input: resolved.input }), paused: true });
    let (mut rate, mut channels, mut duration) = (0u32, 0usize, None);
    loop {
        match events.recv_timeout(Duration::from_secs(60)).expect("event") {
            Event::Loaded { format, duration: d, gain_db, .. } => {
                println!("loaded in {:.2}s: {} {} Hz {} ch, duration {d:?}, gain {gain_db:+.1} dB", t1.elapsed().as_secs_f64(), format.codec, format.sample_rate, format.channels);
                (rate, channels, duration) = (format.sample_rate, usize::from(format.channels), d);
                engine.send(Command::Seek(Duration::from_secs_f64(seek)));
            }
            Event::Seeked(at) => {
                println!("seeked to {:.3}s", at.as_secs_f64());
                engine.send(Command::Play);
            }
            Event::Ended => break,
            Event::Error(e) | Event::LoadFailed { message: e, .. } => panic!("{e}"),
            Event::StreamExpired { .. } => panic!("unexpected expiry"),
            Event::Stopped | Event::Advanced { .. } | Event::PreloadFailed { .. } | Event::LoudnessMeasured { .. } => {}
        }
    }
    let played = (capture.lock().unwrap().len() / channels) as f64 / f64::from(rate);
    let total = duration.map_or(0.0, |d| d.as_secs_f64());
    println!(
        "played {played:.3}s after the seek; expected {:.3}s (duration {total:.3}s); underruns {}; total {:.1}s",
        total - seek,
        engine.status().underruns,
        t0.elapsed().as_secs_f64()
    );
}
