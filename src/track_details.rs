//! Extended track metadata, audio properties, and credits fetcher for the
//! Track Info (`i`) modal.
//!
//! - **YouTube / YouTube Music**: fast InnerTube `player` POST (~0.3s) using
//!   `ureq` + system OpenSSL, parsing `videoDetails`, `microformat`, and
//!   structured "Provided to YouTube by …" credits.
//! - **SoundCloud**: `yt-dlp --dump-single-json --no-download`.
//! - **Local files**: `lofty` audio properties & extended tags + file size.

use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey};
use serde_json::Value;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::types::TrackRef;

const INNERTUBE_PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const YTDLP_TIMEOUT: Duration = Duration::from_secs(20);

/// Rich metadata fetched on demand for the Track Info modal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackDetails {
    pub channel: Option<String>,
    pub release_date: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    pub copyright: Option<String>,
    pub license: Option<String>,
    pub view_count: Option<u64>,
    pub like_count: Option<u64>,
    pub repost_count: Option<u64>,
    pub audio_codec: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub file_size_bytes: Option<u64>,
    /// Grouped `(role, names)` pairs (e.g. `("Producer", "Terry Date")`).
    pub credits: Vec<(String, String)>,
    /// Remaining description or comment lines.
    pub description: Option<String>,
}

/// Fetches extended metadata for `track_ref` from the appropriate source.
pub fn fetch_details(track_ref: &TrackRef) -> crate::Result<TrackDetails> {
    match track_ref {
        TrackRef::YouTube(video_id) => fetch_youtube_details(video_id),
        TrackRef::SoundCloud(url) => fetch_soundcloud_details(url),
        TrackRef::Local(path) => read_local_details(path),
        TrackRef::Http(_) => Ok(TrackDetails::default()),
    }
}

fn details_agent_config() -> ureq::config::Config {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(HTTP_TIMEOUT))
        .build()
}

fn fetch_youtube_details(video_id: &str) -> crate::Result<TrackDetails> {
    let payload = serde_json::json!({
        "videoId": video_id,
        "context": {
            "client": {
                "clientName": "WEB",
                "clientVersion": "2.20241120.01.00",
                "hl": "en",
                "gl": "US"
            }
        }
    });
    let agent = details_agent_config().new_agent();
    let mut response = agent
        .post(INNERTUBE_PLAYER_URL)
        .header("Content-Type", "application/json")
        .header("User-Agent", "Mozilla/5.0")
        .header("Origin", "https://www.youtube.com")
        .send(payload.to_string())
        .map_err(|err| crate::Error::Io(std::io::Error::other(format!("innertube player: {err}"))))?;
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|err| crate::Error::Io(std::io::Error::other(format!("innertube player body: {err}"))))?;
    let root: Value = serde_json::from_str(&body)
        .map_err(|err| crate::Error::Media(format!("invalid innertube player JSON: {err}")))?;
    Ok(parse_youtube_player_json(&root))
}

