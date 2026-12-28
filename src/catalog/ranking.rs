//! Putting local, YouTube and SoundCloud results in one order.

use std::collections::HashSet;
use std::path::Path;

use crate::logging;
use crate::types::{TrackInfo, TrackRef};

use super::SOUNDCLOUD_PREVIEW_MAX_SECS;

/// Returns `true` if a local file path has a lossless audio extension.
pub fn is_lossless_local(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "flac" | "alac" | "wav" | "aiff" | "aif"
            )
        })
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

    let mut combined: Vec<(TrackInfo, usize)> = Vec::new();
    let mut seq = 0usize;
    for list in [local, ytm, sc] {
        for track in list {
            combined.push((track, seq));
            seq += 1;
        }
    }

    // Track which normalized titles already have a non-preview full-length version.
    let full_titles: HashSet<String> = combined
        .iter()
        .filter(|(t, _)| !is_soundcloud_preview(t))
        .map(|(t, _)| normalize_key(&t.title))
        .collect();

    // Sort best candidates first so deduplication always keeps the winner.
    combined.sort_by(|(a, seq_a), (b, seq_b)| {
        let rel_a = relevance_score(&tokens, a);
        let rel_b = relevance_score(&tokens, b);
        let tier_a = quality_tier(a);
        let tier_b = quality_tier(b);

        // Strong relevance matches (all query tokens matched) beat partial ones;
        // among equally relevant tracks, the best audio quality comes first
        rel_b
            .cmp(&rel_a)
            .then_with(|| tier_a.cmp(&tier_b))
            .then_with(|| seq_a.cmp(seq_b))
    });

    let mut seen_refs: HashSet<TrackRef> = HashSet::new();
    let mut seen_keys: HashSet<(String, String)> = HashSet::new();
    let mut out = Vec::with_capacity(limit);

    for (track, _) in combined {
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

fn tokenize(text: &str) -> Vec<String> {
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
