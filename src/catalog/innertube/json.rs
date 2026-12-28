//! Finding things in YouTube Music's nested answers.

use std::time::Duration;

use serde_json::Value;

use crate::catalog::fallback::text;
use crate::links::is_youtube_id;

use super::pages::is_play_count_token;

pub(super) fn find_first_object<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                return Some(found);
            }
            for child in map.values() {
                if let Some(found) = find_first_object(child, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(list) => {
            for child in list {
                if let Some(found) = find_first_object(child, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

pub(super) fn collect_objects<'a>(value: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                out.push(found);
            }
            for child in map.values() {
                collect_objects(child, key, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                collect_objects(child, key, out);
            }
        }
        _ => {}
    }
}

pub(super) fn runs_text(value: &Value) -> String {
    let Some(runs) = value.get("runs").and_then(Value::as_array) else {
        return value
            .get("simpleText")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
    };
    let mut out = String::new();
    for run in runs {
        if let Some(t) = run.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    out.trim().to_string()
}

pub(super) fn parse_flex_metadata_columns(
    cols: &[Value],
) -> (Option<String>, Option<String>, Option<Duration>) {
    let mut artists: Vec<String> = Vec::new();
    let mut album: Option<String> = None;
    let mut duration: Option<Duration> = None;
    let mut plain_parts: Vec<String> = Vec::new();

    for col in cols {
        let Some(runs) = col
            .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for run in runs {
            let Some(raw) = run.get("text").and_then(Value::as_str) else {
                continue;
            };
            let text = raw.trim();
            if text.is_empty() || matches!(text, "•" | "&" | "," | "·") || is_play_count_token(text)
            {
                continue;
            }
            let browse_id = run
                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(Value::as_str);

            if let Some(bid) = browse_id {
                if bid.starts_with("MPREb_") {
                    if album.is_none() {
                        album = Some(text.to_string());
                    }
                } else if bid.starts_with("UC") {
                    artists.push(text.to_string());
                } else {
                    plain_parts.push(text.to_string());
                }
            } else if let Some(dur) = parse_mmss_duration(text) {
                duration = Some(dur);
            } else if !text.eq_ignore_ascii_case("Song") && !text.eq_ignore_ascii_case("Video") {
                plain_parts.push(text.to_string());
            }
        }
    }

    if artists.is_empty() && !plain_parts.is_empty() {
        artists.push(plain_parts.remove(0));
    }
    if album.is_none() && !plain_parts.is_empty() {
        album = Some(plain_parts.remove(0));
    }

    let artist = (!artists.is_empty()).then(|| artists.join(", "));
    (artist, album, duration)
}

pub(super) fn fixed_column_duration(item: &Value) -> Option<Duration> {
    let fixed = item.get("fixedColumns").and_then(Value::as_array)?;
    for col in fixed {
        if let Some(runs) = col
            .pointer("/musicResponsiveListItemFixedColumnRenderer/text/runs")
            .and_then(Value::as_array)
        {
            for run in runs {
                if let Some(t) = run.get("text").and_then(Value::as_str)
                    && let Some(dur) = parse_mmss_duration(t.trim())
                {
                    return Some(dur);
                }
            }
        }
    }
    None
}

pub(in crate::catalog) fn normalize_artist_id(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        for marker in ["/channel/", "/browse/"] {
            if let Some((_, rest)) = trimmed.rsplit_once(marker) {
                let id = rest.split(['?', '#', '/']).next().unwrap_or(rest);
                if !id.is_empty() {
                    return id.to_string();
                }
            }
        }
    }
    trimmed.strip_prefix("ytm:").unwrap_or(trimmed).to_string()
}

pub(super) fn collect_responsive_items<'a>(value: &'a Value, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                out.push(item);
            }
            for child in map.values() {
                collect_responsive_items(child, out);
            }
        }
        Value::Array(list) => {
            for child in list {
                collect_responsive_items(child, out);
            }
        }
        _ => {}
    }
}

pub(super) fn innertube_video_id(item: &Value) -> Option<String> {
    let candidates = [
        item.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"),
        item.pointer("/playlistItemData/videoId"),
        item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId"),
    ];
    candidates
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|id| is_youtube_id(id))
        .map(ToOwned::to_owned)
}

