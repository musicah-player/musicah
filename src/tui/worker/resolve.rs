//! Turning a track into something the engine can play.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::source::ytdlp::{ResolvedTrack, YtDlp};
use crate::source::{Download, tags};
use crate::types::{HttpStream, MediaInput, MediaRequest, TrackInfo, TrackRef};

use super::Cache;

/// Safety margin before an online URL's `expire=` timestamp (seconds).
pub(super) const EXPIRY_MARGIN_SECS: u64 = 60;

/// Largest audio kept for the track played before.
pub(super) const MAX_PREVIOUS_SIZE: u64 = 32 * 1024 * 1024;

/// What is known about the streams of the online tracks.
#[derive(Default)]
pub(super) struct Streams {
    pub(super) resolved: HashMap<TrackRef, ResolvedTrack>,
    /// YouTube wants to know the age of who listens, or SoundCloud protects the
    /// track: they will not change their mind while the program runs.
    age_restricted: HashSet<TrackRef>,
    protected: HashSet<TrackRef>,
    /// The online track that plays, and the one before it.
    current: Option<Kept>,
    previous: Option<Kept>,
}

struct Kept {
    info: TrackInfo,
    audio: Download,
}

impl Streams {
    /// Another track plays: "repeat" and "previous" will not download it, or
    /// the one it replaces, again.
    pub(super) fn now_playing(&mut self, info: &TrackInfo, audio: Option<Download>) {
        let audio = audio.map(|audio| Kept {
            info: info.clone(),
            audio,
        });
        let last = std::mem::replace(&mut self.current, audio);
        if last.as_ref().map(|kept| &kept.info.track_ref) != Some(&info.track_ref) {
            self.previous =
                last.filter(|kept| kept.audio.complete() && kept.audio.size() <= MAX_PREVIOUS_SIZE);
        }
    }

    /// The whole audio of a track played a moment ago.
    fn downloaded(&self, track_ref: &TrackRef) -> Option<&Kept> {
        [&self.current, &self.previous]
            .into_iter()
            .flatten()
            .find(|kept| kept.info.track_ref == *track_ref && kept.audio.complete())
    }

    /// Why this track cannot be played, if it was already asked for.
    fn refusal(&self, track_ref: &TrackRef) -> Option<crate::Error> {
        if self.age_restricted.contains(track_ref) {
            Some(crate::Error::AgeRestricted)
        } else if self.protected.contains(track_ref) {
            Some(crate::Error::Protected)
        } else {
            None
        }
    }

    /// Asking for the stream again would tell nothing new.
    pub(super) fn is_known(&self, track_ref: &TrackRef) -> bool {
        is_cached_fresh(&self.resolved, track_ref)
            || self.downloaded(track_ref).is_some()
            || self.refusal(track_ref).is_some()
    }

    /// The track that plays is this one, and is not complete yet.
    pub(super) fn arriving(&self, track_ref: &TrackRef) -> bool {
        self.current
            .as_ref()
            .is_some_and(|kept| kept.info.track_ref == *track_ref && kept.audio.arriving())
    }

    /// Something did not work: the next time the track starts from nothing.
    pub(super) fn forget(&mut self, track_ref: &TrackRef) {
        self.resolved.remove(track_ref);
        for slot in [&mut self.current, &mut self.previous] {
            slot.take_if(|kept| kept.info.track_ref == *track_ref);
        }
    }

    /// Keeps the outcome of a request, if it is worth keeping.
    pub(super) fn keep(&mut self, track_ref: &TrackRef, outcome: &crate::Result<ResolvedTrack>) {
        match outcome {
            Ok(resolved) => {
                self.resolved.insert(track_ref.clone(), resolved.clone());
            }
            Err(crate::Error::AgeRestricted) => {
                self.age_restricted.insert(track_ref.clone());
            }
            Err(crate::Error::Protected) => {
                self.protected.insert(track_ref.clone());
            }
            Err(_) => {}
        }
    }
}

pub(super) fn lock(cache: &Cache) -> std::sync::MutexGuard<'_, Streams> {
    cache.lock().unwrap_or_else(|e| e.into_inner())
}

/// How to get the stream of an online track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    /// The quick way, unless a URL is at hand already.
    Quick,
    /// The last URL did not work: ignore the cache.
    Again { fallback_format: bool },
}

