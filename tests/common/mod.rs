//! Helpers shared by the integration tests: WAV fixtures and a local HTTP server.
#![allow(dead_code)] // each test binary uses a subset

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use musicah::dsp::gain::Normalization;
use musicah::engine::output::{NullOutput, Pace};
use musicah::engine::{Command, Engine, Event};

pub const RATE: u32 = 48_000;

/// Bytes of a 16-bit stereo WAV whose left sample of frame `i` encodes
/// `i % 30_000` and the right one its negation.
pub fn ramp_wav_bytes(frames: u32) -> Vec<u8> {
    ramp_wav_bytes_custom(RATE, 0, frames)
}

/// Like [`ramp_wav_bytes`] with a sample rate and a starting ramp value:
/// frame `i` encodes `(start + i) % 30_000`.
pub fn ramp_wav_bytes_custom(rate: u32, start: u32, frames: u32) -> Vec<u8> {
    let data_len = frames * 4;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&2u16.to_le_bytes()); // channels
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let v = ((start + i) % 30_000) as i16;
        b.extend_from_slice(&v.to_le_bytes());
        b.extend_from_slice(&(-v).to_le_bytes());
    }
    b
}

/// Where this test program writes: a folder of cargo, emptied by `cargo clean`.
fn test_dir() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(env!("CARGO_CRATE_NAME"))
}

/// Writes [`ramp_wav_bytes_custom`] to a temporary file.
pub fn ramp_wav_custom(name: &str, rate: u32, start: u32, frames: u32) -> PathBuf {
    let dir = test_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, ramp_wav_bytes_custom(rate, start, frames)).unwrap();
    path
}

/// Writes [`ramp_wav_bytes`] to a temporary file.
pub fn ramp_wav(name: &str, frames: u32) -> PathBuf {
    ramp_wav_custom(name, RATE, 0, frames)
}

/// An engine whose output, always as fast as possible, ends up in the vector.
/// Unity volume and no normalization: it must be equal to the source.
pub fn capturing_engine() -> (Engine, Receiver<Event>, Arc<Mutex<Vec<f32>>>) {
    let capture = Arc::new(Mutex::new(Vec::new()));
    let output = NullOutput::new(Pace::Fast).capturing(capture.clone());
    let (engine, events) = Engine::spawn(Box::new(output));
    engine.send(Command::SetNormalization(Normalization {
        enabled: false,
        ..Default::default()
    }));
    (engine, events, capture)
}

/// Decoded left sample back to the frame index it encodes.
pub fn frame_of(sample: f32) -> u32 {
    (sample * 32768.0).round() as u32
}

/// Deterministic test payload.
pub fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i * 31 + i / 7919) % 251) as u8)
        .collect()
}

#[derive(Clone, Default)]
pub struct ServerOpts {
    /// Honour `Range` requests (206); otherwise always send the whole body (200).
    pub ranges: bool,
    /// Requests with index >= this get 403 (expired URL)...
    pub forbid_from: Option<usize>,
    /// Requests with index < this get 403 (cold-start CDN 403 before 206).
    pub forbid_first: usize,
    /// ...unless their path contains this token (a refreshed URL).
    pub fresh_token: Option<String>,
    /// The first response is cut after this many body bytes.
    pub cut_first_after: Option<usize>,
    /// Pause after every 16 KiB of body.
    pub chunk_delay: Option<Duration>,
}

pub struct TestServer {
    pub url: String,
    /// `Range` header of every request (`None` if absent), in order.
    pub ranges: Arc<Mutex<Vec<Option<String>>>>,
    /// Request paths, in order.
    pub paths: Arc<Mutex<Vec<String>>>,
}

/// Serves `data` on 127.0.0.1 until the test process exits.
pub fn serve(data: Vec<u8>, opts: ServerOpts) -> TestServer {
    let mut server = serve_files(vec![("/track.bin".into(), data)], opts);
    server.url.push_str("/track.bin");
    server
}

/// Serves several files by path (the query is ignored). `url` is the base URL.
pub fn serve_files(files: Vec<(String, Vec<u8>)>, opts: ServerOpts) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = Arc::new(Server {
        files: files.into_iter().collect(),
        opts,
        count: AtomicUsize::new(0),
        ranges: Arc::default(),
        paths: Arc::default(),
    });
    let test_server = TestServer {
        url: format!("http://{}", listener.local_addr().unwrap()),
        ranges: server.ranges.clone(),
        paths: server.paths.clone(),
    };
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let server = server.clone();
            thread::spawn(move || server.answer(conn));
        }
    });
    test_server
}