/// Parses YouTube `youtubei/v1/player` JSON into [`TrackDetails`].
pub fn parse_youtube_player_json(root: &Value) -> TrackDetails {
    let mut d = TrackDetails::default();

    let vd = root.get("videoDetails");
    let mf = root
        .pointer("/microformat/playerMicroformatRenderer")
        .or_else(|| root.pointer("/microformat/microformatDataRenderer"));

    d.channel = mf
        .and_then(|m| m.get("ownerChannelName"))
        .and_then(Value::as_str)
        .or_else(|| vd.and_then(|v| v.get("author")).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    d.view_count = vd
        .and_then(|v| v.get("viewCount"))
        .and_then(json_u64);
    d.like_count = mf
        .and_then(|m| m.get("likeCount"))
        .and_then(json_u64);
    d.genre = mf
        .and_then(|m| m.get("category"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    d.release_date = mf
        .and_then(|m| m.get("publishDate"))
        .and_then(Value::as_str)
        .map(|s| s.get(..10).unwrap_or(s).to_string());

    if let Some(desc) = vd
        .and_then(|v| v.get("shortDescription"))
        .and_then(Value::as_str)
    {
        parse_youtube_description(desc, &mut d);
    }

    d
}

/// Extracts distributor/label, copyright, release date, and structured
/// `Role: Name` credits from YouTube auto-generated / Music descriptions.
pub fn parse_youtube_description(desc: &str, out: &mut TrackDetails) {
    let mut credits_order: Vec<String> = Vec::new();
    let mut credits_map: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let mut extra_lines: Vec<String> = Vec::new();
    let mut saw_provided = false;

    for raw in desc.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("Auto-generated by YouTube.") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Provided to YouTube by ") {
            saw_provided = true;
            let label = rest.trim();
            if !label.is_empty() && out.label.is_none() {
                out.label = Some(label.to_string());
            }
            continue;
        }
        if line.starts_with('℗') || line.starts_with("©") {
            if out.copyright.is_none() {
                out.copyright = Some(line.to_string());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Released on:") {
            let date = rest.trim();
            if !date.is_empty() {
                out.release_date = Some(date.to_string());
            }
            continue;
        }
        if let Some((role_raw, person_raw)) = split_credit_line(line) {
            if !role_raw.eq_ignore_ascii_case("Unknown") {
                let entry = credits_map.entry(role_raw.to_string()).or_insert_with(|| {
                    credits_order.push(role_raw.to_string());
                    Vec::new()
                });
                if !entry.iter().any(|n| n.eq_ignore_ascii_case(person_raw)) {
                    entry.push(person_raw.to_string());
                }
            }
            continue;
        }
        // In auto-generated descriptions, the first couple of lines repeat
        // "Title · Artist" and "Album"; skip those duplicates when present.
        if saw_provided && extra_lines.is_empty() && line.contains(" · ") {
            continue;
        }
        extra_lines.push(line.to_string());
    }

    for role in credits_order {
        if let Some(names) = credits_map.remove(&role) {
            out.credits.push((role, names.join(", ")));
        }
    }

    // If it was an auto-generated music track with structured credits and only
    // 1 short leftover line (the repeated album title), skip redundant notes.
    if !(saw_provided && !out.credits.is_empty() && extra_lines.len() <= 1)
        && !extra_lines.is_empty()
    {
        let joined = extra_lines.join("\n");
        let truncated = if joined.chars().count() > 800 {
            let cut: String = joined.chars().take(800).collect();
            format!("{cut}…")
        } else {
            joined
        };
        out.description = Some(truncated);
    }
}

fn split_credit_line(line: &str) -> Option<(&str, &str)> {
    let (role, name) = line.split_once(':')?;
    let role = role.trim();
    let name = name.trim();
    if role.is_empty() || name.is_empty() {
        return None;
    }
    // Avoid misclassifying URLs ("https://...") or timestamps ("1:23 ...") as credits.
    if name.starts_with("//") || role.len() > 36 || role.contains("http") {
        return None;
    }
    if role.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    // Credit roles are short capitalized words/phrases (e.g. "Producer", "Mixing Engineer", "Guitar, Vocals").
    let first = role.chars().next()?;
    if !first.is_uppercase() {
        return None;
    }
    if !role
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | ',' | '-' | '/' | '&' | '.'))
    {
        return None;
    }
    Some((role, name))
}

fn fetch_soundcloud_details(url: &str) -> crate::Result<TrackDetails> {
    let mut child = crate::tools::command(crate::tools::YTDLP)
        .args(["--dump-single-json", "--no-download", "--no-warnings", url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = stdout_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = stderr_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + YTDLP_TIMEOUT;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(crate::Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "yt-dlp metadata timeout",
            )));
        }
        thread::sleep(Duration::from_millis(25));
    };

    let stdout = out_handle.join().unwrap_or_default();
    let _stderr = err_handle.join().unwrap_or_default();
    if !status.success() {
        return Err(crate::Error::Media("yt-dlp metadata fetch failed".into()));
    }
    let root: Value = serde_json::from_slice(&stdout)
        .map_err(|err| crate::Error::Media(format!("invalid SoundCloud JSON: {err}")))?;
    Ok(parse_soundcloud_json(&root))
}

/// Parses `yt-dlp` SoundCloud track JSON into [`TrackDetails`].
pub fn parse_soundcloud_json(root: &Value) -> TrackDetails {
    TrackDetails {
        channel: str_field(root, "uploader"),
        genre: str_field(root, "genre"),
        license: str_field(root, "license"),
        release_date: str_field(root, "upload_date").map(|raw| format_yyyymmdd(&raw)),
        view_count: root.get("view_count").and_then(json_u64),
        like_count: root.get("like_count").and_then(json_u64),
        repost_count: root.get("repost_count").and_then(json_u64),
        audio_codec: str_field(root, "acodec"),
        bitrate_kbps: root
            .get("abr")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .map(|v| v.round() as u32),
        description: str_field(root, "description").map(|s| {
            if s.chars().count() > 800 {
                let cut: String = s.chars().take(800).collect();
                format!("{cut}…")
            } else {
                s
            }
        }),
        ..TrackDetails::default()
    }
}

