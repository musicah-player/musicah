//! Live check of the HLS path: opens a real HLS VOD playlist with
//! `source::hls::open` and plays it through the engine on the null output
//! (silent, fast). Nothing is written to disk.
//!
//! Usage: cargo run --release --example hlsprobe -- <m3u8 url> [user-agent]
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use musicah::engine::output::{NullOutput, Pace};
use musicah::engine::{Command, Engine, Event};
use musicah::source::hls;
use musicah::types::{HttpStream, MediaInput, MediaRequest, TrackInfo, TrackRef};

fn main() {
    let url = std::env::args().nth(1).expect("m3u8 url");
    let headers = std::env::args().nth(2).map(|ua| vec![("User-Agent".to_string(), ua)]).unwrap_or_default();
    let stream = HttpStream { url: url.clone(), headers, content_length: None, container_hint: None, expires_at: None };

    let t0 = Instant::now();
    let (data, duration) = hls::open(&stream).expect("hls open");
    println!("hls::open: {} bytes, EXTINF {:.3}s, in {:.2}s", data.get_ref().len(), duration.as_secs_f64(), t0.elapsed().as_secs_f64());

    let capture = Arc::new(Mutex::new(Vec::new()));
    let (engine, events) = Engine::spawn(Box::new(NullOutput::new(Pace::Fast).capturing(capture.clone())));
    let t1 = Instant::now();
    engine.send(Command::Load {
        id: 0,
        request: Box::new(MediaRequest {
            info: TrackInfo::new(TrackRef::Http(url), "live hls"),
            input: MediaInput::Hls(stream),
        }),
        paused: false,
    });
    let mut rate = 0;
    loop {
        match events.recv_timeout(Duration::from_secs(60)).expect("event") {
            Event::Loaded { format, duration, .. } => {
                rate = format.sample_rate;
                println!(
                    "loaded in {:.2}s: {} {} Hz {} ch, duration {:?}",
                    t1.elapsed().as_secs_f64(),
                    format.codec,
                    format.sample_rate,
                    format.channels,
                    duration
                );
            }
            Event::Ended => break,
            Event::Error(e) | Event::LoadFailed { message: e, .. } => panic!("{e}"),
            _ => {}
        }
    }
    let frames = capture.lock().unwrap().len() / 2;
    println!("played {:.3}s of audio, underruns {}", frames as f64 / f64::from(rate), engine.status().underruns);
}
