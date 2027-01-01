use std::path::Path;
use std::time::Duration;

use super::parse::{extract_expiry, parse_resolved_json, parse_search_json};
use super::process::classify_failure;
use super::*;
use crate::Error;
use crate::temp_dir::TempDir;
use crate::types::{GainInfo, HttpStream, MediaInput, SourceKind, TrackRef};

const YOUTUBE_WITH_OPUS: &str = r#"
    {
      "id": "aB3-xY_7zQ9",
      "title": "Evening Glass",
      "track": "Evening Glass",
      "artist": "Vetro",
      "album": "Glass Weather",
      "duration": 213,
      "thumbnail": "https://i.ytimg.com/vi/aB3-xY_7zQ9/maxresdefault.jpg",
      "thumbnails": [
        {"url": "https://i.ytimg.com/vi/aB3-xY_7zQ9/default.jpg", "width": 120, "height": 90},
        {"url": "https://i.ytimg.com/vi/aB3-xY_7zQ9/maxresdefault.jpg", "width": 1280, "height": 720}
      ],
      "webpage_url": "https://www.youtube.com/watch?v=aB3-xY_7zQ9",
      "formats": [
        {
          "format_id": "251",
          "ext": "webm",
          "acodec": "opus",
          "vcodec": "none",
          "protocol": "https",
          "abr": 130.5,
          "filesize": 3456789,
          "filesize_approx": 9999999,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100000&foo=1",
          "http_headers": {
            "User-Agent": "Mozilla/5.0",
            "Accept": "*/*"
          }
        },
        {
          "format_id": "140",
          "ext": "m4a",
          "acodec": "mp4a.40.2",
          "vcodec": "none",
          "protocol": "https",
          "abr": 128.0,
          "filesize": 3000000,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100000&foo=2",
          "http_headers": {"User-Agent": "Mozilla/5.0"}
        },
        {
          "format_id": "18",
          "ext": "mp4",
          "acodec": "mp4a.40.2",
          "vcodec": "avc1.42001E",
          "protocol": "https",
          "abr": 96.0,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100000&foo=3"
        }
      ]
    }
    "#;

const YOUTUBE_WITHOUT_OPUS: &str = r#"
    {
      "id": "aaaaaaaaaaa",
      "title": "Only AAC",
      "duration": 100,
      "webpage_url": "https://www.youtube.com/watch?v=aaaaaaaaaaa",
      "formats": [
        {
          "format_id": "140",
          "ext": "m4a",
          "acodec": "mp4a.40.2",
          "vcodec": "none",
          "protocol": "https",
          "abr": 128.0,
          "filesize": 2000000,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100001"
        },
        {
          "format_id": "18",
          "ext": "mp4",
          "acodec": "mp4a.40.2",
          "vcodec": "avc1.42001E",
          "protocol": "https",
          "abr": 96.0,
          "url": "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100001"
        }
      ]
    }
    "#;

const SOUNDCLOUD_PROGRESSIVE_AND_HLS: &str = r#"
    {
      "id": "123456",
      "title": "Underground Track",
      "uploader": "Some Artist",
      "duration": 180.5,
      "webpage_url": "https://soundcloud.com/some-artist/underground-track",
      "formats": [
        {
          "format_id": "hls_mp3",
          "ext": "mp3",
          "acodec": "mp3",
          "vcodec": "none",
          "protocol": "m3u8_native",
          "url": "https://cf-media.sndcdn.com/abc/playlist.m3u8"
        },
        {
          "format_id": "http_mp3",
          "ext": "mp3",
          "acodec": "mp3",
          "vcodec": "none",
          "protocol": "https",
          "filesize": 4321000,
          "url": "https://cf-media.sndcdn.com/abc/stream.mp3",
          "http_headers": {"User-Agent": "Mozilla/5.0"}
        }
      ]
    }
    "#;

const HLS_ONLY: &str = r#"
    {
      "id": "hls-only",
      "title": "HLS Only",
      "webpage_url": "https://soundcloud.com/some-artist/hls-only",
      "url": "https://cf-media.sndcdn.com/abc/playlist.m3u8?foo=1",
      "ext": "mp3",
      "protocol": "m3u8_native",
      "http_headers": {},
      "formats": [
        {
          "format_id": "hls_mp3",
          "ext": "mp3",
          "acodec": "mp3",
          "vcodec": "none",
          "protocol": "m3u8_native",
          "url": "https://cf-media.sndcdn.com/abc/playlist.m3u8"
        }
      ]
    }
    "#;

