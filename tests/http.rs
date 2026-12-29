//! HTTP source tests against a local server (no external network).

mod common;

use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{RATE, ServerOpts, frame_of, noise_flac, pattern, ramp_wav_bytes, serve};
use musicah::engine::output::{NullOutput, Pace};
use musicah::engine::{Command, Engine, Event, PlaybackState};
use musicah::source::http::{
    self, BLOCK_SIZE, FIRST_REQUEST, NetError, REQUEST_MAX, StreamRefresh,
};
use musicah::types::{HttpStream, MediaInput, MediaRequest, TrackInfo, TrackRef};

const MIB: usize = 1024 * 1024;

fn ranged() -> ServerOpts {
    ServerOpts {
        ranges: true,
        ..Default::default()
    }
}

#[test]
fn sequential_read_returns_every_byte() {
    let data = pattern(9 * MIB + 123);
    let server = serve(data.clone(), ranged());
    let (mut src, net) = http::open(&HttpStream::new(&server.url)).unwrap();
    assert_eq!(net.len(), data.len() as u64);
    let mut got = Vec::new();
    src.read_to_end(&mut got).unwrap();
    assert!(got == data, "content differs");
    // Downloaded in capped range requests.
    let ranges = server.ranges.lock().unwrap().clone();
    assert!(ranges.len() >= 3, "{ranges:?}");
    assert_eq!(
        ranges[0].as_deref(),
        Some(format!("bytes=0-{}", FIRST_REQUEST - 1).as_str())
    );
    assert_eq!(
        ranges[1].as_deref(),
        Some(format!("bytes={FIRST_REQUEST}-{}", FIRST_REQUEST + REQUEST_MAX - 1).as_str())
    );
}

#[test]
fn seek_ahead_jumps_the_download_there() {
    let data = pattern(16 * MIB);
    // ~0.6 s per 4 MiB request: reading at 12 MiB sequentially would take ~2 s.
    let opts = ServerOpts {
        chunk_delay: Some(Duration::from_millis(2)),
        ..ranged()
    };
    let server = serve(data.clone(), opts);
    let (mut src, _net) = http::open(&HttpStream::new(&server.url)).unwrap();
    let target = 12 * MIB as u64 + 1000;
    let t0 = Instant::now();
    src.seek(SeekFrom::Start(target)).unwrap();
    let mut buf = [0u8; 4096];
    src.read_exact(&mut buf).unwrap();
    assert_eq!(&buf[..], &data[target as usize..target as usize + 4096]);
    assert!(
        t0.elapsed() < Duration::from_millis(1500),
        "took {:?}",
        t0.elapsed()
    );
    let block_start = target / BLOCK_SIZE * BLOCK_SIZE;
    let ranges = server.ranges.lock().unwrap().clone();
    assert!(
        ranges.iter().any(|r| r
            .as_deref()
            .is_some_and(|r| r.starts_with(&format!("bytes={block_start}-")))),
        "{ranges:?}"
    );
}

#[test]
fn cut_connection_is_resumed() {
    let data = pattern(MIB + 7);
    let opts = ServerOpts {
        cut_first_after: Some(100 * 1024),
        ..ranged()
    };
    let server = serve(data.clone(), opts);
    let (mut src, net) = http::open(&HttpStream::new(&server.url)).unwrap();
    let mut got = Vec::new();
    src.read_to_end(&mut got).unwrap();
    assert!(got == data, "content differs");
    assert_eq!(net.error(), None);
    assert!(server.ranges.lock().unwrap().len() >= 2);
}

#[test]
fn expired_url_is_reported() {
    let data = pattern(6 * MIB);
    let opts = ServerOpts {
        forbid_from: Some(1),
        ..ranged()
    };
    let server = serve(data, opts);
    let (mut src, net) = http::open(&HttpStream::new(&server.url)).unwrap();
    // Nobody refreshes: the read waits, then fails as "expired".
    src.set_read_timeout(Duration::from_millis(300));
    let mut got = Vec::new();
    let err = src.read_to_end(&mut got).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(net.error(), Some(NetError::Expired));
    assert_eq!(
        got.len() as u64,
        FIRST_REQUEST,
        "the first request was delivered"
    );
}

