//! Reads a playlist of another service in the background: the first songs at
//! once, then the whole list if there may be more.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use crate::catalog::{self, SharedPlaylist};

pub enum Reading {
    First(crate::Result<SharedPlaylist>),
    /// How many songs are on the page, and how many there are.
    Progress(usize, usize),
    Whole(crate::Result<SharedPlaylist>),
}

/// Stops reading when dropped.
pub struct PlaylistReader {
    pub id: String,
    rx: Receiver<Reading>,
    cancelled: Arc<AtomicBool>,
}

impl PlaylistReader {
    pub fn spawn(id: String) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let reader = Self {
            id: id.clone(),
            rx,
            cancelled: cancelled.clone(),
        };
        let read = move || {
            let first = catalog::fetch_playlist(&id);
            let may_have_more = first.as_ref().is_ok_and(|list| list.total.is_none());
            if tx.send(Reading::First(first)).is_err() || !may_have_more {
                return;
            }
            let whole = catalog::read_playlist(&id, |here, total| {
                let listening = tx.send(Reading::Progress(here, total)).is_ok();
                listening && !cancelled.load(Ordering::Relaxed)
            });
            let _ = tx.send(Reading::Whole(whole));
        };
        let _ = thread::Builder::new()
            .name("musicah-playlist".into())
            .spawn(read);
        reader
    }

    pub fn try_recv(&self) -> Result<Reading, TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for PlaylistReader {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}