pub(super) fn resolve_for_play(
    track: &TrackInfo,
    local_override: Option<&std::path::Path>,
    way: Way,
    ytdlp: &YtDlp,
    cache: &Cache,
) -> crate::Result<MediaRequest> {
    if let Some(local_path) = local_override
        && local_path.is_file()
    {
        let mut info = track.clone();
        if let Ok(local_tags) = tags::read_local_detailed(local_path) {
            if info.duration.is_none() {
                info.duration = local_tags.info.duration;
            }
            if info.gain.track_lufs.is_none() && local_tags.info.gain.track_lufs.is_some() {
                info.gain = local_tags.info.gain;
            }
        }
        return Ok(MediaRequest {
            info,
            input: MediaInput::File(local_path.to_path_buf()),
        });
    }

    match &track.track_ref {
        TrackRef::Local(path) => {
            let info = match tags::read_local_detailed(path) {
                Ok(local_tags) => {
                    merge_local_track_info(track, &local_tags.info, local_tags.has_title_tag)
                }
                Err(_) => track.clone(),
            };
            Ok(MediaRequest {
                info,
                input: MediaInput::File(path.clone()),
            })
        }
        TrackRef::Http(url) => Ok(MediaRequest {
            info: track.clone(),
            input: MediaInput::Http(HttpStream::new(url.clone())),
        }),
        TrackRef::YouTube(_) | TrackRef::SoundCloud(_) => {
            let mut streams = lock(cache);
            if let Some(refusal) = streams.refusal(&track.track_ref) {
                return Err(refusal);
            }
            if let Way::Again { .. } = way {
                streams.forget(&track.track_ref);
            }
            if let Some(kept) = streams.downloaded(&track.track_ref) {
                return Ok(MediaRequest {
                    info: merge_track_info(track, &kept.info),
                    input: MediaInput::Downloaded(kept.audio.clone()),
                });
            }
            let cached = is_cached_fresh(&streams.resolved, &track.track_ref)
                .then(|| streams.resolved.get(&track.track_ref).cloned())
                .flatten();
            drop(streams);
            let resolved = match cached {
                Some(resolved) => resolved,
                None => {
                    // The lock is not held while yt-dlp runs.
                    let fresh = match way {
                        Way::Quick => ytdlp.resolve_quickly(&track.track_ref),
                        Way::Again { fallback_format } => {
                            ytdlp.resolve_with_fallback(&track.track_ref, fallback_format)
                        }
                    };
                    lock(cache).keep(&track.track_ref, &fresh);
                    fresh?
                }
            };
            Ok(MediaRequest {
                info: merge_track_info(track, &resolved.info),
                input: resolved.input,
            })
        }
    }
}

/// Merges freshly read local file tags with the DB row so downloaded files
/// without embedded container tags (e.g. `.webm`) keep their clean title,
/// artist, album, duration, cover and loudness.
fn merge_local_track_info(
    stored: &TrackInfo,
    scanned: &TrackInfo,
    has_title_tag: bool,
) -> TrackInfo {
    let title = if has_title_tag && !scanned.title.is_empty() {
        scanned.title.clone()
    } else if !stored.title.is_empty() {
        stored.title.clone()
    } else {
        scanned.title.clone()
    };
    let gain = if scanned.gain.track_lufs.is_some() {
        scanned.gain
    } else {
        stored.gain
    };
    TrackInfo {
        track_ref: stored.track_ref.clone(),
        title,
        artist: scanned.artist.clone().or_else(|| stored.artist.clone()),
        album: scanned.album.clone().or_else(|| stored.album.clone()),
        track_number: scanned.track_number.or(stored.track_number),
        duration: scanned.duration.or(stored.duration),
        cover: scanned.cover.clone().or_else(|| stored.cover.clone()),
        online_plays: stored.online_plays,
        gain,
    }
}

fn merge_track_info(existing: &TrackInfo, resolved: &TrackInfo) -> TrackInfo {
    TrackInfo {
        track_ref: existing.track_ref.clone(),
        title: if existing.has_placeholder_title() {
            resolved.title.clone()
        } else {
            existing.title.clone()
        },
        artist: existing.artist.clone().or_else(|| resolved.artist.clone()),
        album: existing.album.clone().or_else(|| resolved.album.clone()),
        track_number: existing.track_number.or(resolved.track_number),
        duration: existing.duration.or(resolved.duration),
        cover: existing.cover.clone().or_else(|| resolved.cover.clone()),
        online_plays: existing.online_plays,
        gain: existing.gain,
    }
}

pub(super) fn is_cached_fresh(
    cache: &HashMap<TrackRef, ResolvedTrack>,
    track_ref: &TrackRef,
) -> bool {
    let Some(resolved) = cache.get(track_ref) else {
        return false;
    };
    let expires_at = match &resolved.input {
        MediaInput::Http(s) | MediaInput::Hls(s) => s.expires_at,
        MediaInput::File(_) | MediaInput::Downloaded(_) => None,
    };
    let Some(exp) = expires_at else {
        // Without an explicit `expire=` timestamp, do not assume the URL stays
        // valid across plays (both SoundCloud HLS and un-timestamped URLs can
        // expire quickly).
        return false;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    now.saturating_add(EXPIRY_MARGIN_SECS) < exp
}