#[test]
fn server_without_ranges_still_streams() {
    let data = pattern(5 * MIB);
    let server = serve(data.clone(), ServerOpts::default());
    let (mut src, _net) = http::open(&HttpStream::new(&server.url)).unwrap();
    let mut got = Vec::new();
    src.read_to_end(&mut got).unwrap();
    assert!(got == data, "content differs");
    assert_eq!(server.ranges.lock().unwrap().len(), 1, "one plain GET");
}

#[test]
fn engine_plays_and_seeks_over_http() {
    let frames = 2 * RATE;
    let server = serve(ramp_wav_bytes(frames), ranged());
    let capture = Arc::new(Mutex::new(Vec::new()));
    let (engine, events) = Engine::spawn(Box::new(
        NullOutput::new(Pace::Fast).capturing(capture.clone()),
    ));
    engine.send(Command::SetNormalization(
        musicah::dsp::gain::Normalization {
            enabled: false,
            ..Default::default()
        },
    ));
    let mut s = HttpStream::new(&server.url);
    s.container_hint = Some("wav".into());
    let request = MediaRequest {
        info: TrackInfo::new(TrackRef::Http(server.url.clone()), "ramp over http"),
        input: MediaInput::Http(s),
    };
    engine.send(Command::Load {
        id: 0,
        request: Box::new(request),
        paused: true,
    });
    engine.send(Command::Seek(Duration::from_secs(1)));
    engine.send(Command::Play);
    loop {
        match events
            .recv_timeout(Duration::from_secs(10))
            .expect("engine event")
        {
            Event::Ended => break,
            ev @ (Event::Error(_) | Event::LoadFailed { .. }) => panic!("{ev:?}"),
            _ => {}
        }
    }
    let out = capture.lock().unwrap();
    assert_eq!(
        out.len() / 2,
        RATE as usize,
        "played exactly the second half"
    );
    let last = out.as_chunks::<2>().0.last().unwrap();
    assert_eq!(frame_of(last[0]), (frames - 1) % 30_000);
}

#[test]
fn expired_url_resumes_after_refresh_keeping_data() {
    let data = pattern(6 * MIB);
    let opts = ServerOpts {
        forbid_from: Some(1),
        fresh_token: Some("fresh".into()),
        ..ranged()
    };
    let server = serve(data.clone(), opts);
    let (mut src, net) = http::open(&HttpStream::new(&server.url)).unwrap();
    let refresher = StreamRefresh::new(net.clone());
    let fresh_url = format!("{}?token=fresh", server.url);
    let watcher = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while net.error() != Some(NetError::Expired) {
            assert!(Instant::now() < deadline, "never expired");
            std::thread::sleep(Duration::from_millis(5));
        }
        refresher.refresh(HttpStream::new(&fresh_url));
    });
    let mut got = Vec::new();
    src.read_to_end(&mut got).unwrap();
    watcher.join().unwrap();
    assert!(got == data, "content differs");
    // The new URL continued where the old one stopped: nothing re-downloaded.
    let paths = server.paths.lock().unwrap().clone();
    let ranges = server.ranges.lock().unwrap().clone();
    let first_fresh = paths
        .iter()
        .position(|p| p.contains("fresh"))
        .expect("fresh URL used");
    assert_eq!(
        ranges[first_fresh].as_deref(),
        Some(format!("bytes={FIRST_REQUEST}-{}", FIRST_REQUEST + REQUEST_MAX - 1).as_str())
    );
}

#[test]
fn expired_on_open_is_a_distinct_error() {
    let server = serve(
        pattern(1000),
        ServerOpts {
            forbid_from: Some(0),
            ..ranged()
        },
    );
    match http::open(&HttpStream::new(&server.url)) {
        Err(musicah::Error::StreamExpired) => {}
        Err(e) => panic!("unexpected error: {e}"),
        Ok(_) => panic!("open should fail"),
    }
}

#[test]
fn transient_403_on_open_recovers_on_same_url() {
    let data = pattern(64 * 1024);
    let server = serve(
        data.clone(),
        ServerOpts {
            forbid_first: 2,
            ..ranged()
        },
    );
    let (mut src, _net) = http::open(&HttpStream::new(&server.url)).unwrap();
    let mut got = Vec::new();
    src.read_to_end(&mut got).unwrap();
    assert!(got == data, "content differs after transient 403s");
    assert_eq!(
        server.ranges.lock().unwrap().len(),
        3,
        "2 transient 403s + 1 successful 206"
    );
}