struct Server {
    files: HashMap<String, Vec<u8>>,
    opts: ServerOpts,
    count: AtomicUsize,
    ranges: Arc<Mutex<Vec<Option<String>>>>,
    paths: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn answer(&self, conn: TcpStream) -> std::io::Result<()> {
        let mut reader = BufReader::new(conn.try_clone()?);
        let mut request_line = String::new();
        reader.read_line(&mut request_line)?;
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_string();
        let mut range = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("range")
            {
                range = Some(v.trim().to_string());
            }
        }
        let index = self.count.fetch_add(1, Ordering::SeqCst);
        self.ranges.lock().unwrap().push(range.clone());
        self.paths.lock().unwrap().push(path.clone());
        let mut out = conn;
        let opts = &self.opts;
        let fresh = opts
            .fresh_token
            .as_deref()
            .is_some_and(|t| path.contains(t));
        if !fresh && (index < opts.forbid_first || opts.forbid_from.is_some_and(|n| index >= n)) {
            out.write_all(
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            return Ok(());
        }
        let Some(data) = self.files.get(path.split('?').next().unwrap_or("")) else {
            return out.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        };
        let total = data.len();
        let parsed = range
            .as_deref()
            .and_then(|r| r.strip_prefix("bytes="))
            .and_then(|r| {
                let (a, b) = r.split_once('-')?;
                let a: usize = a.parse().ok()?;
                let b: usize = if b.is_empty() {
                    total - 1
                } else {
                    b.parse::<usize>().ok()?.min(total - 1)
                };
                Some((a, b))
            });
        let (head, body) = match parsed {
            Some((a, b)) if opts.ranges => (
                format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{total}\r\nConnection: close\r\n\r\n",
                    b - a + 1
                ),
                &data[a..=b],
            ),
            _ => (
                format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"),
                &data[..],
            ),
        };
        out.write_all(head.as_bytes())?;
        let limit = if index == 0 {
            opts.cut_first_after.unwrap_or(usize::MAX)
        } else {
            usize::MAX
        };
        let body = &body[..body.len().min(limit)];
        for chunk in body.chunks(16 * 1024) {
            out.write_all(chunk)?;
            if let Some(d) = opts.chunk_delay {
                thread::sleep(d);
            }
        }
        out.flush()
    }
}

/// An HLS fMP4 VOD rendition (AAC, 2 s segments) made by ffmpeg, loaded in
/// memory: `(path, bytes)` pairs with `/list.m3u8` first. `None` if ffmpeg
/// is not available.
pub fn hls_fixture(seconds: u32) -> Option<Vec<(String, Vec<u8>)>> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = test_dir().join(format!("hls-{n}"));
    std::fs::create_dir_all(&dir).ok()?;
    let status = std::process::Command::new("ffmpeg")
        .current_dir(&dir)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!(
            "sine=frequency=440:sample_rate=44100:duration={seconds}"
        ))
        .args([
            "-ac",
            "2",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-f",
            "hls",
            "-hls_time",
            "2",
        ])
        .args(["-hls_playlist_type", "vod", "-hls_segment_type", "fmp4"])
        .args([
            "-hls_fmp4_init_filename",
            "init.mp4",
            "-hls_segment_filename",
            "seg%03d.m4s",
            "list.m3u8",
        ])
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let mut files = vec![(
        "/list.m3u8".to_string(),
        std::fs::read(dir.join("list.m3u8")).ok()?,
    )];
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    names.sort();
    for name in names.into_iter().filter(|n| n != "list.m3u8") {
        files.push((format!("/{name}"), std::fs::read(dir.join(&name)).ok()?));
    }
    let _ = std::fs::remove_dir_all(&dir);
    Some(files)
}

/// Noise, so that it does not compress; `None` without ffmpeg.
pub fn noise_flac(seconds: u32) -> Option<Vec<u8>> {
    let source = format!("anoisesrc=d={seconds}:r=48000");
    let output = std::process::Command::new("ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &source,
            "-ac",
            "2",
            "-f",
            "flac",
            "-",
        ])
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}
