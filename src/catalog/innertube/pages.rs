//! Album and artist pages of YouTube Music.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::catalog::fallback::text;
use crate::catalog::{
    AlbumWithTracks, ArtistMoreRef, ArtistPage, ArtistSummary, parse_json, strip_album_prefix,
};
use crate::library::AlbumInfo;
use crate::types::{TrackInfo, TrackRef};

use super::json::{
    collect_objects, collect_responsive_items, find_first_object, fixed_column_duration,
    flex_column_text, innertube_cover, innertube_video_id, parse_album_subtitle_text,
    parse_flex_metadata_columns, runs_text,
};

/// Parses a YouTube Music InnerTube `browse` response for an album (`MPREb_...`),
/// extracting album metadata (title, artist, year, cover) and its ordered tracklist.
pub fn parse_innertube_album_browse_json(
    browse_id: &str,
    json: &str,
) -> crate::Result<AlbumWithTracks> {
    let root = parse_json(json)?;
    let canonical_id = browse_id.strip_prefix("ytm:").unwrap_or(browse_id);

    let header = find_first_object(&root, "musicResponsiveHeaderRenderer")
        .or_else(|| find_first_object(&root, "musicDetailHeaderRenderer"));

    let raw_title = header
        .and_then(|h| h.get("title"))
        .map(runs_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| canonical_id.to_string());
    let clean_title = strip_album_prefix(&raw_title);

    let subtitle_raw = header
        .and_then(|h| h.get("subtitle"))
        .map(runs_text)
        .unwrap_or_default();
    let (subtitle_artist, year) = parse_album_subtitle_text(&subtitle_raw);

    let strapline_artist = header
        .and_then(|h| h.get("straplineTextOne"))
        .map(runs_text)
        .filter(|s| !s.is_empty());
    let mut album_artist = strapline_artist.or(subtitle_artist);
    let album_cover = header.and_then(innertube_cover);

    let mut items = Vec::new();
    if let Some(shelf) = find_first_object(&root, "musicShelfRenderer")
        .or_else(|| find_first_object(&root, "musicPlaylistShelfRenderer"))
    {
        collect_responsive_items(shelf, &mut items);
    } else {
        collect_responsive_items(&root, &mut items);
    }

    let mut seen = HashSet::new();
    let mut tracks = Vec::with_capacity(items.len());
    let mut artist_counts: HashMap<String, usize> = HashMap::new();

    for item in items {
        let Some(video_id) = innertube_video_id(item) else {
            continue;
        };
        if !seen.insert(video_id.clone()) {
            continue;
        }

        let flex = item
            .get("flexColumns")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let title = flex
            .first()
            .map(flex_column_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("https://music.youtube.com/watch?v={video_id}"));

        let (item_artist, _, flex_dur) = parse_flex_metadata_columns(&flex[1.min(flex.len())..]);
        let duration = fixed_column_duration(item).or(flex_dur);

        if let Some(name) = &item_artist {
            *artist_counts.entry(name.clone()).or_insert(0) += 1;
        }

        let index_num = item
            .get("index")
            .map(runs_text)
            .and_then(|s| s.parse::<u32>().ok());
        let track_number = index_num.or_else(|| u32::try_from(tracks.len() + 1).ok());

        let mut info = TrackInfo::new(TrackRef::YouTube(video_id), title);
        info.artist = item_artist;
        info.album = Some(clean_title.clone());
        info.track_number = track_number;
        info.duration = duration;
        info.cover = innertube_cover(item).or_else(|| album_cover.clone());
        tracks.push(info);
    }

    if album_artist.is_none() {
        album_artist = artist_counts
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(name, _)| name);
    }

    if let Some(artist) = &album_artist {
        for track in &mut tracks {
            if track.artist.is_none() {
                track.artist = Some(artist.clone());
            }
        }
    }

    let album = AlbumInfo {
        id: format!("ytm:{canonical_id}"),
        title: clean_title,
        artist: album_artist,
        year,
        cover: album_cover,
        saved: false,
    };

    Ok(AlbumWithTracks { album, tracks })
}

