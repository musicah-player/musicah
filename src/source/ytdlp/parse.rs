//! Reading yt-dlp's JSON output.

use std::time::Duration;

use serde_json::Value;

use crate::links;
use crate::types::{HttpStream, MediaInput, SourceKind, TrackInfo, TrackRef};

use super::ResolvedTrack;

pub(super) fn parse_download_metadata_line(
    json: &str,
    fallback_ref: &TrackRef,
) -> Option<TrackInfo> {
    let root = serde_json::from_str::<Value>(json).ok()?;
    let resolved_ref = track_ref(&root).unwrap_or_else(|_| fallback_ref.clone());
    let title = text(&root, "track")
        .or_else(|| text(&root, "title"))
        .unwrap_or_else(|| match &resolved_ref {
            TrackRef::YouTube(id) => id.clone(),
            TrackRef::SoundCloud(url) | TrackRef::Http(url) => url.clone(),
            TrackRef::Local(p) => p.display().to_string(),
        });
    let mut info = TrackInfo::new(resolved_ref, title);
    fill_metadata(&mut info, &root);
    Some(info)
}

/// Parses the JSON emitted by `yt-dlp -J` for one track.
pub fn parse_resolved_json(json: &str) -> crate::Result<ResolvedTrack> {
    let root = parse_json(json)?;
    if !root.is_object() {
        return Err(crate::Error::Media(
            "yt-dlp JSON is not a track object".to_string(),
        ));
    }

    let selected = select_format(&root)?;
    let track_ref = track_ref(&root)?;
    let fallback_title = match &track_ref {
        TrackRef::YouTube(id) => format!("https://www.youtube.com/watch?v={id}"),
        TrackRef::SoundCloud(url) => url.clone(),
        _ => String::new(),
    };
    let title = text(&root, "track")
        .or_else(|| text(&root, "title"))
        .unwrap_or(fallback_title);
    let mut info = TrackInfo::new(track_ref, title);
    fill_metadata(&mut info, &root);

    let url = text(selected, "url").ok_or_else(|| {
        crate::Error::Media("selected yt-dlp format has no stream URL".to_string())
    })?;
    // Size and container must describe the selected format: the root object
    // only describes it when the root itself was selected.
    let container_hint = text(selected, "ext");
    let mut headers = http_headers(selected);
    if headers.is_empty() {
        headers = http_headers(&root);
    }
    let hls = is_hls(selected);
    let content_length = if hls {
        None
    } else {
        selected.get("filesize").and_then(Value::as_u64)
    };
    let expires_at = extract_expire_timestamp(&url);
    let stream = HttpStream {
        url,
        headers,
        content_length,
        container_hint,
        expires_at,
    };

    Ok(ResolvedTrack {
        info,
        input: if hls {
            MediaInput::Hls(stream)
        } else {
            MediaInput::Http(stream)
        },
    })
}

/// Parses the flat-playlist JSON emitted by `yt-dlp -J --flat-playlist`.
pub fn parse_search_json(json: &str, source: SourceKind) -> crate::Result<Vec<TrackInfo>> {
    if !matches!(source, SourceKind::YouTube | SourceKind::SoundCloud) {
        return Err(crate::Error::Unsupported(
            "yt-dlp search is only supported for YouTube and SoundCloud",
        ));
    }

    let root = parse_json(json)?;
    let Some(entries) = root.get("entries").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut tracks = Vec::with_capacity(entries.len());
    for entry in entries {
        if !entry.is_object() {
            continue;
        }
        let info = match source {
            SourceKind::YouTube => youtube_search_entry(entry),
            SourceKind::SoundCloud => soundcloud_search_entry(entry),
            _ => None,
        };
        if let Some(info) = info {
            tracks.push(info);
        }
    }
    Ok(tracks)
}

/// Extracts the `expire` query parameter from a stream URL as Unix seconds.
pub fn extract_expire_timestamp(url: &str) -> Option<u64> {
    query_param(url, "expire")?.parse::<u64>().ok()
}

fn parse_json(json: &str) -> crate::Result<Value> {
    serde_json::from_str(json)
        .map_err(|error| crate::Error::Media(format!("invalid yt-dlp JSON: {error}")))
}

