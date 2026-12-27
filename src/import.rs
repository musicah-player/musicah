//! Import user playlists from plain text and M3U/M3U8 files.
//!
//! This module is pure: it never touches the network and does not resolve any
//! entry. It only turns playlist lines into [`PlaylistEntry`] values that can
//! later be resolved against YouTube Music, SoundCloud, or local files.

use std::path::{Path, PathBuf};

use crate::types::TrackRef;

/// Audio file extensions that identify a line as a local path.
const AUDIO_EXTENSIONS: &[&str] = &["flac", "mp3", "m4a", "aac", "opus", "ogg", "wav", "alac"];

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

        let cleaned = strip_list_prefix(line);
        if cleaned.is_empty() {
            continue;
        }

        entries.push(classify(cleaned, pending_title.take(), base_dir));
    }

    entries
}

/// Reads and parses a playlist file from disk.
pub fn parse_playlist_file(path: &Path) -> crate::Result<Vec<PlaylistEntry>> {
    let content = std::fs::read_to_string(path)?;
    Ok(parse_playlist_str(&content, path.parent()))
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

fn strip_one_prefix(line: &str) -> Option<&str> {
    // Bullets: "- ", "* ", "• " (with any whitespace after the marker).
    let mut chars = line.chars();
    if let Some(marker) = chars.next()
        && matches!(marker, '-' | '*' | '•')
    {
        let rest = chars.as_str();
        if rest.chars().next().is_some_and(char::is_whitespace) {
            return Some(rest.trim_start());
        }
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
            track_ref: TrackRef::SoundCloud(url),
            title_hint,
        };
    }

    if has_http_scheme(line) {
        return PlaylistEntry::DirectRef {
            track_ref: TrackRef::Http(line.to_owned()),
            title_hint,
        };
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

    line.starts_with('/')
        || line.starts_with("~/")
        || line.starts_with("./")
        || line.starts_with("../")
        || has_audio_extension(line)
}

fn has_audio_extension(line: &str) -> bool {
    Path::new(line)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
}

fn resolve_local_path(line: &str, base_dir: Option<&Path>) -> PathBuf {
    let path = PathBuf::from(line);
    if path.is_absolute() || line.starts_with("~/") {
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
                    "http://soundcloud.com/artist/other".to_owned()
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
}
