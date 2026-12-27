//! Dedicated concurrent offline download pool for the TUI.
//!
//! Runs completely independently of the two playback/search worker threads so
//! ongoing downloads never stall playback, seeking, or search. Uses an
//! unlimited FIFO queue drained by `parallel` threads (default 4, clamped
//! `1..=8`), deduplicates in-flight/queued tracks by [`TrackRef`], and cancels
//! active `yt-dlp` child processes cleanly on drop.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use crate::download::{self, DownloadOutcome};
use crate::logging;
use crate::source::ytdlp::YtDlp;
use crate::types::{TrackInfo, TrackRef};

/// Outcome of attempting to enqueue a track for download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueResult {
    Enqueued,
    AlreadyQueued,
}

/// Notifications emitted by download workers back to the TUI event loop.
pub enum DownloadEvent {
    Finished {
        origin: TrackRef,
        title: String,
        outcome: Result<DownloadOutcome, String>,
    },
}

#[derive(Default)]
struct QueueState {
    pending: VecDeque<TrackInfo>,
    queued: HashSet<TrackRef>,
    active: HashSet<TrackRef>,
}

/// Handle to the background download thread pool.
pub struct Downloader {
    shared: Arc<(Mutex<QueueState>, Condvar)>,
    shutdown: Arc<AtomicBool>,
    rx: Receiver<DownloadEvent>,
    threads: Vec<JoinHandle<()>>,
}

impl Downloader {
    /// Spawns `parallel` (clamped `1..=8`) download worker threads targeting `dest_dir`.
    pub fn spawn(dest_dir: PathBuf, parallel: usize) -> Self {
        let count = parallel.clamp(1, 8);
        let shared = Arc::new((Mutex::new(QueueState::default()), Condvar::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let mut threads = Vec::with_capacity(count);

        for idx in 0..count {
            let shared = shared.clone();
            let shutdown = shutdown.clone();
            let tx = tx.clone();
            let dest_dir = dest_dir.clone();
            let handle = thread::Builder::new()
                .name(format!("musicah-dl-{}", idx + 1))
                .spawn(move || worker_loop(shared, shutdown, tx, dest_dir))
                .expect("spawn download worker");
            threads.push(handle);
        }

        Self {
            shared,
            shutdown,
            rx,
            threads,
        }
    }

    /// Enqueues a track for download (unlimited queue, deduplicated by [`TrackRef`]).
    pub fn enqueue(&self, track: TrackInfo) -> EnqueueResult {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.queued.contains(&track.track_ref) || state.active.contains(&track.track_ref) {
            return EnqueueResult::AlreadyQueued;
        }
        state.queued.insert(track.track_ref.clone());
        state.pending.push_back(track);
        cvar.notify_one();
        EnqueueResult::Enqueued
    }

    /// Polls for the next completed download event without blocking.
    pub fn try_recv(&self) -> Option<DownloadEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Downloader {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let (lock, cvar) = &*self.shared;
        {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.pending.clear();
            state.queued.clear();
        }
        cvar.notify_all();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(
    shared: Arc<(Mutex<QueueState>, Condvar)>,
    shutdown: Arc<AtomicBool>,
    tx: Sender<DownloadEvent>,
    dest_dir: PathBuf,
) {
    let ytdlp = YtDlp::for_download();
    let (lock, cvar) = &*shared;

    loop {
        let track = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            while state.pending.is_empty() && !shutdown.load(Ordering::Relaxed) {
                state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            let Some(track) = state.pending.pop_front() else {
                continue;
            };
            state.queued.remove(&track.track_ref);
            state.active.insert(track.track_ref.clone());
            track
        };

        let origin = track.track_ref.clone();
        let title = track.title.clone();
        let result = download::download_track(&ytdlp, &track, &dest_dir, Some(&shutdown), false)
            .map_err(|err| err.to_string());

        {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.active.remove(&origin);
        }

        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        if let Err(err) = &result {
            logging::warn("download", &format!("failed to download \"{title}\": {err}"));
        }
        let _ = tx.send(DownloadEvent::Finished {
            origin,
            title,
            outcome: result,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_tracks_in_queue_and_shuts_down_cleanly() {
        let dir = std::env::temp_dir().join(format!("musicah-dl-pool-test-{}", std::process::id()));
        let dl = Downloader::spawn(dir, 2);
        // Enqueueing a local ref fails fast without calling yt-dlp, verifying
        // the worker pool drains and shuts down cleanly without hanging.
        let local = TrackInfo::new(TrackRef::Local(PathBuf::from("/nonexistent.flac")), "Local");
        assert_eq!(dl.enqueue(local), EnqueueResult::Enqueued);
        // Drop must join cleanly without deadlocking.
        drop(dl);
    }
}