pub(super) fn flex_column_text(col: &Value) -> String {
    let Some(runs) = col
        .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut out = String::new();
    for run in runs {
        if let Some(t) = run.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    out.trim().to_string()
}

pub(super) fn parse_song_subtitle_column(
    col: &Value,
) -> (Option<String>, Option<String>, Option<Duration>) {
    let Some(runs) = col
        .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(Value::as_array)
    else {
        return (None, None, None);
    };

    let mut artists: Vec<String> = Vec::new();
    let mut album: Option<String> = None;
    let mut duration: Option<Duration> = None;
    let mut plain_parts: Vec<String> = Vec::new();

    for run in runs {
        let Some(raw) = run.get("text").and_then(Value::as_str) else {
            continue;
        };
        let text = raw.trim();
        if text.is_empty() || matches!(text, "•" | "&" | "," | "·") {
            continue;
        }
        let browse_id = run
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .and_then(Value::as_str);

        if let Some(bid) = browse_id {
            if bid.starts_with("MPREb_") {
                if album.is_none() {
                    album = Some(text.to_string());
                }
            } else if bid.starts_with("UC") {
                artists.push(text.to_string());
            } else {
                plain_parts.push(text.to_string());
            }
        } else if let Some(dur) = parse_mmss_duration(text) {
            duration = Some(dur);
        } else if !text.eq_ignore_ascii_case("Song") && !text.eq_ignore_ascii_case("Video") {
            plain_parts.push(text.to_string());
        }
    }

    if artists.is_empty() && !plain_parts.is_empty() {
        artists.push(plain_parts.remove(0));
    }
    if album.is_none() && !plain_parts.is_empty() {
        album = Some(plain_parts.remove(0));
    }

    let artist = (!artists.is_empty()).then(|| artists.join(", "));
    (artist, album, duration)
}

pub(super) fn parse_album_subtitle_column(col: &Value) -> (Option<String>, Option<u32>) {
    parse_album_subtitle_text(&flex_column_text(col))
}

pub(super) fn parse_album_subtitle_text(subtitle: &str) -> (Option<String>, Option<u32>) {
    let mut artist: Option<String> = None;
    let mut year: Option<u32> = None;

    for part in subtitle.split('•').map(str::trim).filter(|s| !s.is_empty()) {
        if matches!(part, "Album" | "Single" | "EP") {
            continue;
        }
        if part.len() == 4
            && let Ok(y) = part.parse::<u32>()
            && (1900..=2100).contains(&y)
        {
            year = Some(y);
            continue;
        }
        if artist.is_none() {
            artist = Some(part.to_string());
        }
    }
    (artist, year)
}

pub(super) fn innertube_cover(item: &Value) -> Option<String> {
    let thumbs = item
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .or_else(|| item.pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails"))
        .or_else(|| item.pointer("/thumbnail/croppedSquareThumbnailRenderer/thumbnail/thumbnails"))
        .and_then(Value::as_array)?;
    let mut best: Option<(String, u64)> = None;
    for thumb in thumbs {
        let Some(url) = text(thumb, "url") else {
            continue;
        };
        let w = thumb.get("width").and_then(Value::as_u64).unwrap_or(0);
        let h = thumb.get("height").and_then(Value::as_u64).unwrap_or(0);
        let area = w.saturating_mul(h);
        if best
            .as_ref()
            .is_none_or(|(_, best_area)| area >= *best_area)
        {
            best = Some((url, area));
        }
    }
    best.map(|(url, _)| url)
}

fn parse_mmss_duration(text: &str) -> Option<Duration> {
    let parts: Vec<&str> = text.split(':').collect();
    match parts.as_slice() {
        [m, s] => {
            let mins = m.parse::<u64>().ok()?;
            let secs = s.parse::<u64>().ok()?;
            (secs < 60).then(|| Duration::from_secs(mins * 60 + secs))
        }
        [h, m, s] => {
            let hours = h.parse::<u64>().ok()?;
            let mins = m.parse::<u64>().ok()?;
            let secs = s.parse::<u64>().ok()?;
            (mins < 60 && secs < 60).then(|| Duration::from_secs(hours * 3600 + mins * 60 + secs))
        }
        _ => None,
    }
}
