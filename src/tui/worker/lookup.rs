//! Finding the artist or the album of a track by name.

use crate::catalog::ArtistSummary;
use crate::library::AlbumInfo;

/// Normalizes a name for loose comparison (case, punctuation, spacing).
fn norm_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Splits a credit line such as `"A, B & C feat. D"` into individual names,
/// the full string first.
fn artist_candidates(credit: &str) -> Vec<String> {
    let mut out = vec![credit.trim().to_string()];
    let mut rest = credit.to_string();
    for sep in [
        " feat. ",
        " ft. ",
        " featuring ",
        " x ",
        " & ",
        ", ",
        " and ",
        " e ",
    ] {
        rest = rest.replace(sep, "\u{1f}");
    }
    for part in rest.split('\u{1f}') {
        let part = part.trim();
        if !part.is_empty() && !out.iter().any(|o| o == part) {
            out.push(part.to_string());
        }
    }
    out
}

/// Queries to try, in order, when resolving an artist credit: the whole
/// credit, then its first named artist.
pub(super) fn artist_search_queries(credit: &str) -> Vec<String> {
    let cands = artist_candidates(credit);
    let mut out = vec![cands[0].clone()];
    if let Some(first) = cands.get(1)
        && first != &cands[0]
    {
        out.push(first.clone());
    }
    out
}

/// Chooses the artist matching a track credit: an exact (normalized) match on
/// the whole credit or on one of its names wins, otherwise the top result.
pub(in crate::tui) fn pick_artist<'a>(
    artists: &'a [ArtistSummary],
    credit: &str,
) -> Option<&'a ArtistSummary> {
    let wanted: Vec<String> = artist_candidates(credit)
        .iter()
        .map(|c| norm_name(c))
        .collect();
    wanted
        .iter()
        .find_map(|w| artists.iter().find(|a| norm_name(&a.name) == *w))
        .or_else(|| artists.first())
}

/// Chooses the album matching a track's album title (and artist when known).
/// Requires a title match so "go to album" never opens an unrelated record.
pub(in crate::tui) fn pick_album<'a>(
    albums: &'a [AlbumInfo],
    title: &str,
    artist: Option<&str>,
) -> Option<&'a AlbumInfo> {
    let want_title = norm_name(title);
    let want_artists: Vec<String> = artist
        .map(|a| artist_candidates(a).iter().map(|c| norm_name(c)).collect())
        .unwrap_or_default();
    let title_matches: Vec<&AlbumInfo> = albums
        .iter()
        .filter(|a| norm_name(&a.title) == want_title)
        .collect();
    title_matches
        .iter()
        .find(|a| {
            a.artist.as_deref().is_some_and(|al| {
                let al = norm_name(al);
                want_artists
                    .iter()
                    .any(|w| al.contains(w.as_str()) || w.contains(al.as_str()))
            })
        })
        .or_else(|| title_matches.first())
        .copied()
}