/// Picks the stream to play: a progressive HTTP audio format if there is one
/// (the root object when `-f` already selected it), otherwise an audio-only
/// HLS rendition.
fn select_format(root: &Value) -> crate::Result<&Value> {
    if is_usable_format(root) {
        return Ok(root);
    }
    let lists: Vec<&[Value]> = ["requested_formats", "formats"]
        .iter()
        .filter_map(|key| root.get(*key).and_then(Value::as_array).map(Vec::as_slice))
        .collect();
    for items in &lists {
        if let Some(best) = select_from_formats(items) {
            return Ok(best);
        }
    }
    if is_usable_hls(root) {
        return Ok(root);
    }
    for items in &lists {
        if let Some(best) = select_hls(items) {
            return Ok(best);
        }
    }
    Err(crate::Error::Media(
        "yt-dlp JSON contains no playable audio format".to_string(),
    ))
}

fn is_usable_hls(format: &Value) -> bool {
    text(format, "url").is_some() && is_hls(format) && is_audio_only(format)
}

/// Best audio-only HLS rendition: AAC first (the fMP4 kind we support), then
/// higher bitrate.
fn select_hls(items: &[Value]) -> Option<&Value> {
    let rank = |f: &Value| {
        let aac = text(f, "acodec").is_some_and(|c| c.starts_with("mp4a"))
            || id_text(f, "format_id").is_some_and(|id| id.contains("aac"));
        (aac, abr(f))
    };
    items.iter().filter(|f| is_usable_hls(f)).max_by(|a, b| {
        let (a, b) = (rank(a), rank(b));
        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
    })
}

fn select_from_formats(items: &[Value]) -> Option<&Value> {
    let mut best: Option<&Value> = None;
    for item in items {
        if !is_usable_format(item) {
            continue;
        }
        if best.is_none_or(|current| is_better_format(item, current)) {
            best = Some(item);
        }
    }
    best
}

fn is_usable_format(format: &Value) -> bool {
    text(format, "url").is_some()
        && !is_hls(format)
        && is_direct_http(format)
        && is_audio_only(format)
}

fn is_hls(format: &Value) -> bool {
    if let Some(protocol) = text(format, "protocol") {
        let protocol = protocol.to_ascii_lowercase();
        if protocol.contains("m3u8") || protocol == "hls" {
            return true;
        }
    }
    text(format, "url").is_some_and(|url| is_m3u8_url(&url))
}

fn is_m3u8_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.to_ascii_lowercase().ends_with(".m3u8")
}

fn is_direct_http(format: &Value) -> bool {
    match text(format, "protocol") {
        Some(protocol) => {
            protocol.eq_ignore_ascii_case("http") || protocol.eq_ignore_ascii_case("https")
        }
        None => text(format, "url")
            .is_some_and(|url| url.starts_with("http://") || url.starts_with("https://")),
    }
}

fn is_audio_only(format: &Value) -> bool {
    let acodec = text(format, "acodec").unwrap_or_default();
    let vcodec = text(format, "vcodec").unwrap_or_default();
    let has_audio = acodec.is_empty() || !acodec.eq_ignore_ascii_case("none");
    let has_no_video = vcodec.is_empty() || vcodec.eq_ignore_ascii_case("none");
    has_audio && has_no_video
}

fn is_better_format(candidate: &Value, current: &Value) -> bool {
    let candidate_priority = format_priority(candidate);
    let current_priority = format_priority(current);
    candidate_priority < current_priority
        || (candidate_priority == current_priority && abr(candidate) > abr(current))
}

fn format_priority(format: &Value) -> u8 {
    match id_text(format, "format_id").as_deref() {
        Some("251") => 0,
        Some("140") => 1,
        _ => 2,
    }
}

fn abr(format: &Value) -> f64 {
    format
        .get("abr")
        .and_then(Value::as_f64)
        .or_else(|| format.get("tbr").and_then(Value::as_f64))
        .unwrap_or(0.0)
}

