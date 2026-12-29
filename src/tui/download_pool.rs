//! Offline downloads started from the interface.
//!
//! They have their own threads, so that they never delay playback or searches.
//! Quitting stops the running `yt-dlp` processes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::Error;
use crate::download::{self, DownloadOutcome};
use crate::logging;
use crate::source::ytdlp::YtDlp;
use crate::types::{SourceKind, TrackInfo, TrackRef};

/// How the download of a track went.
pub struct DownloadEvent {
    pub origin: TrackRef,
    pub title: String,
    pub outcome: crate::Result<DownloadOutcome>,
}

/// A track waiting for its turn. The numbers grow with every request.
struct Waiting {
    number: u64,
    track: TrackInfo,
}

/// What the threads share.
struct Shared {
    waiting: Mutex<Receiver<Waiting>>,
    /// Number of the last request.
    asked: AtomicU64,
    /// The sources that limit the requests, and the last request it is not worth
    /// sending to each: those made later are a new attempt of the user.
    limited: Mutex<HashMap<SourceKind, u64>>,
    shutdown: AtomicBool,
}

impl Shared {
    fn limit(&self, source: SourceKind) {
        let last = self.asked.load(Ordering::Relaxed);
        let mut limited = self.limited.lock().unwrap_or_else(|e| e.into_inner());
        limited.insert(source, last);
    }

    fn is_limited(&self, request: &Waiting) -> bool {
        let limited = self.limited.lock().unwrap_or_else(|e| e.into_inner());
        let last = limited.get(&request.track.track_ref.kind());
        last.is_some_and(|last| request.number <= *last)
    }
}

/// Handle to the background download thread pool.
pub struct Downloader {
    /// `None` once the pool is closing.
    queue: Option<Sender<Waiting>>,
    shared: Arc<Shared>,
    rx: Receiver<DownloadEvent>,
    threads: Vec<JoinHandle<()>>,
}

impl Downloader {
    /// Spawns `parallel` download threads writing to `dest_dir`.
    pub fn spawn(dest_dir: PathBuf, parallel: usize) -> Self {
        let (queue, waiting) = mpsc::channel();
        let shared = Arc::new(Shared {
            waiting: Mutex::new(waiting),
            asked: AtomicU64::new(0),
            limited: Mutex::default(),
            shutdown: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::channel();
        let threads = (1..=parallel)
            .map(|number| {
                let shared = shared.clone();
                let tx = tx.clone();
                let dest_dir = dest_dir.clone();
                thread::Builder::new()
                    .name(format!("musicah-dl-{number}"))
                    .spawn(move || worker_loop(&shared, &tx, &dest_dir))
                    .expect("spawn download worker")
            })
            .collect();
        Self {
            queue: Some(queue),
            shared,
            rx,
            threads,
        }
    }

    /// Queues a track, however many are waiting already.
    pub fn enqueue(&self, track: TrackInfo) {
        if let Some(queue) = &self.queue {
            let number = self.shared.asked.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = queue.send(Waiting { number, track });
        }
    }

    /// Polls for the next completed download event without blocking.
    pub fn try_recv(&self) -> Option<DownloadEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Downloader {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Relaxed);
        self.queue = None;
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(shared: &Shared, tx: &Sender<DownloadEvent>, dest_dir: &Path) {
    let ytdlp = YtDlp::for_download();
    let shutdown = &shared.shutdown;
    loop {
        // Only one thread at a time waits for the next track.
        let waiting = shared.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let next = waiting.recv();
        drop(waiting);
        let Ok(request) = next else {
            break;
        };
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let outcome = if shared.is_limited(&request) {
            Err(Error::Limited("not asked, after another refusal".into()))
        } else {
            let track = &request.track;
            let outcome = download::download_track(
                &ytdlp,
                &track.track_ref,
                Some(track),
                dest_dir,
                Some(shutdown),
                false,
            );
            if let Err(Error::Limited(_)) = &outcome {
                shared.limit(track.track_ref.kind());
            }
            outcome
        };
        if shutdown.load(Ordering::Relaxed) {
            break;
        }

        let TrackInfo {
            track_ref: origin,
            title,
            ..
        } = request.track;
        if let Err(err) = &outcome {
            logging::warn(
                "download",
                &format!("failed to download \"{title}\": {err}"),
            );
        }
        let _ = tx.send(DownloadEvent {
            origin,
            title,
            outcome,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;

    #[test]
    fn closing_does_not_wait_for_queued_tracks() {
        let dir = TempDir::new();
        let pool = Downloader::spawn(dir.to_path_buf(), 2);
        // A local track fails at once, without calling yt-dlp.
        let local = TrackInfo::new(TrackRef::Local(PathBuf::from("/nonexistent.flac")), "Local");
        pool.enqueue(local.clone());
        let event = pool
            .rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(event.origin, local.track_ref);
        assert!(event.outcome.is_err());
        for _ in 0..100 {
            pool.enqueue(local.clone());
        }
        drop(pool);
    }

    #[test]
    fn a_refusal_stops_only_what_was_already_waiting() {
        let (_queue, waiting) = mpsc::channel();
        let shared = Shared {
            waiting: Mutex::new(waiting),
            asked: AtomicU64::new(3),
            limited: Mutex::default(),
            shutdown: AtomicBool::new(false),
        };
        let request = |number, track_ref| Waiting {
            number,
            track: TrackInfo::new(track_ref, "Song"),
        };
        let youtube = || TrackRef::YouTube("aB3-xY_7zQ9".into());
        let soundcloud = TrackRef::soundcloud("https://soundcloud.com/nightbus/lantern");

        assert!(!shared.is_limited(&request(3, youtube())));
        shared.limit(SourceKind::YouTube);
        assert!(shared.is_limited(&request(3, youtube())));
        assert!(!shared.is_limited(&request(3, soundcloud.clone())));
        assert!(!shared.is_limited(&request(4, youtube())));
        shared.limit(SourceKind::SoundCloud);
        assert!(shared.is_limited(&request(3, soundcloud)));
        assert!(shared.is_limited(&request(3, youtube())));
    }
}
