//! HTTP(S) source with an in-memory buffer of the whole track.
//!
//! - The track is downloaded by a fetcher thread into RAM, in 256 KiB blocks,
//!   with `Range` requests of at most [`REQUEST_MAX`] bytes (large unranged
//!   requests get throttled by some CDNs). The streaming buffer is never
//!   written to disk (explicit offline downloads are a separate `yt-dlp`
//!   path).
//! - The fetcher downloads from the position the decoder is reading; after a
//!   seek to a part not yet downloaded it abandons the current request and
//!   restarts there. Holes left behind are filled afterwards.
//! - The decoder (engine thread) reads through [`HttpSource`]; before decoding
//!   the engine asks [`NetBuffer::ready_ahead`] so that a network stall turns
//!   into a wait the engine can interrupt, not a blocked read.
//! - Network errors are retried with backoff. 401/403/410 mean the URL has
//!   expired ([`NetError::Expired`]): downloading pauses, reads wait, and a
//!   new URL given through [`StreamRefresh`] resumes it from the same byte,
//!   keeping every block already in RAM.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use symphonia::core::io::MediaSource;
use ureq::http::Response;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Body};

use super::NetSource;
pub use super::StreamRefresh;
use crate::error::{Error, Result};
use crate::types::HttpStream;

/// Size of a buffer block.
pub const BLOCK_SIZE: u64 = 256 * 1024;
/// Maximum size of a single `Range` request.
pub const REQUEST_MAX: u64 = 4 * 1024 * 1024;
/// Size of the request that opens a stream. YouTube may refuse what comes after
/// the first MiB: asking for no more lets the music start, and leaves about a
/// minute to find another URL.
pub const FIRST_REQUEST: u64 = 1024 * 1024;
/// Largest track accepted (it is kept entirely in RAM).
pub const MAX_LEN: u64 = 512 * 1024 * 1024;
/// How long a read waits for missing data before failing (default).
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Retries for transient network errors, per position. After these, the
/// download goes on trying only while there is still audio to play.
pub(crate) const MAX_RETRIES: u32 = 4;
/// Quick retries on the *same* URL when `open` hits HTTP 403 on a non-expired
/// URL (YouTube's `googlevideo.com` CDN frequently rejects freshly minted
/// `TVHTML5` URLs with 403 for the first ~0.5–1.5 s before serving 206).
const MAX_FORBIDDEN_OPEN_RETRIES: u32 = 4;
/// Quick retries on the *same* URL when a mid-stream request hits HTTP 403 on
/// a URL whose `expire=` timestamp is still well in the future.
const MAX_FORBIDDEN_FETCHER_RETRIES: u32 = 2;
/// How long an unused connection may serve again: opening another takes longer
/// than many answers.
pub(crate) const IDLE_CONNECTION: Duration = Duration::from_secs(60);
/// Below this many buffered bytes ahead, the reader counts as starving.
const STARVING: u64 = 64 * 1024;
/// New URLs refused in a row before giving up on the track.
const MAX_REFUSED_RENEWALS: u32 = 3;

/// Why a network source stopped delivering data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    /// 401/403/410: the URL expired or is not authorized; resolve it again.
    Expired,
    /// Another HTTP status: one that retrying will not fix (e.g. 404, 416), or
    /// 429 and 5xx when they persisted after the retries.
    Status(u16),
    /// The server ignores `Range` and the data needed is not the next byte.
    RangeUnsupported,
    /// Transport error that persisted after the retries.
    Network(String),
    /// The server contradicts itself, or nobody could renew the URL.
    Other(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetError::Expired => write!(f, "stream URL expired (HTTP 401/403/410)"),
            NetError::Status(s) => write!(f, "HTTP status {s}"),
            NetError::RangeUnsupported => write!(f, "server does not support range requests"),
            NetError::Network(m) => write!(f, "network error: {m}"),
            NetError::Other(m) => write!(f, "{m}"),
        }
    }
}

impl NetError {
    fn to_io(&self) -> io::Error {
        let kind = match self {
            NetError::Expired => io::ErrorKind::PermissionDenied,
            NetError::Network(_) => io::ErrorKind::ConnectionAborted,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, self.to_string())
    }
}

