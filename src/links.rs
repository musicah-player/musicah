//! Recognises the tracks and playlists that web addresses point to.

use crate::types::TrackRef;

/// The track at a web address, or `None` if `text` is not one. The scheme may
/// be missing from YouTube links, as people write them.
pub fn track_ref(text: &str) -> Option<TrackRef> {
    if let Some(id) = youtube_id(text) {
        return Some(TrackRef::YouTube(id));
    }
    let (host, _) = split_host(strip_scheme(text)?);
    Some(if is_site(&host, "soundcloud.com") {
        TrackRef::soundcloud(text)
    } else {
        TrackRef::Http(text.to_owned())
    })
}

/// Video of a YouTube or YouTube Music link.
pub fn youtube_id(url: &str) -> Option<String> {
    let (host, rest) = split_host(strip_scheme(url).unwrap_or(url));
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let first_segment = |path: &str| path.split(['/', '#']).next().unwrap_or_default().to_owned();
    let id = if host == "youtu.be" {
        first_segment(path)
    } else if is_site(&host, "youtube.com") {
        let in_path = ["shorts/", "embed/", "live/", "v/"]
            .iter()
            .find_map(|kind| path.strip_prefix(kind));
        match in_path {
            Some(rest) => first_segment(rest),
            None => query
                .split(['&', '#'])
                .find_map(|pair| pair.strip_prefix("v="))?
                .to_owned(),
        }
    } else {
        return None;
    };
    is_youtube_id(&id).then_some(id)
}

pub fn is_youtube_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Playlist of a Spotify link, as its "Share" gives it.
pub fn spotify_playlist(text: &str) -> Option<String> {
    let id = if let Some(id) = text.strip_prefix("spotify:playlist:") {
        id
    } else {
        let (host, rest) = split_host(strip_scheme(text).unwrap_or(text));
        if !is_site(&host, "spotify.com") {
            return None;
        }
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        // A language or "embed" may come before.
        let (_, id) = path.split_once("playlist/")?;
        id.trim_end_matches('/')
    };
    (id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_owned())
}

fn strip_scheme(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")).then_some(rest)
}

/// Splits what follows the scheme into the lower-case host, without user and
/// port, and the rest without its first slash.
fn split_host(address: &str) -> (String, &str) {
    let end = address.find(['/', '?', '#']).unwrap_or(address.len());
    let (authority, rest) = address.split_at(end);
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host
        .split(':')
        .next()
        .unwrap_or_default()
        .trim_end_matches('.');
    (
        host.to_ascii_lowercase(),
        rest.strip_prefix('/').unwrap_or(rest),
    )
}

fn is_site(host: &str, site: &str) -> bool {
    host.strip_suffix(site)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_links_are_recognised() {
        for url in [
            "https://www.youtube.com/watch?v=aB3-xY_7zQ9",
            "https://music.youtube.com/watch?v=aB3-xY_7zQ9&list=RDAMVM",
            "https://m.youtube.com/watch?app=desktop&v=aB3-xY_7zQ9#t=3",
            "https://youtu.be/aB3-xY_7zQ9?si=x",
            "https://youtube.com/shorts/aB3-xY_7zQ9/",
            "http://www.youtube.com/embed/aB3-xY_7zQ9?autoplay=1",
            "https://www.youtube.com/live/aB3-xY_7zQ9",
            "https://www.youtube.com/v/aB3-xY_7zQ9",
            "HTTPS://WWW.YOUTUBE.COM/watch?v=aB3-xY_7zQ9",
            "youtu.be/aB3-xY_7zQ9",
        ] {
            assert_eq!(
                track_ref(url),
                Some(TrackRef::YouTube("aB3-xY_7zQ9".into())),
                "{url}"
            );
        }
    }

    #[test]
    fn spotify_playlists_are_recognised() {
        let id = "0aB1cD2eF3gH4iJ5kL6mN7";
        for link in [
            "https://open.spotify.com/playlist/0aB1cD2eF3gH4iJ5kL6mN7?si=abc&pt=def",
            "https://open.spotify.com/intl-it/playlist/0aB1cD2eF3gH4iJ5kL6mN7",
            "https://open.spotify.com/embed/playlist/0aB1cD2eF3gH4iJ5kL6mN7/",
            "open.spotify.com/playlist/0aB1cD2eF3gH4iJ5kL6mN7",
            "spotify:playlist:0aB1cD2eF3gH4iJ5kL6mN7",
        ] {
            assert_eq!(spotify_playlist(link).as_deref(), Some(id), "{link}");
        }
        for other in [
            "https://open.spotify.com/track/0aB1cD2eF3gH4iJ5kL6mN7",
            "https://open.spotify.com/playlist/short",
            "https://open.spotify.com/playlist/../../aB1cD2eF3gH4iJ5",
            "https://notspotify.com/playlist/0aB1cD2eF3gH4iJ5kL6mN7",
            "/music/playlist/0aB1cD2eF3gH4iJ5kL6mN7",
        ] {
            assert_eq!(spotify_playlist(other), None, "{other}");
        }
    }

    #[test]
    fn other_addresses_keep_their_kind() {
        let soundcloud = |url: &str| Some(TrackRef::SoundCloud(url.into()));
        let page = "https://soundcloud.com/artist/track";
        assert_eq!(
            track_ref("http://www.soundcloud.com/artist/track?si=x"),
            soundcloud(page)
        );
        assert_eq!(
            track_ref("https://on.soundcloud.com/abc"),
            soundcloud("https://on.soundcloud.com/abc")
        );
        for url in [
            "https://example.com/a.flac",
            "https://notyoutube.com/watch?v=aB3-xY_7zQ9",
            "https://example.com/?u=youtu.be/aB3-xY_7zQ9",
            "https://www.youtube.com/watch?v=short",
            "https://notsoundcloud.com/artist/track",
        ] {
            assert_eq!(track_ref(url), Some(TrackRef::Http(url.into())), "{url}");
        }
        for text in [
            "Nightbus - Lantern",
            "aB3-xY_7zQ9",
            "file:///music/a.flac",
            "/music/a.flac",
        ] {
            assert_eq!(track_ref(text), None, "{text}");
        }
    }
}
