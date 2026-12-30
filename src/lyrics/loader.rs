//! Finds lyrics in the background, and keeps them on disk.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use crate::disk_cache;
use crate::hash::fnv1a_64;
use crate::paths::default_cache_dir;
use crate::types::{TrackInfo, TrackRef};

use super::Lyrics;
use super::lrclib::{self, Song};

/// Size of the lyrics kept on disk, thousands of songs.
const DISK_CACHE_MAX: u64 = 20 * 1024 * 1024;

type Job = (TrackInfo, Option<Duration>);

pub struct LyricsLoaded {
    pub track_ref: TrackRef,
    /// `None` when nobody has written them.
    pub lyrics: crate::Result<Option<Arc<Lyrics>>>,
}

pub struct LyricsLoader {
    tx: Sender<Job>,
    rx: Receiver<LyricsLoaded>,
}

impl LyricsLoader {
    pub fn spawn() -> Self {
        let (tx, jobs) = mpsc::channel::<Job>();
        let (loaded, rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("musicah-lyrics".into())
            .spawn(move || {
                let mut shelf = Shelf::new(default_cache_dir().join("lyrics"));
                while let Ok(first) = jobs.recv() {
                    // Going through many tracks in a hurry, only the last counts.
                    let (track, duration) = jobs.try_iter().last().unwrap_or(first);
                    let _ = loaded.send(LyricsLoaded {
                        lyrics: shelf.lyrics(&track, duration, lrclib::find),
                        track_ref: track.track_ref,
                    });
                }
            });
        Self { tx, rx }
    }

    pub fn request(&self, track: TrackInfo, duration: Option<Duration>) {
        let _ = self.tx.send((track, duration));
    }

    pub fn try_recv(&self) -> Option<LyricsLoaded> {
        self.rx.try_recv().ok()
    }
}

/// The lyrics already found, on disk, and those that are not to be found.
struct Shelf {
    dir: PathBuf,
    missing: HashSet<String>,
}

impl Shelf {
    fn new(dir: PathBuf) -> Self {
        disk_cache::prune(&dir, DISK_CACHE_MAX);
        Self {
            dir,
            missing: HashSet::new(),
        }
    }

    fn lyrics(
        &mut self,
        track: &TrackInfo,
        duration: Option<Duration>,
        find: impl FnOnce(&Song) -> crate::Result<Option<String>>,
    ) -> crate::Result<Option<Arc<Lyrics>>> {
        let Some(song) = Song::new(track, duration) else {
            return Ok(None);
        };
        let key = song.key();
        if self.missing.contains(&key) {
            return Ok(None);
        }
        let path = self.path(&key);
        if let Some(lyrics) = read(&path, duration) {
            return Ok(Some(lyrics));
        }
        let text = find(&song)?;
        let lyrics = text
            .as_deref()
            .and_then(|text| Lyrics::parse(text, duration));
        match (&lyrics, text) {
            (Some(_), Some(text)) => disk_cache::store(&path, text.as_bytes()),
            // Somebody may add them: they are looked for again the next time.
            _ => _ = self.missing.insert(key),
        }
        Ok(lyrics.map(Arc::new))
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir
            .join(format!("{:016x}.lrc", fnv1a_64(key.as_bytes())))
    }
}

fn read(path: &Path, duration: Option<Duration>) -> Option<Arc<Lyrics>> {
    let text = fs::read_to_string(path).ok()?;
    Lyrics::parse(&text, duration).map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;

    #[test]
    fn each_song_is_asked_for_only_once() {
        let dir = TempDir::new();
        let mut shelf = Shelf::new(dir.join("lyrics"));
        let song = |id: &str, title: &str| {
            let mut track = TrackInfo::new(TrackRef::YouTube(id.into()), title);
            track.artist = Some("Vera Lune".into());
            track
        };
        let long = Some(Duration::from_secs(200));
        let found = |_: &Song| Ok(Some("[00:05.00] Last tram".to_owned()));
        let refused = |_: &Song| panic!("asked again");

        let first = shelf.lyrics(&song("lasttram001", "Last Tram"), long, found);
        let first = first.unwrap().expect("found");
        // The same song from another source, also after a restart.
        let mut shelf = Shelf::new(dir.join("lyrics"));
        let again = shelf.lyrics(&song("lasttram002", "LAST TRAM"), long, refused);
        assert_eq!(again.unwrap(), Some(first));

        let rare = song("rare0000001", "Rare");
        let offline = |_: &Song| Err(crate::Error::Offline("no network".into()));
        assert!(shelf.lyrics(&rare, long, offline).is_err());
        assert_eq!(shelf.lyrics(&rare, long, |_| Ok(None)).unwrap(), None);
        assert_eq!(shelf.lyrics(&rare, long, refused).unwrap(), None);
    }
}