pub(super) fn track_ref(root: &Value) -> crate::Result<TrackRef> {
    let webpage = text(root, "webpage_url").or_else(|| text(root, "original_url"));
    let extractor = text(root, "extractor")
        .or_else(|| text(root, "extractor_key"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let webpage_lower = webpage.as_deref().unwrap_or_default().to_ascii_lowercase();

    if webpage_lower.contains("soundcloud.com") || extractor.contains("soundcloud") {
        let url = webpage
            .ok_or_else(|| crate::Error::Media("SoundCloud JSON has no webpage_url".to_string()))?;
        return Ok(TrackRef::soundcloud(&url));
    }

    if let Some(id) = id_text(root, "id").filter(|id| links::is_youtube_id(id)) {
        return Ok(TrackRef::YouTube(id));
    }
    if let Some(id) = webpage.as_deref().and_then(links::youtube_id) {
        return Ok(TrackRef::YouTube(id));
    }

    Err(crate::Error::Media(
        "yt-dlp JSON has no stable track reference".to_string(),
    ))
}

fn youtube_search_entry(entry: &Value) -> Option<TrackInfo> {
    let id = id_text(entry, "id")
        .filter(|id| links::is_youtube_id(id))
        .or_else(|| {
            text(entry, "webpage_url")
                .or_else(|| text(entry, "url"))
                .and_then(|url| links::youtube_id(&url))
        })?;
    let canonical_url = format!("https://www.youtube.com/watch?v={id}");
    let title = text(entry, "track")
        .or_else(|| text(entry, "title"))
        .unwrap_or_else(|| canonical_url.clone());
    let mut info = TrackInfo::new(TrackRef::YouTube(id), title);
    fill_metadata(&mut info, entry);
    Some(info)
}

fn soundcloud_search_entry(entry: &Value) -> Option<TrackInfo> {
    let webpage_url = text(entry, "webpage_url")
        .or_else(|| text(entry, "permalink_url"))
        .or_else(|| text(entry, "url").filter(|url| !is_transient_stream_url(url)))?;
    let title = text(entry, "track")
        .or_else(|| text(entry, "title"))
        .unwrap_or_else(|| webpage_url.clone());
    let mut info = TrackInfo::new(TrackRef::soundcloud(&webpage_url), title);
    fill_metadata(&mut info, entry);
    Some(info)
}

fn fill_metadata(info: &mut TrackInfo, value: &Value) {
    info.artist = artist(value);
    info.album = text(value, "album");
    info.track_number = value
        .get("track_number")
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok());
    info.duration = duration(value);
    info.cover = cover(value);
}

fn artist(value: &Value) -> Option<String> {
    if let Some(artist) = text(value, "artist") {
        return Some(artist);
    }
    if let Some(Value::Array(artists)) = value.get("artists") {
        for artist in artists {
            let name = match artist {
                Value::String(name) => {
                    let name = name.trim();
                    (!name.is_empty()).then(|| name.to_string())
                }
                Value::Object(artist) => artist
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(ToOwned::to_owned),
                _ => None,
            };
            if let Some(name) = name {
                return Some(name);
            }
        }
    }
    text(value, "uploader").or_else(|| text(value, "channel"))
}

fn duration(value: &Value) -> Option<Duration> {
    let seconds = value.get("duration").and_then(Value::as_f64)?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(seconds).ok()
}

fn cover(value: &Value) -> Option<String> {
    if let Some(thumbnail) = text(value, "thumbnail") {
        return Some(thumbnail);
    }

    let thumbnails = value.get("thumbnails").and_then(Value::as_array)?;
    let mut best: Option<(String, u64)> = None;
    for thumbnail in thumbnails {
        let Some(url) = text(thumbnail, "url") else {
            continue;
        };
        let width = thumbnail.get("width").and_then(Value::as_u64).unwrap_or(0);
        let height = thumbnail.get("height").and_then(Value::as_u64).unwrap_or(0);
        let area = width.saturating_mul(height);
        if best
            .as_ref()
            .is_none_or(|(_, best_area)| area >= *best_area)
        {
            best = Some((url, area));
        }
    }
    best.map(|(url, _)| url)
}

fn http_headers(value: &Value) -> Vec<(String, String)> {
    let Some(Value::Object(headers)) = value.get("http_headers") else {
        return Vec::new();
    };
    let mut headers: Vec<(String, String)> = headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .as_str()
                .map(|value| (name.clone(), value.to_string()))
        })
        .collect();
    headers.sort_by(|left, right| left.0.cmp(&right.0));
    headers
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

fn id_text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn is_transient_stream_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or(&lower);
    lower.contains("googlevideo.com")
        || lower.contains("cf-media.sndcdn.com")
        || path.ends_with(".m3u8")
        || path.ends_with(".mp3")
        || path.ends_with(".m4a")
        || path.ends_with(".webm")
        || path.ends_with(".aac")
}

fn query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let (_, query) = url.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    for pair in query.split('&') {
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        if name == key {
            return Some(value);
        }
    }
    None
}
