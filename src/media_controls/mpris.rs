//! MPRIS (`org.mpris.MediaPlayer2`): media keys and desktop panels on Linux.
//!
//! D-Bus has its own thread. Without a session bus, playback goes on without it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use zbus::object_server::SignalEmitter;
use zbus::{OwnedObjectPath, OwnedVariant, Variant, conn, interface};
use zruntime::Event;

use crate::engine::PlaybackState;
use crate::hash::fnv1a_64;
use crate::logging;
use crate::types::{TrackInfo, TrackRef};

use super::{MediaAction, MediaSnapshot};

const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
const BASE_BUS_NAME: &str = "org.mpris.MediaPlayer2.musicah";
/// Position difference that counts as a seek rather than normal playback.
const SEEK_THRESHOLD: Duration = Duration::from_millis(1500);

/// What the player thread and the D-Bus thread have in common.
#[derive(Default)]
struct Shared {
    published: Mutex<Published>,
    shutdown: AtomicBool,
    /// Notified when clients need to hear about something, so that the D-Bus
    /// thread sleeps the rest of the time.
    changed: Event,
}

struct Published {
    snapshot: MediaSnapshot,
    updated: Instant,
    /// Seeks so far; clients track the position by themselves in between.
    seeks: u64,
}

impl Default for Published {
    fn default() -> Self {
        Self {
            snapshot: MediaSnapshot::default(),
            updated: Instant::now(),
            seeks: 0,
        }
    }
}

impl Published {
    /// Stores the new state. True when clients have to be told.
    fn replace(&mut self, new: MediaSnapshot, now: Instant) -> bool {
        let old = &self.snapshot;
        let expected = if old.state == PlaybackState::Playing {
            old.position + now.saturating_duration_since(self.updated)
        } else {
            old.position
        };
        let seeked = new.track == old.track && new.position.abs_diff(expected) > SEEK_THRESHOLD;
        let notify = seeked
            || new.state != old.state
            || new.track != old.track
            || new.duration != old.duration
            || (new.volume - old.volume).abs() > 1e-4
            || new.can_go_next != old.can_go_next
            || new.can_go_previous != old.can_go_previous;
        self.seeks += u64::from(seeked);
        self.snapshot = new;
        self.updated = now;
        notify
    }
}

/// Handle to the background MPRIS D-Bus service. Dropping it stops the service.
pub struct MediaControls {
    shared: Arc<Shared>,
    rx: Receiver<MediaAction>,
    thread: Option<JoinHandle<()>>,
}

impl MediaControls {
    /// Spawns the MPRIS service thread. Always returns a usable handle; if the
    /// D-Bus session bus is unavailable, the background thread logs a warning
    /// and exits cleanly while `try_recv()` simply returns `None`.
    pub fn spawn() -> Self {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();

        let shared_bg = shared.clone();
        let thread = thread::Builder::new()
            .name("musicah-mpris".into())
            .spawn(move || {
                if let Err(err) = zbus::block_on(run_mpris(shared_bg, tx)) {
                    logging::warn("mpris", &format!("MPRIS disabled: {err}"));
                }
            })
            .ok();

        Self { shared, rx, thread }
    }

    /// Updates the snapshot visible to D-Bus clients.
    pub fn update(&self, snapshot: MediaSnapshot) {
        let notify = self
            .shared
            .published
            .lock()
            .is_ok_and(|mut published| published.replace(snapshot, Instant::now()));
        if notify {
            self.shared.changed.notify(usize::MAX);
        }
    }

    /// Non-blocking receive of the next incoming MPRIS action.
    pub fn try_recv(&self) -> Option<MediaAction> {
        self.rx.try_recv().ok()
    }
}

