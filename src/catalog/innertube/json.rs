//! Finding things in YouTube Music's nested answers.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::Value;

use crate::json::{largest_thumbnail, non_empty};
use crate::links::is_youtube_id;
use crate::types::{TrackInfo, TrackRef};

/// One row of a list: a song, or a result of a search.
pub(super) const LIST_ITEM: &str = "musicResponsiveListItemRenderer";

pub(super) fn find_first_object<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|child| find_first_object(child, key))),
        Value::Array(list) => list.iter().find_map(|child| find_first_object(child, key)),
        _ => None,
    }
}

pub(super) fn collect_objects<'a>(value: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            out.extend(map.get(key));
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

/// Every object called `key` that has an id, without repetitions.
pub(super) fn items_by_id<'a>(
    value: &'a Value,
    key: &str,
    id: impl Fn(&'a Value) -> Option<&'a str>,
) -> Vec<(&'a str, &'a Value)> {
    let mut items = Vec::new();
    collect_objects(value, key, &mut items);
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter_map(|item| Some((id(item)?, item)))
        .filter(|(id, _)| seen.insert(*id))
        .collect()
}

/// The page that a click on `item` opens.
pub(super) fn browse_id(item: &Value) -> Option<&str> {
    item.pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// The text of a label, which comes in pieces ("runs"). `None` if it is blank.
pub(super) fn label(value: &Value) -> Option<String> {
    let Some(runs) = value.get("runs").and_then(Value::as_array) else {
        return non_empty(value.get("simpleText")?.as_str()?);
    };
    let text: String = runs
        .iter()
        .filter_map(|run| run.get("text").and_then(Value::as_str))
        .collect();
    non_empty(&text)
}

/// Column `index` of a list item.
pub(super) fn column(item: &Value, index: usize) -> Option<String> {
    let column = item.get("flexColumns")?.get(index)?;
    label(column.pointer("/musicResponsiveListItemFlexColumnRenderer/text")?)
}

/// The songs inside `value`, in order.
pub(super) fn songs(value: &Value) -> Vec<TrackInfo> {
    items_by_id(value, LIST_ITEM, video_id)
        .into_iter()
        .map(|(id, item)| song(id, item))
        .collect()
}

/// The songs inside `value`, in order, each with its plays.
pub(super) fn songs_with_plays(value: &Value) -> Vec<(TrackInfo, u64)> {
    items_by_id(value, LIST_ITEM, video_id)
        .into_iter()
        .map(|(id, item)| (song(id, item), plays(item).unwrap_or(0)))
        .collect()
}

/// How many times a song was played: `1.2B plays` in one of the columns.
fn plays(item: &Value) -> Option<u64> {
    let columns = item.get("flexColumns")?.as_array()?.len();
    (1..columns)
        .rev()
        .filter_map(|index| column(item, index))
        .find_map(|text| parse_plays(&text))
}

fn parse_plays(text: &str) -> Option<u64> {
    let count = text.strip_suffix(" plays").or(text.strip_suffix(" play"))?;
    let (number, unit) = match count.char_indices().last()? {
        (end, 'K') => (&count[..end], 1e3),
        (end, 'M') => (&count[..end], 1e6),
        (end, 'B') => (&count[..end], 1e9),
        _ => (count, 1.0),
    };
    let number: f64 = number.replace(',', "").parse().ok()?;
    Some((number * unit) as u64)
}

pub(super) fn song(id: &str, item: &Value) -> TrackInfo {
    let title =
        column(item, 0).unwrap_or_else(|| format!("https://music.youtube.com/watch?v={id}"));
    let mut info = TrackInfo::new(TrackRef::YouTube(id.to_string()), title);
    fill_from_columns(&mut info, item);
    if let Some(duration) = fixed_column_duration(item) {
        info.duration = Some(duration);
    }
    info.cover = cover(item);
    info
}

pub(super) fn video_id(item: &Value) -> Option<&str> {
    [
        "/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId",
        "/playlistItemData/videoId",
        "/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId",
    ]
    .into_iter()
    .filter_map(|path| item.pointer(path)?.as_str())
    .find(|id| is_youtube_id(id))
}

/// Artist, album and duration, from the columns after the title. They are told
/// apart by the page they link to; what has no link is, in order, the artist and
/// the album.
fn fill_from_columns(info: &mut TrackInfo, item: &Value) {
    let columns = item.get("flexColumns").and_then(Value::as_array);
    let runs = columns
        .into_iter()
        .flatten()
        .skip(1)
        .filter_map(|column| {
            column
                .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")?
                .as_array()
        })
        .flatten();

    let mut artists: Vec<String> = Vec::new();
    let mut plain = Vec::new();
    for run in runs {
        let Some(text) = run.get("text").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if text.is_empty() || matches!(text, "•" | "&" | "," | "·") {
            continue;
        }
        match browse_id(run) {
            Some(id) if id.starts_with("MPREb_") => {
                info.album.get_or_insert_with(|| text.to_string());
            }
            Some(id) if id.starts_with("UC") => artists.push(text.to_string()),
            Some(_) => plain.push(text.to_string()),
            None => {
                if let Some(duration) = parse_mmss(text) {
                    info.duration = Some(duration);
                } else if !is_kind_or_play_count(text) {
                    plain.push(text.to_string());
                }
            }
        }
    }

    let mut plain = plain.into_iter();
    if artists.is_empty() {
        artists.extend(plain.next());
    }
    if info.album.is_none() {
        info.album = plain.next();
    }
    info.artist = (!artists.is_empty()).then(|| artists.join(", "));
}

fn is_kind_or_play_count(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    matches!(text.as_str(), "song" | "video" | "1 play" | "1 view")
        || text.ends_with(" plays")
        || text.ends_with(" views")
}

/// The duration in the narrow column on the right.
fn fixed_column_duration(item: &Value) -> Option<Duration> {
    item.get("fixedColumns")?
        .as_array()?
        .iter()
        .filter_map(|column| {
            column
                .pointer("/musicResponsiveListItemFixedColumnRenderer/text/runs")?
                .as_array()
        })
        .flatten()
        .find_map(|run| parse_mmss(run.get("text")?.as_str()?.trim()))
}

/// Artist and year from a line like "Album • Nightbus • 2000".
pub(super) fn parse_album_subtitle(subtitle: &str) -> (Option<String>, Option<u32>) {
    let mut artist = None;
    let mut year = None;
    for part in subtitle.split('•').map(str::trim) {
        if matches!(part, "" | "Album" | "Single" | "EP") {
            continue;
        }
        match part.parse::<u32>() {
            Ok(number) if part.len() == 4 && (1900..=2100).contains(&number) => {
                year = Some(number);
            }
            _ => {
                artist.get_or_insert_with(|| part.to_string());
            }
        }
    }
    (artist, year)
}

pub(super) fn cover(item: &Value) -> Option<String> {
    let thumbnails = [
        "/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails",
        "/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails",
        "/thumbnail/croppedSquareThumbnailRenderer/thumbnail/thumbnails",
    ]
    .into_iter()
    .find_map(|path| item.pointer(path))?;
    largest_thumbnail(thumbnails)
}

/// "3:58" or "1:02:03".
fn parse_mmss(text: &str) -> Option<Duration> {
    let parts: Vec<u64> = text
        .split(':')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let seconds = match parts[..] {
        [m, s] if s < 60 => m * 60 + s,
        [h, m, s] if m < 60 && s < 60 => h * 3600 + m * 60 + s,
        _ => return None,
    };
    Some(Duration::from_secs(seconds))
}
