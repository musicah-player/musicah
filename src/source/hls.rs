//! HLS VOD source (fragmented MP4 segments), as served by SoundCloud.
//!
//! Verified live: SoundCloud media playlists are HLS v7
//! VOD with `#EXT-X-MAP` (fMP4 init segment), ~10 s `.m4s` AAC segments, no
//! encryption, absolute signed URLs.
//!
//! Symphonia's MP4 reader needs the total length when it opens the stream
//! (it seeks to the end) and seeks inside fragmented MP4 by reading every
//! byte before the target (both verified). Streaming segment by segment would
//! therefore gain nothing: [`open`] downloads the playlist and all segments
//! ([`PARALLEL`] at a time, with retries) and returns `init ++ seg0 ++ …` as
//! one in-memory buffer (never on disk). A SoundCloud track is 3–5 MB.
//!
//! Unsupported on purpose (clear `Error::Unsupported`): master playlists,
//! live playlists, encryption, byte ranges, segments without `EXT-X-MAP`.

use std::io::Cursor;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use ureq::Agent;

use super::http::{MAX_LEN, MAX_RETRIES, NetError, agent, backoff};
use crate::error::{Error, Result};
use crate::types::HttpStream;

/// Segments downloaded at the same time.
pub const PARALLEL: usize = 4;

/// A parsed HLS media playlist.
#[derive(Clone, Debug, PartialEq)]
pub struct Playlist {
    /// Absolute URL of the fMP4 init segment.
    pub init: String,
    /// Absolute URLs of the media segments, in order.
    pub segments: Vec<String>,
    /// Sum of the `#EXTINF` durations.
    pub duration: Duration,
}

/// Parses an HLS media playlist. Relative URIs are resolved against `base_url`.
pub fn parse_playlist(text: &str, base_url: &str) -> Result<Playlist> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    if lines.next() != Some("#EXTM3U") {
        return Err(Error::Media("not an HLS playlist (missing #EXTM3U)".into()));
    }
    let mut init = None;
    let mut segments = Vec::new();
    let mut seconds = 0.0f64;
    let mut pending_duration = None;
    let mut ended = false;
    for line in lines {
        if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            if attribute(attrs, "BYTERANGE").is_some() {
                return Err(Error::Unsupported("HLS init segment with BYTERANGE"));
            }
            let uri = attribute(attrs, "URI")
                .ok_or_else(|| Error::Media("#EXT-X-MAP without URI".into()))?;
            init = Some(resolve(base_url, &uri));
        } else if let Some(v) = line.strip_prefix("#EXTINF:") {
            let d: f64 = v
                .split(',')
                .next()
                .and_then(|d| d.trim().parse().ok())
                .filter(|d: &f64| d.is_finite() && *d >= 0.0)
                .ok_or_else(|| Error::Media(format!("bad #EXTINF: {v}")))?;
            pending_duration = Some(d);
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            if attribute(attrs, "METHOD").as_deref() != Some("NONE") {
                return Err(Error::Unsupported("encrypted HLS"));
            }
        } else if line.starts_with("#EXT-X-STREAM-INF") {
            return Err(Error::Unsupported(
                "HLS master playlist (a media playlist is needed)",
            ));
        } else if line.starts_with("#EXT-X-BYTERANGE") {
            return Err(Error::Unsupported("HLS segments with BYTERANGE"));
        } else if line == "#EXT-X-ENDLIST" {
            ended = true;
        } else if line.starts_with('#') {
            // Other tags (VERSION, TARGETDURATION, MEDIA-SEQUENCE, …) are irrelevant here.
        } else {
            let d = pending_duration
                .take()
                .ok_or_else(|| Error::Media("HLS segment without #EXTINF".into()))?;
            seconds += d;
            segments.push(resolve(base_url, line));
        }
    }
    if !ended {
        return Err(Error::Unsupported("live HLS playlist (no #EXT-X-ENDLIST)"));
    }
    let init = init.ok_or(Error::Unsupported(
        "HLS without fMP4 init segment (#EXT-X-MAP)",
    ))?;
    if segments.is_empty() {
        return Err(Error::Media("HLS playlist without segments".into()));
    }
    let duration = Duration::try_from_secs_f64(seconds)
        .map_err(|_| Error::Media("invalid HLS segment durations".into()))?;
    Ok(Playlist {
        init,
        segments,
        duration,
    })
}

