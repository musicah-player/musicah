//! Putting local, YouTube and SoundCloud results in one order.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::Path;

use crate::logging;
use crate::source::identify::has_extension;
use crate::types::{TrackInfo, TrackRef};

use super::SOUNDCLOUD_PREVIEW_MAX_SECS;

/// Extensions of files that lose nothing of the original.
const LOSSLESS: &[&str] = &[
    "flac", "alac", "wav", "wave", "aiff", "aif", "aifc", "w64", "rf64", "au", "snd", "ape", "wv",
    "tta", "tak", "shn", "osq", "rka", "dsf", "dff", "thd", "mlp",
];

/// Returns `true` if a local file path has a lossless audio extension.
pub fn is_lossless_local(path: &Path) -> bool {
    has_extension(path, LOSSLESS)
}

/// Returns `true` if a track looks like a 30-second SoundCloud Go+ preview.
pub fn is_soundcloud_preview(track: &TrackInfo) -> bool {
    matches!(track.track_ref, TrackRef::SoundCloud(_))
        && track
            .duration
            .is_some_and(|d| d.as_secs() <= SOUNDCLOUD_PREVIEW_MAX_SECS)
}

/// Quality tier (lower is better):
/// 0 = Local lossless, 1 = Local lossy, 2 = YouTube Music Opus,
/// 3 = SoundCloud full stream, 4 = SoundCloud 30s Go+ preview.
pub fn quality_tier(track: &TrackInfo) -> u8 {
    match &track.track_ref {
        TrackRef::Local(path) => {
            if is_lossless_local(path) {
                0
            } else {
                1
            }
        }
        TrackRef::YouTube(_) | TrackRef::Http(_) => 2,
        TrackRef::SoundCloud(_) => {
            if is_soundcloud_preview(track) {
                4
            } else {
                3
            }
        }
    }
}

pub(super) fn filter_local_tracks(query: &str, local_tracks: &[TrackInfo]) -> Vec<TrackInfo> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return Vec::new();
    }
    local_tracks
        .iter()
        .filter(|t| relevance_score(&tokens, t) > 0)
        .cloned()
        .collect()
}

/// Merges what each source found. A source that fails is only an error when
/// there is nothing else to show.
pub(super) fn combine_sources(
    query: &str,
    local: Vec<TrackInfo>,
    ytm: crate::Result<Vec<TrackInfo>>,
    soundcloud: crate::Result<Vec<TrackInfo>>,
    limit: usize,
) -> crate::Result<Vec<TrackInfo>> {
    let mut failure = None;
    let mut found = |name: &str, result: crate::Result<Vec<TrackInfo>>| {
        result.unwrap_or_else(|err| {
            logging::warn("catalog", &format!("{name} search failed: {err}"));
            failure.get_or_insert(err);
            Vec::new()
        })
    };
    let ytm = found("YouTube Music", ytm);
    let soundcloud = found("SoundCloud", soundcloud);
    match failure {
        Some(err) if local.is_empty() && ytm.is_empty() && soundcloud.is_empty() => Err(err),
        _ => Ok(merge_and_rank_best(query, local, ytm, soundcloud, limit)),
    }
}

/// Merges results from Local, YouTube Music, and SoundCloud, deduplicating
/// identical `(title, artist)` pairs in favor of the higher audio quality
/// source, suppressing SoundCloud 30s Go+ previews when a full match exists,
/// and ordering by relevance + quality tier.
pub fn merge_and_rank_best(
    query: &str,
    local: Vec<TrackInfo>,
    ytm: Vec<TrackInfo>,
    sc: Vec<TrackInfo>,
    limit: usize,
) -> Vec<TrackInfo> {
    let tokens = tokenize(query);

    let mut combined: Vec<TrackInfo> = local.into_iter().chain(ytm).chain(sc).collect();

    // Track which normalized titles already have a non-preview full-length version.
    let full_titles: HashSet<String> = combined
        .iter()
        .filter(|t| !is_soundcloud_preview(t))
        .map(|t| normalize_key(&t.title))
        .collect();

    // The best ones first, so that the copies dropped below are the worse ones:
    // what matches more of the query, then the better audio quality.
    combined.sort_by_cached_key(|t| (Reverse(relevance_score(&tokens, t)), quality_tier(t)));

    let mut seen_refs: HashSet<TrackRef> = HashSet::new();
    let mut seen_keys: HashSet<(String, String)> = HashSet::new();
    let mut out = Vec::with_capacity(limit);

    for track in combined {
        if is_soundcloud_preview(&track) && full_titles.contains(&normalize_key(&track.title)) {
            continue;
        }
        if !seen_refs.insert(track.track_ref.clone()) {
            continue;
        }
        let dedup_key = (
            normalize_key(&track.title),
            normalize_key(track.artist.as_deref().unwrap_or_default()),
        );
        if !dedup_key.0.is_empty() && !dedup_key.1.is_empty() && !seen_keys.insert(dedup_key) {
            continue;
        }
        out.push(track);
        if out.len() >= limit {
            break;
        }
    }

    out
}

/// Orders songs by how well they match the query, then by plays.
pub(super) fn rank_by_plays(query: &str, mut songs: Vec<TrackInfo>) -> Vec<TrackInfo> {
    let tokens = tokenize(query);
    songs.sort_by_cached_key(|track| {
        let score = relevance_score(&tokens, track);
        Reverse((score, is_exact(&tokens, track), track.online_plays))
    });
    songs
}

/// Whether the title or the main artist is what the query asks for, rather than
/// something that mentions it: not a song that features the artist, for example.
fn is_exact(tokens: &[String], track: &TrackInfo) -> bool {
    let is_asked = |text: &str| {
        let words = tokenize(text);
        !words.is_empty() && words.iter().all(|word| tokens.contains(word))
    };
    // Without "(feat. …)", "[Live]" and the like.
    let title = track.title.split(['(', '[']).next().unwrap_or_default();
    let artists = track.artist.as_deref().unwrap_or_default();
    let main_artist = artists.split(',').next().unwrap_or_default();
    is_asked(title) || is_asked(main_artist)
}

/// The tracks of `more` that `found` lacks, the best ones first.
pub(super) fn new_tracks(query: &str, found: &[TrackInfo], more: Vec<TrackInfo>) -> Vec<TrackInfo> {
    let limit = found.len() + more.len();
    merge_and_rank_best(query, found.to_vec(), Vec::new(), more, limit)
        .into_iter()
        .filter(|track| found.iter().all(|known| known.track_ref != track.track_ref))
        .collect()
}

pub(super) fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn normalize_key(text: &str) -> String {
    tokenize(text).join(" ")
}

/// Returns how many query tokens match the track's title/artist/album, with a
/// bonus when ALL query tokens match.
fn relevance_score(tokens: &[String], track: &TrackInfo) -> usize {
    if tokens.is_empty() {
        return 1;
    }
    let hay = format!(
        "{} {} {}",
        track.title.to_lowercase(),
        track.artist.as_deref().unwrap_or_default().to_lowercase(),
        track.album.as_deref().unwrap_or_default().to_lowercase()
    );
    let matched = tokens
        .iter()
        .filter(|tok| hay.contains(tok.as_str()))
        .count();
    if matched == tokens.len() {
        // A track with every word comes before any other.
        tokens.len() + 10
    } else {
        matched
    }
}