/// Reads extended audio properties and tags from a local audio file via `lofty`.
pub fn read_local_details(path: &Path) -> crate::Result<TrackDetails> {
    let mut d = TrackDetails::default();
    if let Ok(meta) = std::fs::metadata(path) {
        d.file_size_bytes = Some(meta.len());
    }

    let tagged = lofty::read_from_path(path)
        .map_err(|err| crate::Error::Media(format!("lofty read failed: {err}")))?;

    let props = tagged.properties();
    d.audio_codec = Some(format!("{:?}", tagged.file_type()));
    d.bitrate_kbps = props.audio_bitrate().or_else(|| props.overall_bitrate());
    d.sample_rate = props.sample_rate();
    d.bit_depth = props.bit_depth();
    d.channels = props.channels();

    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
        d.genre = tag
            .genre()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        d.release_date = tag
            .date()
            .map(|dt| dt.year.to_string())
            .or_else(|| {
                tag.get_string(ItemKey::Year)
                    .or_else(|| tag.get_string(ItemKey::RecordingDate))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            });
        d.label = tag
            .get_string(ItemKey::Publisher)
            .or_else(|| tag.get_string(ItemKey::Label))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        d.copyright = tag
            .get_string(ItemKey::CopyrightMessage)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        d.description = tag
            .comment()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        for (key, role) in [
            (ItemKey::Composer, "Composer"),
            (ItemKey::Lyricist, "Lyricist"),
            (ItemKey::Conductor, "Conductor"),
            (ItemKey::Producer, "Producer"),
            (ItemKey::MixDj, "Mix / DJ"),
            (ItemKey::Remixer, "Remixer"),
            (ItemKey::Engineer, "Engineer"),
            (ItemKey::EncoderSoftware, "Encoder"),
        ] {
            let values: Vec<&str> = tag
                .get_strings(key)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !values.is_empty() {
                d.credits.push((role.to_string(), values.join(", ")));
            }
        }
    }

    Ok(d)
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn format_yyyymmdd(raw: &str) -> String {
    if raw.len() == 8 && raw.chars().all(|c| c.is_ascii_digit()) {
        format!("{}-{}-{}", &raw[0..4], &raw[4..6], &raw[6..8])
    } else {
        raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_agent_uses_native_tls_provider() {
        let cfg = details_agent_config();
        assert_eq!(cfg.tls_config().provider(), TlsProvider::NativeTls);
    }

    #[test]
    fn parses_youtube_player_json_and_structured_credits() {
        let sample = serde_json::json!({
            "videoDetails": {
                "title": "Change (In the House of Flies)",
                "author": "Deftones",
                "viewCount": "114054786",
                "shortDescription": "Provided to YouTube by Rhino\n\nChange (In the House of Flies) · Deftones\n\nWhite Pony\n\n℗ 2000 Maverick Recording Company\n\nProducer: Terry Date\nWriter: Abe Cunningham\nWriter: Chino Moreno\nUnknown: Frank Delgado\n\nAuto-generated by YouTube."
            },
            "microformat": {
                "playerMicroformatRenderer": {
                    "ownerChannelName": "Deftones",
                    "likeCount": "1287881",
                    "publishDate": "2014-11-07T18:32:15-08:00",
                    "category": "Music"
                }
            }
        });

        let d = parse_youtube_player_json(&sample);
        assert_eq!(d.channel.as_deref(), Some("Deftones"));
        assert_eq!(d.view_count, Some(114_054_786));
        assert_eq!(d.like_count, Some(1_287_881));
        assert_eq!(d.genre.as_deref(), Some("Music"));
        assert_eq!(d.release_date.as_deref(), Some("2014-11-07"));
        assert_eq!(d.label.as_deref(), Some("Rhino"));
        assert_eq!(d.copyright.as_deref(), Some("℗ 2000 Maverick Recording Company"));
        assert_eq!(
            d.credits,
            vec![
                ("Producer".to_string(), "Terry Date".to_string()),
                ("Writer".to_string(), "Abe Cunningham, Chino Moreno".to_string()),
            ]
        );
        assert!(d.description.is_none());
    }

    #[test]
    fn parses_soundcloud_metadata_json() {
        let sample = serde_json::json!({
            "uploader": "Haunuva",
            "genre": "Synthwave",
            "upload_date": "20221227",
            "view_count": 6144619,
            "like_count": 81041,
            "repost_count": 551,
            "license": "all-rights-reserved",
            "acodec": "mp4a.40.2",
            "abr": 96.0,
            "description": "Chill synthwave edit"
        });
        let d = parse_soundcloud_json(&sample);
        assert_eq!(d.channel.as_deref(), Some("Haunuva"));
        assert_eq!(d.genre.as_deref(), Some("Synthwave"));
        assert_eq!(d.release_date.as_deref(), Some("2022-12-27"));
        assert_eq!(d.view_count, Some(6_144_619));
        assert_eq!(d.like_count, Some(81_041));
        assert_eq!(d.repost_count, Some(551));
        assert_eq!(d.bitrate_kbps, Some(96));
        assert_eq!(d.description.as_deref(), Some("Chill synthwave edit"));
    }
}