const YOUTUBE_SEARCH: &str = r#"
    {
      "_type": "playlist",
      "entries": [
        {
          "_type": "url",
          "id": "aB3-xY_7zQ9",
          "title": "First Result",
          "duration": 213,
          "uploader": "Artist A",
          "thumbnails": [
            {"url": "https://i.ytimg.com/vi/aB3-xY_7zQ9/default.jpg", "width": 120, "height": 90}
          ]
        },
        {
          "_type": "url",
          "id": "aaaaaaaaaaa",
          "webpage_url": "https://www.youtube.com/watch?v=aaaaaaaaaaa",
          "duration": null
        },
        {
          "_type": "url",
          "title": "No identifier"
        }
      ]
    }
    "#;

const SOUNDCLOUD_SEARCH: &str = r#"
    {
      "_type": "playlist",
      "entries": [
        {
          "id": "1",
          "title": "SC First",
          "webpage_url": "https://soundcloud.com/artist/sc-first",
          "url": "https://api.soundcloud.com/tracks/1",
          "duration": 200.0,
          "view_count": 3660841,
          "uploader": "SC Artist"
        },
        {
          "id": "2",
          "webpage_url": "https://soundcloud.com/artist/no-title",
          "url": "https://api.soundcloud.com/tracks/2"
        },
        {
          "id": "3",
          "title": "Only API URL",
          "url": "https://api.soundcloud.com/tracks/3"
        },
        {
          "id": "4",
          "title": "No Duration",
          "webpage_url": "https://soundcloud.com/artist/no-duration"
        }
      ]
    }
    "#;

fn http(resolved: &ResolvedTrack) -> &HttpStream {
    match &resolved.input {
        MediaInput::Http(stream) => stream,
        other => panic!("expected a progressive HTTP stream, got {other:?}"),
    }
}

#[test]
fn resolves_youtube_preferring_opus_251() {
    let resolved = parse_resolved_json(YOUTUBE_WITH_OPUS).unwrap();

    assert_eq!(
        resolved.info.track_ref,
        TrackRef::YouTube("aB3-xY_7zQ9".to_string())
    );
    assert_eq!(resolved.info.title, "Evening Glass");
    assert_eq!(resolved.info.artist.as_deref(), Some("Vetro"));
    assert_eq!(resolved.info.album.as_deref(), Some("Glass Weather"));
    assert_eq!(resolved.info.duration, Some(Duration::from_secs(213)));
    assert_eq!(
        resolved.info.cover.as_deref(),
        Some("https://i.ytimg.com/vi/aB3-xY_7zQ9/maxresdefault.jpg")
    );
    assert_eq!(resolved.info.gain, GainInfo::default());

    assert_eq!(http(&resolved).container_hint.as_deref(), Some("webm"));
    assert_eq!(http(&resolved).content_length, Some(3_456_789));
    assert_eq!(http(&resolved).expires_at, Some(1_797_100_000));
    assert_eq!(
        http(&resolved).headers,
        vec![
            ("Accept".to_string(), "*/*".to_string()),
            ("User-Agent".to_string(), "Mozilla/5.0".to_string()),
        ]
    );
    assert!(http(&resolved).url.contains("expire=1797100000"));
}

#[test]
fn falls_back_to_aac_140_without_opus() {
    let resolved = parse_resolved_json(YOUTUBE_WITHOUT_OPUS).unwrap();

    assert_eq!(http(&resolved).container_hint.as_deref(), Some("m4a"));
    assert_eq!(http(&resolved).content_length, Some(2_000_000));
    assert!(http(&resolved).url.contains("foo") || http(&resolved).url.contains("expire"));
    assert_eq!(
        resolved.info.track_ref,
        TrackRef::YouTube("aaaaaaaaaaa".to_string())
    );
}

#[test]
fn soundcloud_prefers_progressive_http_over_hls() {
    let resolved = parse_resolved_json(SOUNDCLOUD_PROGRESSIVE_AND_HLS).unwrap();

    assert_eq!(
        resolved.info.track_ref,
        TrackRef::SoundCloud("https://soundcloud.com/some-artist/underground-track".to_string())
    );
    assert_eq!(
        http(&resolved).url,
        "https://cf-media.sndcdn.com/abc/stream.mp3"
    );
    assert_eq!(http(&resolved).container_hint.as_deref(), Some("mp3"));
    assert_eq!(http(&resolved).content_length, Some(4_321_000));
    assert_eq!(resolved.info.artist.as_deref(), Some("Some Artist"));
    assert_eq!(resolved.info.duration, Some(Duration::from_millis(180_500)));
}