/// Parses a YouTube Music InnerTube `browse` response for an artist (`UC...`),
/// extracting profile metadata, top songs, albums, singles & EPs, and lazy
/// "show all" endpoints.
pub fn parse_innertube_artist_page_json(browse_id: &str, json: &str) -> crate::Result<ArtistPage> {
    let root = parse_json(json)?;
    let canonical_id = browse_id.strip_prefix("ytm:").unwrap_or(browse_id);

    let header = find_first_object(&root, "musicImmersiveHeaderRenderer")
        .or_else(|| find_first_object(&root, "musicVisualHeaderRenderer"))
        .or_else(|| find_first_object(&root, "musicHeaderRenderer"));

    let name = header
        .and_then(|h| h.get("title"))
        .map(runs_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| canonical_id.to_string());

    let subtitle = header.and_then(|h| {
        h.get("monthlyListenerCount")
            .map(runs_text)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                h.pointer("/subscriptionButton/subscribeButtonRenderer/shortSubscriberCountText")
                    .map(runs_text)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("{s} subscribers"))
            })
            .or_else(|| {
                h.pointer("/subscriptionButton/subscribeButtonRenderer/subscriberCountText")
                    .map(runs_text)
                    .filter(|s| !s.is_empty())
            })
    });

    let cover = header.and_then(innertube_cover);
    let artist = ArtistSummary {
        id: format!("ytm:{canonical_id}"),
        name: name.clone(),
        subtitle,
        cover,
    };

    let mut top_songs = Vec::new();
    let mut more_songs = None;
    let mut shelves = Vec::new();
    collect_objects(&root, "musicShelfRenderer", &mut shelves);
    for shelf in shelves {
        let parsed = parse_artist_songs_from_value(shelf, Some(&name));
        if !parsed.is_empty() {
            top_songs = parsed;
            more_songs = extract_browse_ref(shelf.pointer("/bottomEndpoint/browseEndpoint"))
                .or_else(|| extract_title_browse_ref(shelf.get("title")));
            break;
        }
    }

    let mut albums = Vec::new();
    let mut more_albums = None;
    let mut singles = Vec::new();
    let mut more_singles = None;

    let mut carousels = Vec::new();
    collect_objects(&root, "musicCarouselShelfRenderer", &mut carousels);
    for carousel in carousels {
        let basic_hdr = carousel.pointer("/header/musicCarouselShelfBasicHeaderRenderer");
        let section_title = basic_hdr
            .and_then(|h| h.get("title"))
            .map(runs_text)
            .unwrap_or_default()
            .to_lowercase();

        let more_ref = basic_hdr.and_then(|h| {
            extract_browse_ref(
                h.pointer("/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint"),
            )
            .or_else(|| extract_title_browse_ref(h.get("title")))
        });

        if section_title == "albums" {
            if albums.is_empty() {
                albums = parse_two_row_albums_from_value(carousel, Some(&name));
                more_albums = more_ref;
            }
        } else if section_title.starts_with("singles") && singles.is_empty() {
            singles = parse_two_row_albums_from_value(carousel, Some(&name));
            more_singles = more_ref;
        }
    }

    Ok(ArtistPage {
        artist,
        top_songs,
        albums,
        singles,
        more_songs,
        more_albums,
        more_singles,
    })
}

/// Parses an expanded InnerTube artist "Top songs" browse response (`VL...`).
pub fn parse_innertube_artist_songs_json(
    json: &str,
    fallback_artist: Option<&str>,
) -> crate::Result<Vec<TrackInfo>> {
    let root = parse_json(json)?;
    Ok(parse_artist_songs_from_value(&root, fallback_artist))
}

/// Parses an expanded InnerTube artist discography browse response (`MPAD...`).
pub fn parse_innertube_artist_discography_json(
    json: &str,
    fallback_artist: Option<&str>,
) -> crate::Result<Vec<AlbumInfo>> {
    let root = parse_json(json)?;
    Ok(parse_two_row_albums_from_value(&root, fallback_artist))
}

fn parse_artist_songs_from_value(value: &Value, fallback_artist: Option<&str>) -> Vec<TrackInfo> {
    let mut items = Vec::new();
    collect_responsive_items(value, &mut items);

    let mut seen = HashSet::new();
    let mut tracks = Vec::with_capacity(items.len());

    for item in items {
        let Some(video_id) = innertube_video_id(item) else {
            continue;
        };
        if !seen.insert(video_id.clone()) {
            continue;
        }

        let flex = item
            .get("flexColumns")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let title = flex
            .first()
            .map(flex_column_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("https://music.youtube.com/watch?v={video_id}"));

        let (artist, album, flex_dur) = parse_flex_metadata_columns(&flex[1.min(flex.len())..]);
        let duration = fixed_column_duration(item).or(flex_dur);

        let mut info = TrackInfo::new(TrackRef::YouTube(video_id), title);
        info.artist = artist.or_else(|| fallback_artist.map(ToOwned::to_owned));
        info.album = album;
        info.duration = duration;
        info.cover = innertube_cover(item);
        tracks.push(info);
    }

    tracks
}

fn parse_two_row_albums_from_value(value: &Value, fallback_artist: Option<&str>) -> Vec<AlbumInfo> {
    let mut items = Vec::new();
    collect_objects(value, "musicTwoRowItemRenderer", &mut items);

    let mut seen = HashSet::new();
    let mut albums = Vec::with_capacity(items.len());

    for item in items {
        let Some(browse_id) = item
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .or_else(|| item.pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId"))
            .and_then(Value::as_str)
            .filter(|id| id.starts_with("MPREb_") || id.starts_with("OLAK5uy_"))
        else {
            continue;
        };
        if !seen.insert(browse_id.to_string()) {
            continue;
        }

        let title = item
            .get("title")
            .map(runs_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| browse_id.to_string());
        let subtitle = item.get("subtitle").map(runs_text).unwrap_or_default();
        let (sub_artist, year) = parse_album_subtitle_text(&subtitle);
        let artist = fallback_artist.map(ToOwned::to_owned).or(sub_artist);

        albums.push(AlbumInfo {
            id: format!("ytm:{browse_id}"),
            title,
            artist,
            year,
            cover: innertube_cover(item),
            saved: false,
        });
    }

    albums
}

fn extract_browse_ref(browse_endpoint: Option<&Value>) -> Option<ArtistMoreRef> {
    let ep = browse_endpoint?;
    let browse_id = text(ep, "browseId")?;
    let params = text(ep, "params");
    Some(ArtistMoreRef { browse_id, params })
}

fn extract_title_browse_ref(title_value: Option<&Value>) -> Option<ArtistMoreRef> {
    let runs = title_value?.get("runs")?.as_array()?;
    for run in runs {
        if let Some(more) = extract_browse_ref(run.pointer("/navigationEndpoint/browseEndpoint")) {
            return Some(more);
        }
    }
    None
}

pub(super) fn clean_artist_subtitle(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw
        .split('•')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("Artist"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(super) fn is_play_count_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.ends_with(" plays") || lower.ends_with(" views") || lower == "1 play" || lower == "1 view"
}
