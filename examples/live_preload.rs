//! Live check of preloading: plays the end of a YouTube track while
//! a SoundCloud (HLS) track is preloaded, then measures the transition.
//! Null output, silent and fast; nothing is written to disk.
//!
//! Usage: cargo run --release --example live_preload -- <youtube id> <soundcloud url>
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use musicah::engine::output::{NullOutput, Pace};
use musicah::engine::{Command, Engine, Event};
use musicah::source::ytdlp::YtDlp;
use musicah::types::{MediaRequest, TrackRef};

fn main() {
    let mut args = std::env::args().skip(1);
    let first = TrackRef::YouTube(args.next().expect("youtube id"));
    let second = TrackRef::SoundCloud(args.next().expect("soundcloud url"));
    let ytdlp = YtDlp::default();
    let a = ytdlp.resolve(&first).expect("resolve first");
    let b = ytdlp.resolve(&second).expect("resolve second");

    let capture = Arc::new(Mutex::new(Vec::new()));
    let (engine, events) = Engine::spawn(Box::new(NullOutput::new(Pace::Realtime).capturing(capture)));
    engine.send(Command::Load { id: 0, request: Box::new(MediaRequest { info: a.info, input: a.input }), paused: true });
    let t0 = Instant::now();
    let mut preload_sent = None;
    loop {
        match events.recv_timeout(Duration::from_secs(60)).expect("event") {
            Event::Loaded { info, duration, .. } => {
                println!("loaded {} ({duration:?})", info.title);
                let end = duration.expect("duration") - Duration::from_secs(5);
                engine.send(Command::Seek(end));
                engine.send(Command::Preload(Box::new(MediaRequest { info: b.info.clone(), input: b.input.clone() })));
                preload_sent = Some(Instant::now());
                engine.send(Command::Play);
            }
            Event::Advanced { info, format, duration, .. } => {
                println!(
                    "advanced to {} · {} {} Hz · {duration:?} · {:.2}s after preload request, {:.2}s after start",
                    info.title,
                    format.codec,
                    format.sample_rate,
                    preload_sent.map_or(0.0, |t| t.elapsed().as_secs_f64()),
                    t0.elapsed().as_secs_f64()
                );
                let status = engine.status();
                println!("status: {:?} at {:?}, underruns {}", status.track.map(|t| t.title), status.position, status.underruns);
                break;
            }
            Event::Ended => panic!("ended without advancing"),
            Event::Error(e) | Event::LoadFailed { message: e, .. } | Event::PreloadFailed { message: e, .. } => panic!("{e}"),
            other => println!("{other:?}"),
        }
    }
}
