//! The queue and playback position saved across restarts (`queue.json`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::paths::default_state_dir;
use crate::queue::{Queue, QueueSnapshot};
use crate::types::{TrackInfo, TrackRef};

#[derive(Debug, Default, Deserialize, Serialize)]
struct SavedQueue {
    #[serde(default)]
    current: Option<usize>,
    #[serde(default)]
    position_secs: u64,
    #[serde(default)]
    original_order: Vec<usize>,
    /// The playlist being imported that it grows with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follows: Option<i64>,
    tracks: Vec<SavedTrack>,
}

#[derive(Debug, Deserialize, Serialize)]
struct SavedTrack {
    source: SavedSource,
    reference: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    track_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cover: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum SavedSource {
    Local,
    YouTube,
    SoundCloud,
    Http,
}

impl From<&TrackInfo> for SavedTrack {
    fn from(track: &TrackInfo) -> Self {
        let (source, reference) = match &track.track_ref {
            TrackRef::Local(path) => (SavedSource::Local, path.to_string_lossy().into_owned()),
            TrackRef::YouTube(id) => (SavedSource::YouTube, id.clone()),
            TrackRef::SoundCloud(url) => (SavedSource::SoundCloud, url.clone()),
            TrackRef::Http(url) => (SavedSource::Http, url.clone()),
        };
        Self {
            source,
            reference,
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            track_number: track.track_number,
            duration_ms: track.duration.map(|d| d.as_millis() as u64),
            cover: track.cover.clone(),
        }
    }
}

impl From<SavedTrack> for TrackInfo {
    fn from(saved: SavedTrack) -> Self {
        let track_ref = match saved.source {
            SavedSource::Local => TrackRef::Local(PathBuf::from(saved.reference)),
            SavedSource::YouTube => TrackRef::YouTube(saved.reference),
            SavedSource::SoundCloud => TrackRef::soundcloud(&saved.reference),
            SavedSource::Http => TrackRef::Http(saved.reference),
        };
        TrackInfo {
            artist: saved.artist,
            album: saved.album,
            track_number: saved.track_number,
            duration: saved.duration_ms.map(Duration::from_millis),
            cover: saved.cover,
            ..TrackInfo::new(track_ref, saved.title)
        }
    }
}

/// Writes the queue to disk, skipping the write when nothing changed.
pub(super) struct QueueSaver {
    path: PathBuf,
    last: String,
    /// The playlist being imported that the queue grows with.
    pub followed: Option<i64>,
}

impl QueueSaver {
    pub fn new() -> Self {
        Self::at(default_state_dir().join("queue.json"))
    }

    fn at(path: PathBuf) -> Self {
        Self {
            path,
            last: String::new(),
            followed: None,
        }
    }

    /// Restores the saved queue into `queue`; returns the saved position of
    /// its current track. Unreadable files are ignored.
    pub fn load(&mut self, queue: &mut Queue, shuffle: bool) -> Option<Duration> {
        let body = std::fs::read_to_string(&self.path).ok()?;
        let saved: SavedQueue = serde_json::from_str(&body).ok()?;
        let position = Duration::from_secs(saved.position_secs);
        self.followed = saved.follows;
        queue.restore(
            QueueSnapshot {
                items: saved.tracks.into_iter().map(TrackInfo::from).collect(),
                original_order: saved.original_order,
                current: saved.current,
            },
            shuffle,
        );
        self.last = body;
        queue.current().is_some().then_some(position)
    }

    pub fn save(&mut self, queue: &Queue, position: Duration) -> std::io::Result<()> {
        let snapshot = queue.snapshot();
        let saved = SavedQueue {
            current: snapshot.current,
            position_secs: position.as_secs(),
            original_order: snapshot.original_order,
            follows: self.followed,
            tracks: snapshot.items.iter().map(SavedTrack::from).collect(),
        };
        let body = serde_json::to_string(&saved)?;
        if body == self.last {
            return Ok(());
        }
        write_atomically(&self.path, &body)?;
        self.last = body;
        Ok(())
    }
}

fn write_atomically(path: &Path, body: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("json.part");
    std::fs::write(&partial, body)?;
    std::fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;

    #[test]
    fn queue_and_position_survive_a_restart() {
        let dir = TempDir::new();
        let path = dir.join("queue.json");
        let mut queue = Queue::new();
        let tracks = vec![
            TrackInfo {
                artist: Some("Artist".into()),
                duration: Some(Duration::from_millis(61_500)),
                ..TrackInfo::new(TrackRef::YouTube("abc".into()), "Online")
            },
            TrackInfo::new(TrackRef::Local("/music/a.flac".into()), "Local"),
        ];
        queue.set_tracks(tracks.clone(), 1);
        let mut saver = QueueSaver::at(path.clone());
        saver.followed = Some(7);
        saver.save(&queue, Duration::from_secs(42)).unwrap();

        let mut restored = Queue::new();
        let mut saver = QueueSaver::at(path.clone());
        let position = saver.load(&mut restored, false);
        assert_eq!(saver.followed, Some(7));
        assert_eq!(position, Some(Duration::from_secs(42)));
        assert_eq!(restored.items(), tracks);
        assert_eq!(restored.current_index(), Some(1));

        std::fs::write(&path, "not json").unwrap();
        let mut empty = Queue::new();
        assert_eq!(QueueSaver::at(path).load(&mut empty, false), None);
        assert!(empty.is_empty());
    }
}