/// Value of `NAME=value` or `NAME="value"` in an attribute list.
fn attribute(attrs: &str, name: &str) -> Option<String> {
    let mut rest = attrs;
    while !rest.is_empty() {
        let (key, after) = rest.split_once('=')?;
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let end = quoted.find('"')?;
            (&quoted[..end], quoted[end + 1..].trim_start_matches(','))
        } else {
            match after.split_once(',') {
                Some((v, n)) => (v, n),
                None => (after, ""),
            }
        };
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value.to_string());
        }
        rest = next;
    }
    None
}

/// Resolves a playlist URI against the playlist URL.
fn resolve(base: &str, uri: &str) -> String {
    if uri.contains("://") {
        return uri.to_string();
    }
    let base = base.split(['?', '#']).next().unwrap_or(base);
    if uri.starts_with('/') {
        // scheme://host + absolute path
        let host_end = base.find("://").map_or(0, |i| i + 3);
        let path_start = base[host_end..]
            .find('/')
            .map_or(base.len(), |i| host_end + i);
        format!("{}{}", &base[..path_start], uri)
    } else {
        let dir_end = base.rfind('/').map_or(base.len(), |i| i + 1);
        format!("{}{}", &base[..dir_end], uri)
    }
}

// ---------------------------------------------------------------------------
// Network

/// One whole GET, with retries for transient errors.
fn get(
    agent: &Agent,
    url: &str,
    headers: &[(String, String)],
    limit: u64,
) -> std::result::Result<Vec<u8>, NetError> {
    let mut attempt = 0;
    loop {
        let mut req = agent.get(url);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let outcome = match req.call() {
            Err(e) => Err(e.to_string()),
            Ok(resp) => match resp.status().as_u16() {
                200 => resp
                    .into_body()
                    .into_with_config()
                    .limit(limit)
                    .read_to_vec()
                    .map_err(|e| e.to_string()),
                401 | 403 | 410 => return Err(NetError::Expired),
                429 | 500..=599 => Err(format!("HTTP status {}", resp.status().as_u16())),
                other => return Err(NetError::Status(other)),
            },
        };
        match outcome {
            Ok(bytes) => return Ok(bytes),
            Err(msg) => {
                attempt += 1;
                if attempt > MAX_RETRIES {
                    return Err(NetError::Network(msg));
                }
                thread::sleep(backoff(attempt));
            }
        }
    }
}

/// Downloads all `urls`, [`PARALLEL`] at a time; results keep the order.
fn fetch_all(
    agent: &Agent,
    urls: &[String],
    headers: &[(String, String)],
) -> std::result::Result<Vec<Vec<u8>>, NetError> {
    let next = AtomicUsize::new(0);
    let total = AtomicU64::new(0);
    let failure: Mutex<Option<NetError>> = Mutex::new(None);
    let results: Mutex<Vec<Option<Vec<u8>>>> = Mutex::new(vec![None; urls.len()]);
    thread::scope(|scope| {
        for _ in 0..PARALLEL.min(urls.len()) {
            scope.spawn(|| {
                loop {
                    if failure.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                        return;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(url) = urls.get(i) else { return };
                    let outcome = get(agent, url, headers, MAX_LEN).and_then(|bytes| {
                        if total.fetch_add(bytes.len() as u64, Ordering::Relaxed)
                            + bytes.len() as u64
                            > MAX_LEN
                        {
                            Err(NetError::Other(
                                "HLS track too large to buffer in RAM".into(),
                            ))
                        } else {
                            Ok(bytes)
                        }
                    });
                    match outcome {
                        Ok(bytes) => {
                            results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(bytes)
                        }
                        Err(e) => {
                            failure
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get_or_insert(e);
                            return;
                        }
                    }
                }
            });
        }
    });
    if let Some(e) = failure.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(e);
    }
    Ok(results
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .map(|r| r.expect("every part fetched"))
        .collect())
}