#[test]
fn hls_only_streams_resolve_to_hls_input() {
    let resolved = parse_resolved_json(HLS_ONLY).unwrap();
    assert!(
        matches!(resolved.input, MediaInput::Hls(_)),
        "{:?}",
        resolved.input
    );
}

/// Real `yt-dlp -J` output for a SoundCloud track,
/// reduced to the relevant fields, with tokens removed.
const SOUNDCLOUD_REAL_HLS: &str = r#"{
  "id": "1000000001",
  "title": "Night Drive ( Slowed )",
  "uploader": "Some Artist",
  "duration": 261.247,
  "webpage_url": "https://soundcloud.com/some-artist/night-drive-slowed",
  "extractor": "soundcloud",
  "extractor_key": "Soundcloud",
  "format_id": "hls_aac_96k",
  "protocol": "m3u8_native",
  "ext": "m4a",
  "acodec": "mp4a.40.2",
  "vcodec": "none",
  "abr": 96,
  "url": "https://playback.example/TOKEN/aac_96k/00000000-0000-4000-8000-000000000001/playlist.m3u8?expires=1&Policy=REDACTED",
  "http_headers": {
    "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/153.0.0.0 Safari/537.36",
    "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
    "Accept-Language": "en-us,en;q=0.5",
    "Sec-Fetch-Mode": "navigate"
  },
  "formats": [
    {
      "format_id": "hls_aac_96k",
      "protocol": "m3u8_native",
      "ext": "m4a",
      "acodec": "mp4a.40.2",
      "vcodec": "none",
      "abr": 96,
      "url": "https://playback.example/TOKEN/aac_96k/00000000-0000-4000-8000-000000000001/playlist.m3u8?expires=1&Policy=REDACTED"
    }
  ]
}"#;

#[test]
fn real_soundcloud_track_resolves_to_hls() {
    let resolved = parse_resolved_json(SOUNDCLOUD_REAL_HLS).unwrap();
    assert_eq!(
        resolved.info.track_ref,
        TrackRef::SoundCloud("https://soundcloud.com/some-artist/night-drive-slowed".into())
    );
    assert_eq!(resolved.info.artist.as_deref(), Some("Some Artist"));
    let MediaInput::Hls(stream) = &resolved.input else {
        panic!("expected HLS: {:?}", resolved.input)
    };
    assert!(
        stream
            .url
            .ends_with("playlist.m3u8?expires=1&Policy=REDACTED")
    );
    assert_eq!(stream.content_length, None);
    assert_eq!(stream.container_hint.as_deref(), Some("m4a"));
    assert!(stream.headers.iter().any(|(k, _)| k == "User-Agent"));
}

#[test]
fn parses_youtube_search_without_stream_urls() {
    let tracks = parse_search_json(YOUTUBE_SEARCH, SourceKind::YouTube).unwrap();

    assert_eq!(tracks.len(), 2);
    assert_eq!(
        tracks[0].track_ref,
        TrackRef::YouTube("aB3-xY_7zQ9".to_string())
    );
    assert_eq!(tracks[0].title, "First Result");
    assert_eq!(tracks[0].duration, Some(Duration::from_secs(213)));
    assert_eq!(tracks[0].artist.as_deref(), Some("Artist A"));
    assert_eq!(
        tracks[1].title,
        "https://www.youtube.com/watch?v=aaaaaaaaaaa"
    );
    assert_eq!(tracks[1].duration, None);
    for track in &tracks {
        match &track.track_ref {
            TrackRef::YouTube(id) => assert!(!id.contains("googlevideo.com")),
            other => panic!("unexpected track reference: {other:?}"),
        }
    }
}