#[test]
fn engine_reports_expiry_and_resumes_after_refresh() {
    // 30 s of 48 kHz stereo 16-bit = 5.76 MB: the second range request expires.
    let frames = 30 * RATE;
    let opts = ServerOpts {
        forbid_from: Some(1),
        fresh_token: Some("fresh".into()),
        ..ranged()
    };
    let server = serve(ramp_wav_bytes(frames), opts);
    let capture = Arc::new(Mutex::new(Vec::new()));
    let (engine, events) = Engine::spawn(Box::new(
        NullOutput::new(Pace::Fast).capturing(capture.clone()),
    ));
    engine.send(Command::SetNormalization(
        musicah::dsp::gain::Normalization {
            enabled: false,
            ..Default::default()
        },
    ));
    let mut s = HttpStream::new(&server.url);
    s.container_hint = Some("wav".into());
    engine.load(MediaRequest {
        info: TrackInfo::new(TrackRef::Http(server.url.clone()), "long ramp"),
        input: MediaInput::Http(s),
    });
    let mut expiries = 0;
    loop {
        match events
            .recv_timeout(Duration::from_secs(10))
            .expect("engine event")
        {
            Event::StreamExpired { refresh, .. } => {
                expiries += 1;
                let mut fresh = HttpStream::new(format!("{}?token=fresh", server.url));
                fresh.container_hint = Some("wav".into());
                refresh.refresh(fresh);
            }
            Event::Ended => break,
            ev @ (Event::Error(_) | Event::LoadFailed { .. }) => panic!("{ev:?}"),
            _ => {}
        }
    }
    assert_eq!(expiries, 1);
    let out = capture.lock().unwrap();
    assert_eq!(out.len() / 2, frames as usize, "every frame played once");
    let last = out.as_chunks::<2>().0.last().unwrap();
    assert_eq!(frame_of(last[0]), (frames - 1) % 30_000);
}

/// A server that accepts connections and answers them with `reply`, or never
/// if it is empty.
fn raw_server(reply: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a.wav", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for mut socket in listener.incoming().flatten() {
            let _ = socket.read(&mut [0; 4096]);
            let _ = socket.write_all(reply.as_bytes());
            if reply.is_empty() {
                open.push(socket);
            }
        }
    });
    url
}

#[test]
fn moving_while_a_track_opens_starts_from_its_beginning() {
    let server = serve(ramp_wav_bytes(10 * RATE), ranged());
    let request = || {
        let mut request = http_request(&server.url);
        if let MediaInput::Http(stream) = &mut request.input {
            stream.container_hint = Some("wav".into());
        }
        Box::new(request)
    };
    let (engine, events) = Engine::spawn(Box::new(NullOutput::new(Pace::Realtime)));
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    engine.load(*request());
    while !matches!(next(), Event::Loaded { .. }) {}
    std::thread::sleep(Duration::from_millis(400));

    // Not from where the previous track was, and the steps add up.
    engine.send(Command::Load {
        id: 1,
        request: request(),
        paused: true,
    });
    engine.seek_by(2);
    engine.seek_by(3);
    let reached = Duration::from_secs(5);
    while !matches!(next(), Event::Seeked(at) if at == reached) {}
}

fn http_request(url: &str) -> MediaRequest {
    MediaRequest {
        info: TrackInfo::new(TrackRef::Http(url.into()), "track"),
        input: MediaInput::Http(HttpStream::new(url)),
    }
}

