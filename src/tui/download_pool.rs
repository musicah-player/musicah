//! Offline downloads started from the interface.
//!
//! They have their own threads, so that they never delay playback or searches.
//! Quitting stops the running `yt-dlp` processes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::download::{self, DownloadOutcome};
use crate::logging;
use crate::source::ytdlp::YtDlp;
use crate::types::{TrackInfo, TrackRef};

/// How the download of a track went.
pub struct DownloadEvent {
    pub origin: TrackRef,
    pub title: String,
    pub outcome: Result<DownloadOutcome, String>,
}

/// Handle to the background download thread pool.
pub struct Downloader {
    /// `None` once the pool is closing.
    queue: Option<Sender<TrackInfo>>,
    shutdown: Arc<AtomicBool>,
    rx: Receiver<DownloadEvent>,
    threads: Vec<JoinHandle<()>>,
}

impl Downloader {
    /// Spawns `parallel` download threads writing to `dest_dir`.
    pub fn spawn(dest_dir: PathBuf, parallel: usize) -> Self {
        let (queue, waiting) = mpsc::channel();
        let waiting = Arc::new(Mutex::new(waiting));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let threads = (1..=parallel)
            .map(|number| {
                let waiting = waiting.clone();
                let shutdown = shutdown.clone();
                let tx = tx.clone();
                let dest_dir = dest_dir.clone();
                thread::Builder::new()
                    .name(format!("musicah-dl-{number}"))
                    .spawn(move || worker_loop(&waiting, &shutdown, &tx, &dest_dir))
                    .expect("spawn download worker")
            })
            .collect();
        Self {
            queue: Some(queue),
            shutdown,
            rx,
            threads,
        }
    }

    /// Queues a track, however many are waiting already.
    pub fn enqueue(&self, track: TrackInfo) {
        if let Some(queue) = &self.queue {
            let _ = queue.send(track);
        }
    }

    /// Polls for the next completed download event without blocking.
    pub fn try_recv(&self) -> Option<DownloadEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Downloader {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.queue = None;
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(
    waiting: &Mutex<Receiver<TrackInfo>>,
    shutdown: &AtomicBool,
    tx: &Sender<DownloadEvent>,
    dest_dir: &Path,
) {
    let ytdlp = YtDlp::for_download();
    loop {
        // Only one thread at a time waits for the next track.
        let next = waiting.lock().unwrap_or_else(|e| e.into_inner()).recv();
        let Ok(track) = next else {
            break;
        };
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let outcome = download::download_track(
            &ytdlp,
            &track.track_ref,
            Some(&track),
            dest_dir,
            Some(shutdown),
            false,
        )
        .map_err(|err| err.to_string());
        if shutdown.load(Ordering::Relaxed) {
            break;
        }

        let TrackInfo {
            track_ref: origin,
            title,
            ..
        } = track;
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
}