impl From<NetError> for Error {
    fn from(error: NetError) -> Self {
        match error {
            NetError::Expired => Error::StreamExpired,
            NetError::Network(message) => Error::Offline(message),
            NetError::Status(429) => Error::limited(error.to_string()),
            other => Error::Media(other.to_string()),
        }
    }
}

struct State {
    /// The whole track; zero-initialized, so untouched pages cost no RAM. While
    /// `growing`, only what arrived so far.
    data: Vec<u8>,
    /// The track arrives in order, and its size is known only at the end.
    growing: bool,
    /// Valid bytes from the start of each block.
    filled: Vec<u32>,
    /// Where the decoder is reading (fetch priority).
    read_pos: u64,
    error: Option<NetError>,
    /// New URL handed over after expiry, picked up by the fetcher.
    refreshed: Option<HttpStream>,
    on_expired: Option<Box<dyn Fn() + Send>>,
    /// URLs renewed since the last byte received.
    renewals: u32,
    closed: bool,
}

impl State {
    fn block_len(&self, b: usize) -> u64 {
        let start = b as u64 * BLOCK_SIZE;
        (self.data.len() as u64 - start).min(BLOCK_SIZE)
    }

    fn complete(&self, b: usize) -> bool {
        u64::from(self.filled[b]) >= self.block_len(b)
    }

    fn all_complete(&self) -> bool {
        !self.growing && (0..self.filled.len()).all(|b| self.complete(b))
    }

    /// Bytes available contiguously from `pos`.
    fn contiguous_from(&self, pos: u64) -> u64 {
        let len = self.data.len() as u64;
        let mut b = (pos / BLOCK_SIZE) as usize;
        let mut at = pos;
        while at < len {
            let block_start = b as u64 * BLOCK_SIZE;
            let valid_end = block_start + u64::from(self.filled[b]);
            if valid_end <= at {
                break;
            }
            at = valid_end;
            if !self.complete(b) {
                break;
            }
            b += 1;
        }
        at.saturating_sub(pos)
    }

    /// The first byte the reader will miss, or the end of the track.
    fn needed(&self) -> u64 {
        self.read_pos + self.contiguous_from(self.read_pos)
    }

    /// True if the reader is about to run out of data.
    fn starving(&self) -> bool {
        let needed = self.needed();
        !self.has_all_from(needed) && needed.saturating_sub(self.read_pos) < STARVING
    }

    /// Nothing comes after `pos`.
    fn has_all_from(&self, pos: u64) -> bool {
        !self.growing && pos >= self.data.len() as u64
    }

    /// Adds the next bytes of a track that is growing.
    fn append(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        let blocks = self.data.chunks(BLOCK_SIZE as usize);
        self.filled = blocks.map(|block| block.len() as u32).collect();
    }

    /// Next byte range to download: from the first incomplete block at or
    /// after the read position (then from the start), over consecutive
    /// incomplete blocks, at most [`REQUEST_MAX`] bytes.
    fn next_range(&self) -> Option<(u64, u64)> {
        let blocks = self.filled.len();
        let first = ((self.read_pos / BLOCK_SIZE) as usize).min(blocks.saturating_sub(1));
        let b = (first..blocks)
            .chain(0..first)
            .find(|&b| !self.complete(b))?;
        let start = b as u64 * BLOCK_SIZE + u64::from(self.filled[b]);
        let mut end = b as u64 * BLOCK_SIZE + self.block_len(b);
        let mut next = b + 1;
        while next < blocks && !self.complete(next) && self.filled[next] == 0 {
            let next_end = next as u64 * BLOCK_SIZE + self.block_len(next);
            if next_end - start > REQUEST_MAX {
                break;
            }
            end = next_end;
            next += 1;
        }
        Some((start, end))
    }