/// Opens an HLS VOD stream: downloads the playlist and every segment
/// (blocking) and returns them as one in-memory stream, with the duration
/// from `#EXTINF`. An expired URL gives [`Error::StreamExpired`].
pub fn open(stream: &HttpStream) -> Result<(Cursor<Vec<u8>>, Duration)> {
    let agent = agent();
    let text = get(&agent, &stream.url, &stream.headers, 4 * 1024 * 1024).map_err(Error::from)?;
    let text =
        String::from_utf8(text).map_err(|_| Error::Media("HLS playlist is not UTF-8".into()))?;
    let playlist = parse_playlist(&text, &stream.url)?;
    let mut urls = Vec::with_capacity(playlist.segments.len() + 1);
    urls.push(playlist.init);
    urls.extend(playlist.segments);
    let parts = fetch_all(&agent, &urls, &stream.headers).map_err(Error::from)?;
    let mut data = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for part in parts {
        data.extend_from_slice(&part);
    }
    Ok((Cursor::new(data), playlist.duration))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Structure of a real SoundCloud playlist, tokens removed.
    const SOUNDCLOUD: &str = "#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:10
#EXT-X-MEDIA-SEQUENCE:0
#EXT-X-PLAYLIST-TYPE:VOD
#EXT-X-MAP:URI=\"https://cdn.example/t/aac_96k/x/init.mp4?expires=1&Policy=p\"
#EXTINF:10.007800,
https://cdn.example/t/aac_96k/x/data000.m4s?expires=1&Policy=p
#EXTINF:9.984580,
https://cdn.example/t/aac_96k/x/data001.m4s?expires=1&Policy=p
#EXTINF:1.230658,
https://cdn.example/t/aac_96k/x/data002.m4s?expires=1&Policy=p
#EXT-X-ENDLIST
";

    #[test]
    fn parses_soundcloud_style_playlist() {
        let p = parse_playlist(
            SOUNDCLOUD,
            "https://cdn.example/t/aac_96k/x/playlist.m3u8?x=1",
        )
        .unwrap();
        assert_eq!(
            p.init,
            "https://cdn.example/t/aac_96k/x/init.mp4?expires=1&Policy=p"
        );
        assert_eq!(p.segments.len(), 3);
        assert!(p.segments[2].ends_with("data002.m4s?expires=1&Policy=p"));
        assert!((p.duration.as_secs_f64() - 21.223038).abs() < 1e-6);
    }

    #[test]
    fn resolves_relative_uris() {
        let base = "https://h.example/a/b/list.m3u8?token=1";
        assert_eq!(resolve(base, "seg1.m4s"), "https://h.example/a/b/seg1.m4s");
        assert_eq!(
            resolve(base, "/root/seg.m4s"),
            "https://h.example/root/seg.m4s"
        );
        assert_eq!(
            resolve(base, "https://o.example/s.m4s"),
            "https://o.example/s.m4s"
        );
    }

    #[test]
    fn rejects_what_is_not_supported() {
        let unsupported = |text: &str| {
            matches!(
                parse_playlist(text, "http://h/x.m3u8"),
                Err(Error::Unsupported(_))
            )
        };
        let body = "#EXT-X-MAP:URI=\"i.mp4\"\n#EXTINF:1,\ns.m4s\n";
        assert!(
            unsupported(&format!("#EXTM3U\n{body}")),
            "live (no ENDLIST)"
        );
        assert!(unsupported(&format!(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n{body}#EXT-X-ENDLIST"
        )));
        assert!(unsupported(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n"
        ));
        assert!(
            unsupported("#EXTM3U\n#EXTINF:1,\ns.ts\n#EXT-X-ENDLIST"),
            "no init segment"
        );
        assert!(unsupported(&format!(
            "#EXTM3U\n#EXT-X-BYTERANGE:10@0\n{body}#EXT-X-ENDLIST"
        )));
        let ok = parse_playlist(
            &format!("#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n{body}#EXT-X-ENDLIST"),
            "http://h/x.m3u8",
        );
        assert!(ok.is_ok());
        assert!(matches!(
            parse_playlist("hello", "http://h/x"),
            Err(Error::Media(_))
        ));
        let endless = body.replace("#EXTINF:1,", "#EXTINF:1e300,");
        let endless = parse_playlist(
            &format!("#EXTM3U\n{endless}#EXT-X-ENDLIST"),
            "http://h/x.m3u8",
        );
        assert!(matches!(endless, Err(Error::Media(_))));
    }

    #[test]
    fn attributes() {
        assert_eq!(
            attribute("URI=\"a,b.mp4\",BYTERANGE=\"5@0\"", "byterange").as_deref(),
            Some("5@0")
        );
        assert_eq!(attribute("METHOD=NONE", "METHOD").as_deref(), Some("NONE"));
        assert_eq!(attribute("METHOD=NONE", "URI"), None);
    }
}