#[test]
fn parses_soundcloud_search_with_missing_fields() {
    let tracks = parse_search_json(SOUNDCLOUD_SEARCH, SourceKind::SoundCloud).unwrap();

    assert_eq!(tracks.len(), 4);
    assert_eq!(
        tracks[0].track_ref,
        TrackRef::SoundCloud("https://soundcloud.com/artist/sc-first".to_string())
    );
    assert_eq!(tracks[0].duration, Some(Duration::from_secs(200)));
    assert_eq!(tracks[1].title, "https://soundcloud.com/artist/no-title");
    assert_eq!(tracks[1].duration, None);
    assert_eq!(
        tracks[2].track_ref,
        TrackRef::SoundCloud("https://api.soundcloud.com/tracks/3".to_string())
    );
    assert_eq!(tracks[3].duration, None);
    for track in &tracks {
        match &track.track_ref {
            TrackRef::SoundCloud(url) => {
                assert!(!url.contains("cf-media"));
                assert!(!url.contains("googlevideo"));
            }
            other => panic!("unexpected track reference: {other:?}"),
        }
        assert!(!track.title.is_empty());
    }
    assert_eq!(tracks[0].online_plays, Some(3_660_841));
    assert_eq!(tracks[1].online_plays, None);
}

#[test]
fn extracts_expire_timestamp() {
    assert_eq!(
        extract_expiry(
            "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=1797100000&foo=1"
        ),
        Some(1_797_100_000)
    );
    assert_eq!(
        extract_expiry(
            "https://rr1---sn-abc.googlevideo.com/videoplayback?foo=1&expire=1797100000"
        ),
        Some(1_797_100_000)
    );
    assert_eq!(
        extract_expiry("https://rr1---sn-abc.googlevideo.com/videoplayback?foo=1"),
        None
    );
    assert_eq!(
        extract_expiry("https://rr1---sn-abc.googlevideo.com/videoplayback?expire=not-a-number"),
        None
    );
    assert_eq!(
        extract_expiry(
            "https://rr1---sn-abc.googlevideo.com/videoplayback?expire=999999999999999999999999"
        ),
        None
    );
}

#[test]
fn a_missing_ytdlp_is_reported() {
    let ytdlp = YtDlp {
        binary: "definitely-nonexistent-ytdlp-bin".to_string(),
        ..YtDlp::default()
    };

    let result = ytdlp.resolve_with_fallback(&TrackRef::YouTube("aB3-xY_7zQ9".to_string()), false);
    assert!(matches!(result, Err(Error::NoYtDlp(_))));
}

#[test]
fn retry_policy_backoff_fallback_and_classification() {
    assert_eq!(stream_retry_backoff(1), Duration::ZERO);
    assert!(stream_retry_backoff(2) < stream_retry_backoff(3));
    assert!(stream_retry_backoff(3) < stream_retry_backoff(4));
    assert!(stream_retry_backoff(4) < stream_retry_backoff(5));

    // 5 attempts: primary format on 1..=3, fallback on 4..=5.
    assert!(!use_fallback_format_for_attempt(1, 5));
    assert!(!use_fallback_format_for_attempt(2, 5));
    assert!(!use_fallback_format_for_attempt(3, 5));
    assert!(use_fallback_format_for_attempt(4, 5));
    assert!(use_fallback_format_for_attempt(5, 5));
    assert!(!use_fallback_format_for_attempt(1, 1));

    let yt = TrackRef::YouTube("aB3-xY_7zQ9".into());
    assert_eq!(
        target_url_and_format_with_fallback(&yt, false).unwrap().1,
        YOUTUBE_FORMAT
    );
    assert_eq!(
        target_url_and_format_with_fallback(&yt, true).unwrap().1,
        YOUTUBE_FALLBACK_FORMAT
    );
}

#[test]
fn failures_have_a_kind() {
    use crate::Error;
    type Kind = fn(&Error) -> bool;
    let cases: &[(&str, Kind, bool)] = &[
        (
            "ERROR: Signature extraction failed",
            |e| matches!(e, Error::YtDlp(_)),
            true,
        ),
        (
            "ERROR: Requested format is not available",
            |e| matches!(e, Error::YtDlp(_)),
            true,
        ),
        (
            "ERROR: Sign in to confirm your age",
            |e| matches!(e, Error::AgeRestricted),
            false,
        ),
        (
            "ERROR: This track is DRM protected",
            |e| matches!(e, Error::Protected),
            false,
        ),
        (
            "Failed to resolve 'www.youtube.com'",
            |e| matches!(e, Error::Offline(_)),
            true,
        ),
        (
            "ERROR: Video unavailable",
            |e| matches!(e, Error::Unavailable(_)),
            false,
        ),
        (
            "ERROR: This video is unavailable",
            |e| matches!(e, Error::Unavailable(_)),
            false,
        ),
        (
            "ERROR: HTTP Error 429: Too Many Requests",
            |e| matches!(e, Error::Limited(_)),
            false,
        ),
        (
            "ERROR: [youtube] x: Sign in to confirm you’re not a bot. Use --cookies",
            |e| matches!(e, Error::Limited(_)),
            false,
        ),
        (
            "ERROR: [youtube] x: Video unavailable. This content isn't available, try again \
             later. The current session has been rate-limited by YouTube for up to an hour",
            |e| matches!(e, Error::Limited(_)),
            false,
        ),
    ];
    for (message, kind, retryable) in cases {
        let error = classify_failure(message);
        assert!(kind(&error), "{message}: {error:?}");
        assert_eq!(error.is_retryable(), *retryable, "{message}");
    }
}