    /// Copies downloaded bytes at `pos` (contiguous with what each touched
    /// block already holds).
    fn store(&mut self, pos: u64, bytes: &[u8]) {
        self.renewals = 0;
        let end = pos + bytes.len() as u64;
        self.data[pos as usize..end as usize].copy_from_slice(bytes);
        let mut b = (pos / BLOCK_SIZE) as usize;
        while (b as u64 * BLOCK_SIZE) < end {
            let block_start = b as u64 * BLOCK_SIZE;
            let valid = (end - block_start).min(self.block_len(b)) as u32;
            self.filled[b] = self.filled[b].max(valid);
            b += 1;
        }
    }
}

/// Download state shared by the fetcher, the reader and the engine.
pub struct NetBuffer {
    state: Mutex<State>,
    cond: Condvar,
}

impl NetBuffer {
    fn new(len: u64) -> Self {
        let blocks = len.div_ceil(BLOCK_SIZE) as usize;
        Self::holding(vec![0; len as usize], vec![0; blocks])
    }

    /// A track that is here already.
    #[cfg(test)]
    pub(super) fn full(data: Vec<u8>) -> Self {
        let blocks = data.chunks(BLOCK_SIZE as usize);
        let filled = blocks.map(|block| block.len() as u32).collect();
        Self::holding(data, filled)
    }

    /// A track of unknown size: see [`Self::append`].
    pub(super) fn growing() -> Self {
        let buffer = Self::holding(Vec::new(), Vec::new());
        buffer.lock().growing = true;
        buffer
    }

    /// Adds the next bytes. `false` if nobody wants them any more.
    pub(super) fn append(&self, bytes: &[u8]) -> bool {
        let mut s = self.lock();
        if s.closed || s.error.is_some() {
            return false;
        }
        if (s.data.len() + bytes.len()) as u64 > MAX_LEN {
            s.error = Some(NetError::Other("track too large to buffer in RAM".into()));
        } else {
            s.append(bytes);
        }
        let wanted = s.error.is_none();
        drop(s);
        self.cond.notify_all();
        wanted
    }

    /// Nothing more to add: now the size is known.
    pub(super) fn finish(&self) {
        let mut s = self.lock();
        s.data.shrink_to_fit();
        s.growing = false;
        drop(s);
        self.cond.notify_all();
    }