impl Drop for MediaControls {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.shared.changed.notify(usize::MAX);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

async fn run_mpris(shared: Arc<Shared>, tx: Sender<MediaAction>) -> zbus::Result<()> {
    let root = RootInterface { tx: tx.clone() };
    let player = PlayerInterface {
        shared: shared.clone(),
        tx,
    };

    let connect = |name: String| {
        conn::Builder::session()
            .name(name)
            .serve_at(OBJECT_PATH, root.clone())
            .serve_at(OBJECT_PATH, player.clone())
            .build()
    };
    let mut name = BASE_BUS_NAME.to_string();
    let conn = match connect(name.clone()).await {
        Ok(conn) => conn,
        // Another musicah has it.
        Err(_) => {
            name = format!("{BASE_BUS_NAME}.instance{}", std::process::id());
            connect(name.clone()).await?
        }
    };
    logging::info("mpris", &format!("registered {name}"));

    let mut last = MediaSnapshot::default();
    let mut last_seeks = 0;
    loop {
        // Listening before looking: no change can slip in between. Waiting here
        // must stay async, because incoming calls are served meanwhile.
        let changed = shared.changed.listen();
        if shared.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let (current, seeks) = match shared.published.lock() {
            Ok(published) => (published.snapshot.clone(), published.seeks),
            Err(_) => break,
        };
        let seeked = seeks != last_seeks;

        let status_changed = current.state != last.state;
        let track_changed = current.track != last.track || current.duration != last.duration;
        let volume_changed = (current.volume - last.volume).abs() > 1e-4;
        let nav_changed = current.can_go_next != last.can_go_next
            || current.can_go_previous != last.can_go_previous;

        if (status_changed || track_changed || volume_changed || nav_changed || seeked)
            && let Ok(iface_ref) = conn
                .object_server()
                .interface::<_, PlayerInterface>(OBJECT_PATH)
                .await
        {
            let emitter = iface_ref.signal_emitter();
            let iface = iface_ref.get().await;
            if status_changed {
                let _ = iface.playback_status_changed(emitter).await;
            }
            if track_changed {
                let _ = iface.metadata_changed(emitter).await;
            }
            if volume_changed {
                let _ = iface.volume_changed(emitter).await;
            }
            if nav_changed {
                let _ = iface.can_go_next_changed(emitter).await;
                let _ = iface.can_go_previous_changed(emitter).await;
            }
            if seeked {
                let position = i64::try_from(current.position.as_micros()).unwrap_or(i64::MAX);
                let _ = PlayerInterface::seeked(emitter, position).await;
            }
        }
        last = current;
        last_seeks = seeks;
        changed.await;
    }
    Ok(())
}

#[derive(Clone)]
struct RootInterface {
    tx: Sender<MediaAction>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl RootInterface {
    fn raise(&self) {}

    fn quit(&self) {
        let _ = self.tx.send(MediaAction::Quit);
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &str {
        "musicah"
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "musicah"
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec!["file".into(), "http".into(), "https".into()]
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![
            "audio/flac".into(),
            "audio/mpeg".into(),
            "audio/mp4".into(),
            "audio/ogg".into(),
            "audio/opus".into(),
            "audio/wav".into(),
            "audio/webm".into(),
        ]
    }
}

#[derive(Clone)]
struct PlayerInterface {
    shared: Arc<Shared>,
    tx: Sender<MediaAction>,
}

impl PlayerInterface {
    fn snapshot(&self) -> MediaSnapshot {
        self.shared
            .published
            .lock()
            .map(|published| published.snapshot.clone())
            .unwrap_or_default()
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerInterface {
    fn next(&self) {
        let _ = self.tx.send(MediaAction::Next);
    }

    fn previous(&self) {
        let _ = self.tx.send(MediaAction::Previous);
    }

    fn pause(&self) {
        let _ = self.tx.send(MediaAction::Pause);
    }

    fn play_pause(&self) {
        let _ = self.tx.send(MediaAction::PlayPause);
    }

    fn stop(&self) {
        let _ = self.tx.send(MediaAction::Stop);
    }

    fn play(&self) {
        let _ = self.tx.send(MediaAction::Play);
    }

    fn seek(&self, offset: i64) {
        let _ = self.tx.send(MediaAction::Seek(offset));
    }

    fn set_position(&self, track_id: OwnedObjectPath, position: i64) {
        // A request about a track that is already over says nothing about this one.
        let is_current = self
            .snapshot()
            .track
            .is_some_and(|track| track_object_path(&track.track_ref) == track_id.as_str());
        if is_current && position >= 0 {
            let _ = self.tx.send(MediaAction::SetPosition(Duration::from_micros(
                position as u64,
            )));
        }
    }

    fn open_uri(&self, _uri: &str) {}

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> &'static str {
        playback_status_str(self.snapshot().state)
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedVariant> {
        let snap = self.snapshot();
        build_metadata(snap.track.as_ref(), snap.duration)
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        f64::from(self.snapshot().volume)
    }

    #[zbus(property)]
    fn set_volume(&self, value: f64) {
        if value.is_finite() {
            let clamped = (value.clamp(0.0, 1.0) * 100.0).round() as f32 / 100.0;
            let _ = self.tx.send(MediaAction::SetVolume(clamped));
        }
    }

    #[zbus(property)]
    fn position(&self) -> i64 {
        i64::try_from(self.snapshot().position.as_micros()).unwrap_or(i64::MAX)
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.snapshot().can_go_next
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.snapshot().can_go_previous
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

/// Maps engine playback state to the MPRIS2 `PlaybackStatus` string.
pub fn playback_status_str(state: PlaybackState) -> &'static str {
    match state {
        // A track being fetched is about to play.
        PlaybackState::Playing | PlaybackState::Loading => "Playing",
        PlaybackState::Paused => "Paused",
        PlaybackState::Stopped => "Stopped",
    }
}

/// Builds a valid MPRIS2 `Metadata` dictionary from the current track.
pub fn build_metadata(
    track: Option<&TrackInfo>,
    duration: Option<Duration>,
) -> HashMap<String, OwnedVariant> {
    let mut map = HashMap::new();
    let Some(track) = track else {
        return map;
    };

    let mut insert = |key: &str, value: Variant<'_>| {
        if let Ok(value) = OwnedVariant::try_from(value) {
            map.insert(key.to_string(), value);
        }
    };
    if let Ok(path) = OwnedObjectPath::try_from(track_object_path(&track.track_ref)) {
        insert("mpris:trackid", path.into());
    }
    let duration = duration.or(track.duration);
    if let Some(micros) = duration.and_then(|d| i64::try_from(d.as_micros()).ok()) {
        insert("mpris:length", micros.into());
    }
    insert("xesam:title", track.title.as_str().into());
    if let Some(artist) = &track.artist {
        insert("xesam:artist", vec![artist.as_str()].into());
    }
    if let Some(album) = &track.album {
        insert("xesam:album", album.as_str().into());
    }
    if let Some(number) = track.track_number.and_then(|n| i32::try_from(n).ok()) {
        insert("xesam:trackNumber", number.into());
    }
    if let Some(cover) = &track.cover {
        insert("mpris:artUrl", cover.as_str().into());
    }
    map
}

/// Builds a valid D-Bus object path for `mpris:trackid` from any [`TrackRef`].
pub fn track_object_path(track_ref: &TrackRef) -> String {
    let (prefix, raw) = match track_ref {
        TrackRef::YouTube(id) => ("yt", id.as_str()),
        TrackRef::SoundCloud(url) => ("sc", url.as_str()),
        TrackRef::Http(url) => ("http", url.as_str()),
        TrackRef::Local(p) => ("local", p.to_str().unwrap_or("file")),
    };
    let hash = fnv1a_64(raw.as_bytes());
    format!("/org/musicah/track/{prefix}_{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_playback_status_strings() {
        assert_eq!(playback_status_str(PlaybackState::Playing), "Playing");
        assert_eq!(playback_status_str(PlaybackState::Paused), "Paused");
        assert_eq!(playback_status_str(PlaybackState::Stopped), "Stopped");
        assert_eq!(playback_status_str(PlaybackState::Loading), "Playing");
    }

    #[test]
    fn builds_valid_mpris_metadata_and_object_path() {
        let track = TrackInfo {
            track_ref: TrackRef::YouTube("lantern0001".into()),
            title: "Lantern (At the End of a Pier)".into(),
            artist: Some("Nightbus".into()),
            album: Some("Slow Ferry".into()),
            track_number: Some(11),
            duration: Some(Duration::from_secs(300)),
            cover: Some("https://lh3.googleusercontent.com/art".into()),
            online_plays: None,
            gain: Default::default(),
        };

        let path = track_object_path(&track.track_ref);
        assert!(OwnedObjectPath::try_from(path.clone()).is_ok());
        assert!(path.starts_with("/org/musicah/track/yt_"));

        let meta = build_metadata(Some(&track), Some(Duration::from_secs(300)));
        assert!(meta.contains_key("mpris:trackid"));
        assert!(meta.contains_key("mpris:length"));
        assert!(meta.contains_key("xesam:title"));
        assert!(meta.contains_key("xesam:artist"));
        assert!(meta.contains_key("xesam:album"));
        assert!(meta.contains_key("xesam:trackNumber"));
        assert!(meta.contains_key("mpris:artUrl"));
    }

    #[test]
    fn empty_metadata_when_no_track() {
        assert!(build_metadata(None, None).is_empty());
    }

    #[test]
    fn clients_hear_about_changes_and_seeks_but_not_plain_playback() {
        let start = Instant::now();
        let secs = Duration::from_secs;
        let at = |position| MediaSnapshot {
            state: PlaybackState::Playing,
            position,
            ..MediaSnapshot::default()
        };
        let mut published = Published::default();
        assert!(published.replace(at(secs(0)), start), "started playing");
        assert!(!published.replace(at(secs(5)), start + secs(5)));
        assert_eq!(published.seeks, 0);
        assert!(
            published.replace(at(secs(60)), start + secs(6)),
            "jumped ahead"
        );
        assert!(
            published.replace(at(secs(1)), start + secs(7)),
            "jumped back"
        );
        assert_eq!(published.seeks, 2);
    }
}
