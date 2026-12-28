//! Import user playlists from plain text and M3U/M3U8 files.
//!
//! This module is pure: it never touches the network and does not resolve any
//! entry. It only turns playlist lines into [`PlaylistEntry`] values that can
//! later be resolved against YouTube Music, SoundCloud, or local files.

use std::path::{Path, PathBuf};

use crate::config::{expand_tilde, home_dir};
use crate::source::scan::is_supported_audio;
use crate::types::TrackRef;

/// One parsed entry from a user playlist file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaylistEntry {
    /// A direct reference already identified (YouTube URL/ID, SoundCloud URL, HTTP URL).
    DirectRef {
        track_ref: TrackRef,
        /// Optional display title (e.g. from `#EXTINF`).
        title_hint: Option<String>,
    },
    /// A local file path (absolute or relative to the playlist directory).
    LocalPath {
        path: PathBuf,
        title_hint: Option<String>,
    },
    /// A free-text search query (e.g. `Deftones - Change`).
    SearchQuery {
        /// Cleaned query string to pass to YouTube/SoundCloud search.
        query: String,
        artist: Option<String>,
        title: Option<String>,
    },
}

/// Parses a `.txt` or `.m3u`/`.m3u8` playlist from string content.
/// `base_dir` is used to resolve relative local paths in M3U files.
pub fn parse_playlist_str(content: &str, base_dir: Option<&Path>) -> Vec<PlaylistEntry> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut entries = Vec::new();
    let mut pending_title: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if line.starts_with('#') {
            if let Some(title) = extinf_title(line) {
                pending_title = title;
            }
            continue;
        }

        let entry = strip_list_prefix(line);
        if entry.is_empty() {
            continue;
        }
        // The number of "01 - Intro.flac" belongs to the file name.
        let file = strip_bullets(line);
        let entry = if is_supported_audio(Path::new(file)) && !is_explicit(entry) {
            file
        } else {
            entry
        };

        entries.push(classify(entry, pending_title.take(), base_dir));
    }

    entries
}

/// Reads and parses a playlist file from disk.
pub fn parse_playlist_file(path: &Path) -> crate::Result<Vec<PlaylistEntry>> {
    let content = decode_text(std::fs::read(path)?);
    Ok(parse_playlist_str(&content, path.parent()))
}

/// Text in UTF-8, in UTF-16 with its mark ("Unicode" in Notepad), or in the
/// Windows-1252 of older players.
fn decode_text(bytes: Vec<u8>) -> String {
    let utf16 = |to_unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|pair| to_unit(*pair)).collect();
        String::from_utf16_lossy(&units)
    };
    if bytes.starts_with(&[0xff, 0xfe]) {
        return utf16(u16::from_le_bytes);
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return utf16(u16::from_be_bytes);
    }
    String::from_utf8(bytes)
        .unwrap_or_else(|err| err.as_bytes().iter().copied().map(windows_1252).collect())
}