    /// Waits until there is something after `pos`, or there will never be.
    pub(super) fn wait_past(&self, pos: u64) {
        let mut s = self.lock();
        while s.growing && s.error.is_none() && s.data.len() as u64 <= pos {
            s = self.cond.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn holding(data: Vec<u8>, filled: Vec<u32>) -> Self {
        NetBuffer {
            state: Mutex::new(State {
                data,
                growing: false,
                filled,
                read_pos: 0,
                error: None,
                refreshed: None,
                on_expired: None,
                renewals: 0,
                closed: false,
            }),
            cond: Condvar::new(),
        }
    }

    /// The whole track is here: it can be read again, even once closed.
    pub(super) fn complete(&self) -> bool {
        self.lock().all_complete()
    }

    /// The rest of the track is still on its way.
    pub(super) fn arriving(&self) -> bool {
        let s = self.lock();
        let going_on = !s.closed && matches!(s.error, None | Some(NetError::Expired));
        going_on && !s.all_complete()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Total size of the track in bytes, or of what arrived so far if nobody
    /// knows it yet.
    pub fn len(&self) -> u64 {
        self.lock().data.len() as u64
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn error(&self) -> Option<NetError> {
        self.lock().error.clone()
    }

    pub(super) fn fail(&self, error: NetError) {
        self.lock().error = Some(error);
        self.cond.notify_all();
    }

    /// Fetcher side: marks the URL expired and waits for a new one.
    /// Returns `None` if the source was closed or given up meanwhile.
    fn wait_refresh(&self) -> Option<HttpStream> {
        let mut s = self.lock();
        if s.renewals >= MAX_REFUSED_RENEWALS {
            s.error = Some(NetError::Other("every new address is refused".into()));
            self.cond.notify_all();
            return None;
        }
        s.error = Some(NetError::Expired);
        if let Some(notify) = &s.on_expired {
            notify();
        }
        self.cond.notify_all();
        loop {
            if s.closed {
                return None;
            }
            if let Some(stream) = s.refreshed.take() {
                s.renewals += 1;
                return Some(stream);
            }
            if s.error != Some(NetError::Expired) {
                return None;
            }
            s = self.cond.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Waits before the next attempt. `false` after too many, if the reader has
    /// nothing left: the download is over.
    pub(super) fn retry(&self, retries: &mut u32, error: NetError) -> bool {
        *retries += 1;
        if *retries > MAX_RETRIES && self.lock().starving() {
            self.fail(error);
            return false;
        }
        thread::sleep(backoff(*retries));
        true
    }
}

/// [`MediaSource`] over a [`NetBuffer`].
pub struct HttpSource {
    buffer: Arc<NetBuffer>,
    pos: u64,
    read_timeout: Duration,
}

impl HttpSource {
    pub(super) fn new(buffer: Arc<NetBuffer>) -> Self {
        HttpSource {
            buffer,
            pos: 0,
            read_timeout: READ_TIMEOUT,
        }
    }

    /// How long a read waits for missing data (default [`READ_TIMEOUT`]).
    pub fn set_read_timeout(&mut self, timeout: Duration) {
        self.read_timeout = timeout;
    }
}

impl Drop for HttpSource {
    fn drop(&mut self) {
        // The fetcher notices at its next chunk and exits. A complete track may
        // have another reader.
        if !self.buffer.complete() {
            self.buffer.close();
        }
    }
}

impl Read for HttpSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut deadline = Instant::now() + self.read_timeout;
        let mut s = self.buffer.lock();
        if out.is_empty() || s.has_all_from(self.pos) {
            return Ok(0);
        }
        let mut arrived = s.data.len();
        s.read_pos = self.pos;
        loop {
            let b = (self.pos / BLOCK_SIZE) as usize;
            let filled = s.filled.get(b).copied().unwrap_or(0);
            let valid_end = b as u64 * BLOCK_SIZE + u64::from(filled);
            if valid_end > self.pos {
                let n = ((valid_end - self.pos) as usize).min(out.len());
                let at = self.pos as usize;
                out[..n].copy_from_slice(&s.data[at..at + n]);
                self.pos += n as u64;
                s.read_pos = self.pos;
                return Ok(n);
            }
            if s.has_all_from(self.pos) {
                return Ok(0);
            }
            if s.closed {
                return Err(io::Error::other("the stream was closed"));
            }
            // An expired URL waits for a refresh (up to the read timeout).
            if let Some(e) = s.error.as_ref().filter(|e| **e != NetError::Expired) {
                return Err(e.to_io());
            }
            let now = Instant::now();
            if s.data.len() > arrived {
                // Far from here, but getting closer.
                arrived = s.data.len();
                deadline = now + self.read_timeout;
            }
            if now >= deadline {
                return Err(match &s.error {
                    Some(e) => e.to_io(), // expired and never refreshed
                    None => io::Error::new(io::ErrorKind::TimedOut, "no data from the network"),
                });
            }
            // Wake the fetcher so it can move to our position.
            self.buffer.cond.notify_all();
            s = self
                .buffer
                .cond
                .wait_timeout(s, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl Seek for HttpSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let mut s = self.buffer.lock();
        // The reader looks for the end only to know how far it may go.
        let len = i128::from(if s.growing {
            MAX_LEN
        } else {
            s.data.len() as u64
        });
        let target = match to {
            SeekFrom::Start(p) => i128::from(p),
            SeekFrom::Current(d) => i128::from(self.pos) + i128::from(d),
            SeekFrom::End(d) => len + i128::from(d),
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = target.min(len) as u64;
        s.read_pos = self.pos;
        drop(s);
        self.buffer.cond.notify_all();
        Ok(self.pos)
    }
}

impl MediaSource for HttpSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        let s = self.buffer.lock();
        (!s.growing).then_some(s.data.len() as u64)
    }
}

impl NetSource for NetBuffer {
    fn size(&self) -> u64 {
        self.len()
    }

    fn ready_ahead(&self, min: u64) -> bool {
        let s = self.lock();
        if s.closed || s.error.as_ref().is_some_and(|e| *e != NetError::Expired) {
            return true;
        }
        let needed = s.needed();
        needed.saturating_sub(s.read_pos) >= min || s.has_all_from(needed)
    }

    fn refresh(&self, stream: HttpStream) {
        let mut s = self.lock();
        s.refreshed = Some(stream);
        if s.error == Some(NetError::Expired) {
            s.error = None;
        }
        drop(s);
        self.cond.notify_all();
    }

    fn on_expired(&self, notify: Box<dyn Fn() + Send>) {
        let mut s = self.lock();
        if s.error == Some(NetError::Expired) {
            notify();
        }
        s.on_expired = Some(notify);
    }

    fn give_up(&self, reason: String) {
        let mut s = self.lock();
        if s.error == Some(NetError::Expired) {
            s.error = Some(NetError::Other(reason));
        }
        drop(s);
        self.cond.notify_all();
    }

    fn close(&self) {
        self.lock().closed = true;
        self.cond.notify_all();
    }

    fn closed(&self) -> bool {
        self.lock().closed
    }
}

// ---------------------------------------------------------------------------
// Requests

/// TLS settings of every connection: the certificates trusted by the system.
fn tls_config() -> TlsConfig {
    TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build()
}

pub(crate) fn agent() -> Agent {
    Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_resolve(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(15)))
        // Byte ranges and sizes are those of the file itself.
        .accept_encoding("")
        .tls_config(tls_config())
        .build()
        .new_agent()
}

/// For small answers: `timeout` covers the whole request, and an error status is
/// an error.
pub(crate) fn agent_with_timeout(timeout: Duration) -> Agent {
    Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_idle_age(IDLE_CONNECTION)
        .tls_config(tls_config())
        .build()
        .new_agent()
}

/// Outcome of one request.
enum Fetch {
    /// Body bytes `[start, end)`; `ranged` is false if the server sent the
    /// whole resource (200) instead.
    Ok {
        body: Body,
        start: u64,
        end: u64,
        total: Option<u64>,
        ranged: bool,
    },
    /// Worth retrying (network, 5xx, 429).
    Retry(NetError),
    /// HTTP 403: may be a cold-start CDN rejection on a freshly minted URL or
    /// a genuinely expired URL.
    Forbidden,
    /// Retrying will not help.
    Fatal(NetError),
}

fn request(agent: &Agent, stream: &HttpStream, start: u64, end: u64) -> Fetch {
    let mut req = agent.get(&stream.url);
    for (k, v) in &stream.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    req = req.header("Range", format!("bytes={start}-{}", end - 1));
    let resp: Response<Body> = match req.call() {
        Ok(r) => r,
        Err(e) => return Fetch::Retry(NetError::Network(e.to_string())),
    };
    let status = resp.status().as_u16();
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    match status {
        206 => {
            let Some((r_start, r_end, total)) =
                header("content-range").and_then(|v| parse_content_range(&v))
            else {
                return Fetch::Fatal(NetError::Other("206 without a valid Content-Range".into()));
            };
            if r_start != start {
                return Fetch::Fatal(NetError::Other(format!(
                    "asked bytes {start}.., got {r_start}.."
                )));
            }
            if r_end < start || total.is_some_and(|total| r_end >= total) {
                return Fetch::Fatal(NetError::Other(format!("invalid range {r_start}-{r_end}")));
            }
            Fetch::Ok {
                body: resp.into_body(),
                start,
                end: r_end + 1,
                total,
                ranged: true,
            }
        }
        200 => {
            let total = header("content-length").and_then(|v| v.trim().parse().ok());
            if start != 0 {
                return Fetch::Fatal(NetError::RangeUnsupported);
            }
            let end = total.or(stream.content_length).unwrap_or(0);
            Fetch::Ok {
                body: resp.into_body(),
                start: 0,
                end,
                total,
                ranged: false,
            }
        }
        401 | 410 => Fetch::Fatal(NetError::Expired),
        403 => Fetch::Forbidden,
        429 | 500..=599 => Fetch::Retry(NetError::Status(status)),
        other => Fetch::Fatal(NetError::Status(other)),
    }
}

/// Parses `bytes START-END/TOTAL` (TOTAL may be `*`).
fn parse_content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (a, b) = range.split_once('-')?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?, total))
}

/// Opens an HTTP stream: the first request (blocking) learns the size, then a
/// fetcher thread keeps downloading. Returns the source and its buffer.
pub fn open(stream: &HttpStream) -> Result<(HttpSource, Arc<NetBuffer>)> {
    let agent = agent();
    let mut attempt = 0;
    let mut forbidden_retries = 0;
    let (body, end, total, ranged) = loop {
        match request(&agent, stream, 0, FIRST_REQUEST) {
            Fetch::Ok {
                body,
                end,
                total,
                ranged,
                ..
            } => break (body, end, total, ranged),
            Fetch::Forbidden => {
                if is_known_expired(stream.expires_at)
                    || forbidden_retries >= MAX_FORBIDDEN_OPEN_RETRIES
                {
                    return Err(Error::StreamExpired);
                }
                forbidden_retries += 1;
                thread::sleep(forbidden_backoff(forbidden_retries));
            }
            Fetch::Fatal(e) => return Err(e.into()),
            Fetch::Retry(e) if attempt >= MAX_RETRIES => return Err(e.into()),
            Fetch::Retry(_) => {
                attempt += 1;
                thread::sleep(backoff(attempt));
            }
        }
    };
    let len = total
        .or(stream.content_length)
        .ok_or(Error::Unsupported("HTTP stream without a known length"))?;
    if len > MAX_LEN {
        return Err(Error::Unsupported("HTTP stream too large to buffer in RAM"));
    }
    let buffer = Arc::new(NetBuffer::new(len));
    let fetcher_buffer = buffer.clone();
    let stream = stream.clone();
    thread::Builder::new()
        .name("musicah-http".into())
        .spawn(move || {
            fetcher(
                agent,
                stream,
                fetcher_buffer,
                Some((body, 0, end.min(len))),
                ranged,
            )
        })
        .map_err(Error::Io)?;
    Ok((HttpSource::new(buffer.clone()), buffer))
}

/// Whether the last bytes of a stream can be had, which tells a URL that YouTube
/// cuts short. `None` if there is no telling. Only for the URLs of the quick way:
/// they never need the wait of [`MAX_FORBIDDEN_OPEN_RETRIES`].
pub fn serves_the_end(stream: &HttpStream) -> Option<bool> {
    let len = stream
        .content_length
        .filter(|len| *len > 2 * FIRST_REQUEST)?;
    match request(&agent(), stream, len - 1024, len) {
        Fetch::Ok { .. } => Some(true),
        Fetch::Forbidden => Some(false),
        Fetch::Fatal(_) | Fetch::Retry(_) => None,
    }
}

pub(crate) fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(250 * 2u64.pow(attempt.min(5)))
}