#[test]
fn a_server_that_never_answers_does_not_block_the_engine() {
    let (engine, events) = Engine::spawn(Box::new(NullOutput::new(Pace::Fast)));
    engine.load(http_request(&raw_server("")));
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    engine.send(Command::Stop);
    assert!(matches!(
        events.recv_timeout(Duration::from_secs(5)),
        Ok(Event::Stopped)
    ));
    drop(engine);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn an_expired_stream_that_cannot_be_renewed_ends_the_track() {
    let opts = ServerOpts {
        forbid_from: Some(1),
        ..ranged()
    };
    let server = serve(ramp_wav_bytes(30 * RATE), opts);
    let (engine, events) = Engine::spawn(Box::new(NullOutput::new(Pace::Fast)));
    let mut request = http_request(&server.url);
    if let MediaInput::Http(s) = &mut request.input {
        s.container_hint = Some("wav".into());
    }
    engine.load(request);
    let mut failed = false;
    loop {
        match events
            .recv_timeout(Duration::from_secs(10))
            .expect("engine event")
        {
            Event::StreamExpired { refresh, .. } => refresh.give_up("no new URL"),
            Event::Error(message) => {
                assert!(message.contains("no new URL"), "{message}");
                failed = true;
            }
            Event::Ended => break,
            _ => {}
        }
    }
    assert!(failed);
}

#[test]
fn impossible_ranges_are_refused() {
    let url = raw_server(
        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-99/10\r\nContent-Length: 0\r\n\r\n",
    );
    assert!(http::open(&HttpStream::new(&url)).is_err());
}

#[test]
fn addresses_refused_again_and_again_end_the_track() {
    let opts = ServerOpts {
        forbid_from: Some(1),
        ..ranged()
    };
    let server = serve(ramp_wav_bytes(30 * RATE), opts);
    let (engine, events) = Engine::spawn(Box::new(NullOutput::new(Pace::Fast)));
    let mut request = http_request(&server.url);
    if let MediaInput::Http(s) = &mut request.input {
        s.container_hint = Some("wav".into());
    }
    engine.load(request);
    let (mut renewals, mut failed) = (0, false);
    loop {
        match events
            .recv_timeout(Duration::from_secs(10))
            .expect("engine event")
        {
            Event::StreamExpired { refresh, .. } => {
                renewals += 1;
                assert!(renewals < 10, "it never ends");
                refresh.refresh(HttpStream::new(&server.url));
            }
            Event::Error(_) => failed = true,
            Event::Ended => break,
            _ => {}
        }
    }
    assert!(failed);
}

/// Serves only the first `good` bytes of `data`: what comes after never
/// arrives.
fn stalling_server(data: Vec<u8>, good: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a.flac", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for mut socket in listener.incoming().flatten() {
            let mut head = [0; 4096];
            let read = socket.read(&mut head).unwrap_or(0);
            let head = String::from_utf8_lossy(&head[..read]).to_lowercase();
            let range = head
                .split("bytes=")
                .nth(1)
                .and_then(|rest| rest.lines().next())
                .unwrap();
            let (start, end) = range.trim().split_once('-').unwrap();
            let start: usize = start.parse().unwrap();
            let end = end.parse::<usize>().unwrap().min(data.len() - 1);
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\n\r\n",
                data.len(),
                end - start + 1
            );
            let _ = socket.write_all(head.as_bytes());
            if start < good {
                let _ = socket.write_all(&data[start..(end + 1).min(good)]);
            }
            open.push(socket);
        }
    });
    url
}

#[test]
fn seeking_where_nothing_arrives_does_not_block_the_engine() {
    let Some(flac) = noise_flac(60) else {
        eprintln!("skipped: ffmpeg not available");
        return;
    };
    let (engine, events) = Engine::spawn(Box::new(NullOutput::new(Pace::Realtime)));
    let mut request = http_request(&stalling_server(flac, 1_000_000));
    if let MediaInput::Http(s) = &mut request.input {
        s.container_hint = Some("flac".into());
    }
    engine.load(request);
    loop {
        if let Event::Loaded { .. } = events.recv_timeout(Duration::from_secs(5)).unwrap() {
            break;
        }
    }
    engine.send(Command::Seek(Duration::from_secs(40)));
    std::thread::sleep(Duration::from_millis(100));
    engine.send(Command::Pause);
    engine.send(Command::SetVolume(0.5));
    std::thread::sleep(Duration::from_millis(100));
    let status = engine.status();
    assert_eq!((status.state, status.volume), (PlaybackState::Paused, 0.5));
    assert!(events.try_recv().is_err(), "the seek cannot be over");

    engine.send(Command::Stop);
    assert!(matches!(
        events.recv_timeout(Duration::from_secs(1)),
        Ok(Event::Stopped)
    ));
}

#[test]
fn a_url_cut_short_is_recognized() {
    let data = pattern(3 * MIB);
    let ask = |opts: ServerOpts, len: Option<u64>| {
        let server = serve(data.clone(), opts);
        let mut stream = HttpStream::new(&server.url);
        stream.content_length = len;
        http::serves_the_end(&stream)
    };
    let len = Some(data.len() as u64);
    let refusing = || ServerOpts {
        forbid_from: Some(0),
        ..ranged()
    };
    assert_eq!(ask(ranged(), len), Some(true));
    assert_eq!(ask(refusing(), len), Some(false));
    // Too short to tell, or of unknown length.
    assert_eq!(ask(refusing(), Some(MIB as u64)), None);
    assert_eq!(ask(refusing(), None), None);
}