/// Latin-1, with these characters in place of rarely used controls.
fn windows_1252(byte: u8) -> char {
    const FROM_0X80: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => FROM_0X80[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// Returns the title of an `#EXTINF:<secs>,<title>` line.
///
/// The outer `Option` tells whether this is an `#EXTINF` directive at all; the
/// inner one is the title, which may be missing or empty.
fn extinf_title(line: &str) -> Option<Option<String>> {
    if !line
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("#EXTINF:"))
    {
        return None;
    }

    let title = line[8..]
        .split_once(',')
        .map(|(_, title)| title.trim())
        .filter(|title| !title.is_empty())
        .map(str::to_owned);
    Some(title)
}

/// Removes leading list bullets and numbering from a plain-text entry.
fn strip_list_prefix(line: &str) -> &str {
    let mut current = line.trim();
    while let Some(rest) = strip_one_prefix(current) {
        current = rest;
    }
    current.trim()
}

fn strip_bullets(line: &str) -> &str {
    let mut current = line.trim();
    while let Some(rest) = strip_bullet(current) {
        current = rest;
    }
    current
}

/// Bullets: "- ", "* ", "• " (with any whitespace after the marker).
fn strip_bullet(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(['-', '*', '•'])?;
    rest.starts_with(char::is_whitespace).then(|| rest.trim_start())
}

fn strip_one_prefix(line: &str) -> Option<&str> {
    if let Some(rest) = strip_bullet(line) {
        return Some(rest);
    }

    // Numbering: "1. ", "01) ", and "12 - ". Requiring the separator keeps
    // artists such as "21 Savage - a lot" intact.
    let digits_end = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits_end == 0 {
        return None;
    }

    let rest = &line[digits_end..];
    for separator in ['.', ')'] {
        if let Some(after) = rest.strip_prefix(separator)
            && after.chars().next().is_some_and(char::is_whitespace)
        {
            let after = after.trim_start();
            if !after.is_empty() {
                return Some(after);
            }
        }
    }

    if let Some(after) = rest.strip_prefix(" - ") {
        let after = after.trim_start();
        if !after.is_empty() {
            return Some(after);
        }
    }

    None
}

fn classify(line: &str, title_hint: Option<String>, base_dir: Option<&Path>) -> PlaylistEntry {
    if let Some(id) = youtube_video_id(line) {
        return PlaylistEntry::DirectRef {
            track_ref: TrackRef::YouTube(id),
            title_hint,
        };
    }

    if let Some(url) = soundcloud_url(line) {
        return PlaylistEntry::DirectRef {
            track_ref: TrackRef::soundcloud(&url),
            title_hint,
        };
    }

    if has_http_scheme(line) {
        return PlaylistEntry::DirectRef {
            track_ref: TrackRef::Http(line.to_owned()),
            title_hint,
        };
    }

    if let Some(path) = file_url_path(line) {
        return PlaylistEntry::LocalPath { path, title_hint };
    }

    if is_local_path(line) {
        return PlaylistEntry::LocalPath {
            path: resolve_local_path(line, base_dir),
            title_hint,
        };
    }

    let (artist, title) = split_artist_title(line);
    let query = match (&artist, &title) {
        (Some(artist), Some(title)) => format!("{artist} - {title}"),
        _ => line.to_owned(),
    };

    PlaylistEntry::SearchQuery {
        query,
        artist,
        title,
    }
}

fn has_http_scheme(line: &str) -> bool {
    line.get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
        || line
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
}

fn strip_http_scheme(line: &str) -> &str {
    if line
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        &line[8..]
    } else if line
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        &line[7..]
    } else {
        line
    }
}

fn youtube_video_id(line: &str) -> Option<String> {
    let rest = strip_http_scheme(line);
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if host_end == 0 {
        return None;
    }

    let host = rest[..host_end].trim_end_matches('.');
    let host_lower = host.to_ascii_lowercase();
    let host = host_lower.strip_prefix("www.").unwrap_or(&host_lower);
    let after_host = &rest[host_end..];

    if host == "youtu.be" {
        let path = after_host.strip_prefix('/')?;
        let id = path.split(['/', '?', '#']).next().unwrap_or_default();
        return valid_video_id(id).map(str::to_owned);
    }

    if host == "youtube.com" || host.ends_with(".youtube.com") {
        let path = after_host.strip_prefix('/').unwrap_or(after_host);

        if let Some(rest) = path.strip_prefix("watch")
            && let Some((_, query)) = rest.split_once('?')
            && let Some(id) = query_param(query, "v")
        {
            return valid_video_id(id).map(str::to_owned);
        }

        for prefix in ["shorts/", "embed/", "live/"] {
            if let Some(rest) = path.strip_prefix(prefix) {
                let id = rest.split(['/', '?', '#']).next().unwrap_or_default();
                return valid_video_id(id).map(str::to_owned);
            }
        }

        if let Some(query) = after_host.strip_prefix('?')
            && let Some(id) = query_param(query, "v")
        {
            return valid_video_id(id).map(str::to_owned);
        }
    }

    None
}