fn forbidden_backoff(attempt: u32) -> Duration {
    match attempt {
        1 => Duration::from_millis(300),
        2 => Duration::from_millis(400),
        3 => Duration::from_millis(500),
        _ => Duration::from_millis(700),
    }
}

pub(crate) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn is_known_expired(expires_at: Option<u64>) -> bool {
    expires_at.is_some_and(|exp| now_unix_secs() >= exp)
}

fn has_future_expiry(expires_at: Option<u64>) -> bool {
    expires_at.is_some_and(|exp| now_unix_secs().saturating_add(60) < exp)
}

fn fetcher(
    agent: Agent,
    mut stream: HttpStream,
    buf: Arc<NetBuffer>,
    first: Option<(Body, u64, u64)>,
    ranged: bool,
) {
    let mut current = first;
    let mut retries = 0;
    let mut forbidden_retries = 0;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        if buf.closed() {
            return;
        }
        let (body, mut pos, end) = match current.take() {
            Some(c) => c,
            None => {
                let Some((start, end)) = buf.lock().next_range() else {
                    return; // everything downloaded
                };
                if !ranged && start != 0 {
                    return buf.fail(NetError::RangeUnsupported);
                }
                match request(&agent, &stream, start, end) {
                    // A ranged reply never exceeds the request; an unranged
                    // one (start 0) carries the whole resource.
                    Fetch::Ok {
                        total: Some(total), ..
                    } if total != buf.len() => {
                        return buf.fail(NetError::Other(format!(
                            "length changed: {} -> {total}",
                            buf.len()
                        )));
                    }
                    Fetch::Ok {
                        body,
                        start,
                        end,
                        ranged,
                        ..
                    } => {
                        forbidden_retries = 0;
                        (
                            body,
                            start,
                            if ranged {
                                end.min(buf.len())
                            } else {
                                buf.len()
                            },
                        )
                    }
                    Fetch::Forbidden
                        if has_future_expiry(stream.expires_at)
                            && forbidden_retries < MAX_FORBIDDEN_FETCHER_RETRIES =>
                    {
                        forbidden_retries += 1;
                        thread::sleep(forbidden_backoff(forbidden_retries));
                        continue;
                    }
                    Fetch::Forbidden | Fetch::Fatal(NetError::Expired) => {
                        match buf.wait_refresh() {
                            Some(fresh) => {
                                stream = fresh;
                                retries = 0;
                                forbidden_retries = 0;
                                continue;
                            }
                            None => return,
                        }
                    }
                    Fetch::Fatal(e) => return buf.fail(e),
                    Fetch::Retry(e) => {
                        if !buf.retry(&mut retries, e) {
                            return;
                        }
                        continue;
                    }
                }
            }
        };
        let mut reader = body.into_reader();
        let request_start = pos;
        while pos < end {
            let want = ((end - pos) as usize).min(chunk.len());
            match reader.read(&mut chunk[..want]) {
                Ok(0) => {
                    // Truncated body: the next range resumes from here. A
                    // reply with no data at all counts as a failed attempt.
                    let empty = NetError::Network("empty response body".into());
                    if pos == request_start && !buf.retry(&mut retries, empty) {
                        return;
                    }
                    break;
                }
                Ok(n) => {
                    let mut s = buf.lock();
                    if s.closed {
                        return;
                    }
                    s.store(pos, &chunk[..n]);
                    pos += n as u64;
                    retries = 0;
                    // Abandon this request if the reader starves elsewhere.
                    let (needed, starving) = (s.needed(), s.starving());
                    drop(s);
                    buf.cond.notify_all();
                    if starving && (needed < pos || needed >= end) {
                        break;
                    }
                }
                Err(e) => {
                    if !buf.retry(&mut retries, NetError::Network(e.to_string())) {
                        return;
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range() {
        assert_eq!(
            parse_content_range("bytes 0-1023/146515"),
            Some((0, 1023, Some(146_515)))
        );
        assert_eq!(parse_content_range("bytes 10-20/*"), Some((10, 20, None)));
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    fn state(len: u64) -> State {
        let b = NetBuffer::new(len);
        b.state.into_inner().unwrap()
    }

    #[test]
    fn ranges_follow_the_reader_and_fill_holes() {
        let mut s = state(3 * BLOCK_SIZE + 10);
        assert_eq!(s.next_range(), Some((0, 3 * BLOCK_SIZE + 10)));
        s.store(0, &[1; 100]);
        assert_eq!(s.contiguous_from(0), 100);
        assert_eq!(s.next_range(), Some((100, 3 * BLOCK_SIZE + 10)));
        // Reader jumps to block 2: start there, then come back for the hole.
        s.read_pos = 2 * BLOCK_SIZE + 5;
        assert_eq!(s.next_range(), Some((2 * BLOCK_SIZE, 3 * BLOCK_SIZE + 10)));
        s.store(2 * BLOCK_SIZE, &vec![2; (BLOCK_SIZE + 10) as usize]);
        assert_eq!(s.next_range(), Some((100, 2 * BLOCK_SIZE)));
        assert_eq!(s.contiguous_from(2 * BLOCK_SIZE + 5), BLOCK_SIZE + 5);
    }

    #[test]
    fn requests_are_capped() {
        let s = state(10 * REQUEST_MAX);
        let (a, b) = s.next_range().unwrap();
        assert_eq!((a, b), (0, REQUEST_MAX));
    }
}