/// Stands in for yt-dlp: writes the file of `-o` a little at a time.
/// Written by another process: a file that this one has open for writing cannot
/// run if another test starts a program in that moment.
#[cfg(unix)]
fn write_program(path: &Path, script: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut shell = Command::new("sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = shell.stdin.take().unwrap();
    input.write_all(script.as_bytes()).unwrap();
    drop(input);
    assert!(shell.wait().unwrap().success());
}

#[cfg(unix)]
fn slow_ytdlp(dir: &Path, chunks: u32) -> YtDlp {
    let script = format!(
        r#"#!/bin/sh
while [ $# -gt 0 ]; do
case "$1" in
    -o) out="${{2%.*}}.webm" ;;
    after_move:filepath) report="$2" ;;
esac
shift
done
i=0
while [ $i -lt {chunks} ]; do printf x >> "$out"; sleep 0.5; i=$((i + 1)); done
echo "$out" > "$report"
[ {chunks} -gt 0 ] || sleep 30
"#
    );
    let program = dir.join("fake-yt-dlp");
    write_program(&program, &script);
    YtDlp {
        binary: program.to_string_lossy().into_owned(),
        timeout: Duration::from_millis(1500),
    }
}

#[cfg(unix)]
#[test]
fn downloads_only_time_out_when_they_stall() {
    let dir = TempDir::new();
    let template = dir.join("track.%(ext)s").to_string_lossy().into_owned();
    let track = TrackRef::YouTube("aB3-xY_7zQ9".into());

    let slow = slow_ytdlp(&dir, 6).download(&track, &template, false, false, None);
    assert_eq!(slow.unwrap().path, dir.join("track.webm"));

    let stalled = slow_ytdlp(&dir, 0).download(&track, &template, false, false, None);
    assert!(stalled.unwrap_err().to_string().contains("timed out"));
}

/// Stands in for yt-dlp: notes how it was called, and refuses the quick way
/// with `refusal` if there is one.
#[cfg(unix)]
fn picky_ytdlp(dir: &Path, refusal: &str) -> YtDlp {
    let calls = dir.join("calls");
    let script = format!(
        r#"#!/bin/sh
case "$*" in
    *player_client*)
        echo quick >> "{calls}"
        if [ -n "{refusal}" ]; then echo "ERROR: {refusal}" >&2; exit 1; fi ;;
    *) echo usual >> "{calls}" ;;
esac
echo '{{"id":"aB3-xY_7zQ9","title":"Song","extractor_key":"Youtube","format_id":"251","ext":"webm","protocol":"https","vcodec":"none","acodec":"opus","url":"https://example.invalid/audio"}}'
"#,
        calls = calls.display()
    );
    let program = dir.join("fake-yt-dlp");
    write_program(&program, &script);
    YtDlp {
        binary: program.to_string_lossy().into_owned(),
        timeout: Duration::from_secs(10),
    }
}

#[cfg(unix)]
#[test]
fn the_quick_way_gives_up_only_when_another_may_work() {
    let track = TrackRef::YouTube("aB3-xY_7zQ9".into());
    let cases = [
        ("", true, "quick\n"),
        (
            "Sign in to confirm you are not a bot",
            true,
            "quick\nusual\n",
        ),
        ("Video unavailable", true, "quick\nusual\n"),
        ("Sign in to confirm your age", false, "quick\n"),
        ("Network is unreachable", false, "quick\n"),
    ];
    for (refusal, plays, calls) in cases {
        let dir = TempDir::new();
        let result = picky_ytdlp(&dir, refusal).resolve_quickly(&track);
        assert_eq!(result.is_ok(), plays, "{refusal}: {result:?}");
        let called = std::fs::read_to_string(dir.join("calls")).unwrap();
        assert_eq!(called, calls, "{refusal}");
    }
}