fn valid_video_id(id: &str) -> Option<&str> {
    (id.len() == 11
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'))
    .then_some(id)
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split(['&', '#']).find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn soundcloud_url(line: &str) -> Option<String> {
    if !has_http_scheme(line) {
        return None;
    }

    let rest = strip_http_scheme(line);
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if host_end == 0 {
        return None;
    }

    let host = rest[..host_end].trim_end_matches('.');
    let host_lower = host.to_ascii_lowercase();
    let host = host_lower.strip_prefix("www.").unwrap_or(&host_lower);
    if host != "soundcloud.com" && !host.ends_with(".soundcloud.com") {
        return None;
    }

    let end = line.find(['?', '#']).unwrap_or(line.len());
    Some(line[..end].to_owned())
}

fn is_local_path(line: &str) -> bool {
    if line.contains("://") {
        return false;
    }

    has_path_prefix(line) || is_supported_audio(Path::new(line))
}

/// A link, or a path that cannot be mistaken for a title.
pub(crate) fn is_explicit(line: &str) -> bool {
    line.contains("://") || has_path_prefix(line) || Path::new(line).is_absolute()
}

fn has_path_prefix(line: &str) -> bool {
    ["/", "~/", "./", "../"].iter().any(|prefix| line.starts_with(prefix))
}

/// Path of a `file://` URL, as written by many players.
fn file_url_path(line: &str) -> Option<PathBuf> {
    let scheme = line.get(..7).filter(|scheme| scheme.eq_ignore_ascii_case("file://"))?;
    let rest = &line[scheme.len()..];
    let path = percent_decode(rest.strip_prefix("localhost").unwrap_or(rest));
    // "/C:/Music" is "C:/Music".
    let drive = path.strip_prefix('/').filter(|path| path.as_bytes().get(1) == Some(&b':'));
    Some(PathBuf::from(drive.unwrap_or(&path)))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(escaped.unwrap_or(bytes[at]));
        at += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn resolve_local_path(line: &str, base_dir: Option<&Path>) -> PathBuf {
    let path = expand_tilde(Path::new(line), home_dir().as_deref());
    if path.is_absolute() {
        return path;
    }

    match base_dir {
        Some(base_dir) => base_dir.join(path),
        None => path,
    }
}

fn split_artist_title(line: &str) -> (Option<String>, Option<String>) {
    let separators = [" - ", " — ", " – "];
    let first = separators
        .iter()
        .filter_map(|separator| line.find(separator).map(|index| (index, *separator)))
        .min_by_key(|(index, _)| *index);

    if let Some((index, separator)) = first {
        let artist = line[..index].trim();
        let title = line[index + separator.len()..].trim();
        if !artist.is_empty() && !title.is_empty() {
            return (Some(artist.to_owned()), Some(title.to_owned()));
        }
    }

    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_text_entries_and_prefixes() {
        let content = "\
# A comment
Deftones - Change
1. Deftones - Change (In the House of Flies)
02) Sade - Smooth Operator
12 - Massive Attack - Teardrop
- Frank Ocean - Nights
* Kendrick Lamar - Alright
• Tyler, The Creator - Earfquake
21 Savage - a lot
Beyoncé — Halo
Bon Iver – Holocene

";
        let entries = parse_playlist_str(content, None);

        assert_eq!(
            entries,
            vec![
                search("Deftones", "Change"),
                search("Deftones", "Change (In the House of Flies)"),
                search("Sade", "Smooth Operator"),
                search("Massive Attack", "Teardrop"),
                search("Frank Ocean", "Nights"),
                search("Kendrick Lamar", "Alright"),
                search("Tyler, The Creator", "Earfquake"),
                search("21 Savage", "a lot"),
                search("Beyoncé", "Halo"),
                search("Bon Iver", "Holocene"),
            ]
        );
    }

    #[test]
    fn parses_search_query_without_separator() {
        let entries = parse_playlist_str("Just one search phrase", None);

        assert_eq!(
            entries,
            vec![PlaylistEntry::SearchQuery {
                query: "Just one search phrase".to_owned(),
                artist: None,
                title: None,
            }]
        );
    }

    #[test]
    fn parses_youtube_and_soundcloud_urls() {
        let content = "\
https://www.youtube.com/watch?v=dQw4w9WgXcQ
https://music.youtube.com/watch?v=abc123DEF45&list=PL123
https://youtu.be/xyz789ABCde?si=tracking
https://youtube.com/shorts/ABCDEFGHIJK
https://soundcloud.com/artist/track?si=123&utm_source=clipboard
http://soundcloud.com/artist/other
https://example.com/audio?id=1
";
        let entries = parse_playlist_str(content, None);

        assert_eq!(
            entries,
            vec![
                direct(TrackRef::YouTube("dQw4w9WgXcQ".to_owned())),
                direct(TrackRef::YouTube("abc123DEF45".to_owned())),
                direct(TrackRef::YouTube("xyz789ABCde".to_owned())),
                direct(TrackRef::YouTube("ABCDEFGHIJK".to_owned())),
                direct(TrackRef::SoundCloud(
                    "https://soundcloud.com/artist/track".to_owned()
                )),
                direct(TrackRef::SoundCloud(
                    "https://soundcloud.com/artist/other".to_owned()
                )),
                direct(TrackRef::Http("https://example.com/audio?id=1".to_owned())),
            ]
        );
    }

    #[test]
    fn parses_m3u_with_extinf_paths_and_urls() {
        let base = Path::new("/music/playlists");
        let content = "\
#EXTM3U
#EXTINF:299,Deftones - Change
Deftones - Change.flac
#EXTINF:180,Sade - Smooth Operator
/music/library/sade.mp3
#EXTINF:210,Frank Ocean - Nights
https://www.youtube.com/watch?v=dQw4w9WgXcQ
#EXT-X-VERSION:3
https://soundcloud.com/artist/track?si=abc
";
        let entries = parse_playlist_str(content, Some(base));

        assert_eq!(
            entries,
            vec![
                PlaylistEntry::LocalPath {
                    path: base.join("Deftones - Change.flac"),
                    title_hint: Some("Deftones - Change".to_owned()),
                },
                PlaylistEntry::LocalPath {
                    path: PathBuf::from("/music/library/sade.mp3"),
                    title_hint: Some("Sade - Smooth Operator".to_owned()),
                },
                PlaylistEntry::DirectRef {
                    track_ref: TrackRef::YouTube("dQw4w9WgXcQ".to_owned()),
                    title_hint: Some("Frank Ocean - Nights".to_owned()),
                },
                direct(TrackRef::SoundCloud(
                    "https://soundcloud.com/artist/track".to_owned()
                )),
            ]
        );
    }

    #[test]
    fn handles_bom_and_crlf() {
        let content =
            "\u{feff}#EXTM3U\r\n#EXTINF:123,Artist - Title\r\nhttps://youtu.be/dQw4w9WgXcQ\r\n";
        let entries = parse_playlist_str(content, None);

        assert_eq!(
            entries,
            vec![PlaylistEntry::DirectRef {
                track_ref: TrackRef::YouTube("dQw4w9WgXcQ".to_owned()),
                title_hint: Some("Artist - Title".to_owned()),
            }]
        );
    }

    #[test]
    fn parses_playlist_file_and_reports_missing_file() {
        let unique = format!(
            "musicah-import-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).unwrap();

        let path = dir.join("list.m3u");
        std::fs::write(&path, "#EXTM3U\nsub/track.flac\n").unwrap();

        let entries = parse_playlist_file(&path).unwrap();
        assert_eq!(
            entries,
            vec![PlaylistEntry::LocalPath {
                path: dir.join("sub/track.flac"),
                title_hint: None,
            }]
        );

        let missing = dir.join("missing.m3u");
        assert!(matches!(
            parse_playlist_file(&missing),
            Err(crate::Error::Io(_))
        ));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn search(artist: &str, title: &str) -> PlaylistEntry {
        PlaylistEntry::SearchQuery {
            query: format!("{artist} - {title}"),
            artist: Some(artist.to_owned()),
            title: Some(title.to_owned()),
        }
    }

    fn direct(track_ref: TrackRef) -> PlaylistEntry {
        PlaylistEntry::DirectRef {
            track_ref,
            title_hint: None,
        }
    }

    fn local(line: &str) -> PathBuf {
        match parse_playlist_str(line, Some(Path::new("/lists"))).remove(0) {
            PlaylistEntry::LocalPath { path, .. } => path,
            other => panic!("{line}: expected a local path, got {other:?}"),
        }
    }

    #[test]
    fn numbers_in_file_names_are_not_list_numbering() {
        assert_eq!(local("01 - Intro.flac"), Path::new("/lists/01 - Intro.flac"));
        assert_eq!(local("02. Song.mp3"), Path::new("/lists/02. Song.mp3"));
        assert_eq!(local("Album/03 - End.ogg"), Path::new("/lists/Album/03 - End.ogg"));
        // An explicit path after the numbering is still a numbered list.
        assert_eq!(local("1. /music/a.flac"), Path::new("/music/a.flac"));
        assert_eq!(local("- song.flac"), Path::new("/lists/song.flac"));
    }

    #[test]
    fn every_format_of_the_library_is_a_local_path() {
        for name in ["a.webm", "a.oga", "a.mka", "a.aiff", "a.aif"] {
            assert_eq!(local(name), Path::new("/lists").join(name));
        }
    }

    #[test]
    fn file_urls_and_home_paths_are_local() {
        if cfg!(windows) {
            assert_eq!(local("file:///C:/My%20Music/a.mp3"), Path::new("C:/My Music/a.mp3"));
        } else {
            assert_eq!(local("file:///music/My%20Song.mp3"), Path::new("/music/My Song.mp3"));
            assert_eq!(local("file://localhost/a%C3%A8.mp3"), Path::new("/a\u{e8}.mp3"));
        }
        let home = crate::config::home_dir().expect("home");
        assert_eq!(local("~/x.mp3"), home.join("x.mp3"));
    }

    #[test]
    fn playlists_in_old_encodings_are_readable() {
        assert_eq!(decode_text(b"Perch\xe9 Don\x92t.mp3".to_vec()), "Perch\u{e9} Don\u{2019}t.mp3");
        let text = "Mùm — Green\r\n";
        assert_eq!(decode_text(text.into()), text);
        for (mark, to_bytes) in [([0xff, 0xfe], u16::to_le_bytes as fn(u16) -> [u8; 2]), ([0xfe, 0xff], u16::to_be_bytes)] {
            let mut bytes = mark.to_vec();
            bytes.extend(text.encode_utf16().flat_map(to_bytes));
            assert_eq!(decode_text(bytes), text);
        }
    }
}