#[test]
fn the_first_good_attempt_wins() {
    type Attempt = Box<dyn FnOnce() -> crate::Result<Option<u8>> + Send>;
    let after = |ms: u64, result: crate::Result<Option<u8>>| -> Attempt {
        Box::new(move || {
            std::thread::sleep(Duration::from_millis(ms));
            result
        })
    };
    let refused = || Err(crate::Error::YtDlp("refused".into()));

    let start = std::time::Instant::now();
    let first = first_good([after(3000, Ok(Some(1))), after(0, Ok(Some(2)))]);
    assert_eq!(first.unwrap(), Some(2));
    assert!(start.elapsed() < Duration::from_secs(2), "waited for both");

    let late = first_good([after(0, refused()), after(50, Ok(Some(3)))]);
    assert_eq!(late.unwrap(), Some(3));
    assert!(first_good([after(0, refused()), after(20, Ok(None))]).is_err());
    assert_eq!(
        first_good([after(0, Ok(None)), after(0, Ok(None))]).unwrap(),
        None
    );
}

#[cfg(unix)]
#[test]
fn a_renewed_stream_is_the_same_file() {
    use std::sync::Arc;

    use crate::source::NetSource;

    /// A stream of which only the size matters.
    struct OfSize(u64);

    impl NetSource for OfSize {
        fn ready_ahead(&self, _: u64) -> bool {
            true
        }
        fn size(&self) -> u64 {
            self.0
        }
        fn on_expired(&self, _: Box<dyn Fn() + Send>) {}
        fn refresh(&self, _: HttpStream) {}
        fn give_up(&self, _: String) {}
        fn close(&self) {}
        fn closed(&self) -> bool {
            false
        }
    }

    let dir = TempDir::new();
    let program = dir.join("fake-yt-dlp");
    let script = format!(
        r#"#!/bin/sh
case "$*" in *"{YOUTUBE_FALLBACK_FORMAT}"*) size=200 ;; *) size=100 ;; esac
echo '{{"id":"aB3-xY_7zQ9","title":"Song","extractor_key":"Youtube","format_id":"251","ext":"webm","protocol":"https","vcodec":"none","acodec":"opus","url":"https://example.invalid/audio","filesize":'$size'}}'
"#
    );
    write_program(&program, &script);
    let ytdlp = YtDlp {
        binary: program.to_string_lossy().into_owned(),
        timeout: Duration::from_secs(10),
    };
    let track = TrackRef::YouTube("aB3-xY_7zQ9".into());
    let renewed = |size, attempts| {
        let refresh = StreamRefresh::new(Arc::new(OfSize(size)));
        match ytdlp.renew(&track, &refresh, attempts, || true)?.input {
            MediaInput::Http(stream) => Ok(stream.content_length),
            other => panic!("unexpected input: {other:?}"),
        }
    };
    assert_eq!(renewed(100, 1).unwrap(), Some(100));
    assert_eq!(renewed(200, 2).unwrap(), Some(200));
    let other: crate::Result<_> = renewed(300, 1);
    assert!(other.is_err());
}

#[test]
fn a_soundcloud_url_ends_with_its_policy() {
    let url = |policy: &str| {
        format!(
            "https://playback.example/a/playlist.m3u8?expires=1798669534&Policy={policy}&Signature=x"
        )
    };
    let policy = "eyJTdGF0ZW1lbnQiOlt7IlJlc291cmNlIjoiaHR0cHM6Ly9wbGF5YmFjay5leGFtcGxlL2EvcGxheWxpc3QubTN1OD9leHBpcmVzPTE3OTg2Njk1MzQiLCJDb25kaXRpb24iOnsiRGF0ZUxlc3NUaGFuIjp7IkFXUzpFcG9jaFRpbWUiOjE3OTg2NjI0NTR9fX1dfQ__";
    assert_eq!(extract_expiry(&url(policy)), Some(1_798_662_454));
    // Without knowing when it ends, it is not used twice.
    assert_eq!(extract_expiry(&url("e30_")), None);
    assert_eq!(extract_expiry(&url("not base64!")), None);
}
