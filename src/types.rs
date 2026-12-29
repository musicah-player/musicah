//! Types shared across modules (engine, catalog, library, TUI).
//!
//! These are the contract between the audio core and every other module:
//! change them with care.

use std::path::PathBuf;
use std::time::Duration;

use crate::source::Download;

/// Where a track comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceKind {
    /// A file on the local disk.
    Local,
    /// YouTube or YouTube Music (resolved through `yt-dlp`).
    YouTube,
    /// SoundCloud (resolved through `yt-dlp`).
    SoundCloud,
    /// A plain HTTP(S) URL given by the user.
    Http,
}

/// Stable, non-expiring identity of a track: what the library stores.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TrackRef {
    /// Absolute path of a local file.
    Local(PathBuf),
    /// YouTube video id (11 chars), e.g. `aB3-xY_7zQ9`.
    YouTube(String),
    /// Canonical SoundCloud track URL, e.g. `https://soundcloud.com/artist/track`.
    SoundCloud(String),
    /// Plain HTTP(S) URL.
    Http(String),
}

impl TrackRef {
    /// A SoundCloud page, always spelled the same way: the address is what
    /// identifies the track.
    pub fn soundcloud(url: &str) -> Self {
        let url = url.trim();
        let page = url
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .trim_end_matches('/');
        let rest = page.split_once("://").map_or(page, |(_, rest)| rest);
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        TrackRef::SoundCloud(match host.to_ascii_lowercase().as_str() {
            "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" => {
                format!("https://soundcloud.com/{path}")
            }
            _ => url.to_string(),
        })
    }

    /// The source this reference belongs to.
    pub fn kind(&self) -> SourceKind {
        match self {
            TrackRef::Local(_) => SourceKind::Local,
            TrackRef::YouTube(_) => SourceKind::YouTube,
            TrackRef::SoundCloud(_) => SourceKind::SoundCloud,
            TrackRef::Http(_) => SourceKind::Http,
        }
    }

    /// The page or file on the network, `None` for a local file.
    pub fn link(&self) -> Option<String> {
        match self {
            TrackRef::YouTube(id) => Some(format!("https://www.youtube.com/watch?v={id}")),
            TrackRef::SoundCloud(url) | TrackRef::Http(url) => Some(url.clone()),
            TrackRef::Local(_) => None,
        }
    }

    /// Title shown for a track nothing else is known about.
    pub fn placeholder_title(&self) -> String {
        match self {
            TrackRef::YouTube(id) => format!("YouTube {id}"),
            TrackRef::SoundCloud(url) | TrackRef::Http(url) => url.clone(),
            TrackRef::Local(path) => path.display().to_string(),
        }
    }
}

/// Loudness information used for normalization.
///
/// Every source is converted to the same canonical form: the integrated
/// loudness of the track in LUFS plus its linear sample peak. Converters live
/// in [`crate::dsp::gain`] (ReplayGain 2.0 tags, Opus R128 tags, measurements).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GainInfo {
    /// Integrated loudness of the track, in LUFS (e.g. `-9.5`).
    pub track_lufs: Option<f32>,
    /// Linear sample peak of the track (`1.0` = full scale).
    pub track_peak: Option<f32>,
    /// Where `track_lufs` comes from.
    pub origin: GainOrigin,
}

/// Origin of a [`GainInfo`] value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GainOrigin {
    /// No information: the track is played without normalization gain.
    #[default]
    Unknown,
    /// ReplayGain tags (`REPLAYGAIN_TRACK_GAIN` / `_PEAK`).
    ReplayGain,
    /// Opus `R128_TRACK_GAIN` tag.
    R128,
    /// Loudness reported by YouTube.
    YouTube,
    /// Measured by musicah (EBU R128) and cached in the library.
    Measured,
}

/// Clean metadata of a track, independent of how its audio is fetched.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackInfo {
    pub track_ref: TrackRef,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Position in the album, 1-based.
    pub track_number: Option<u32>,
    pub duration: Option<Duration>,
    /// URL of the cover art (online sources) or path of a local image.
    pub cover: Option<String>,
    /// How many times it was played on its source, if a search or page said so.
    pub online_plays: Option<u64>,
    pub gain: GainInfo,
}

impl TrackInfo {
    /// Minimal info with just a reference and a title.
    pub fn new(track_ref: TrackRef, title: impl Into<String>) -> Self {
        TrackInfo {
            track_ref,
            title: title.into(),
            artist: None,
            album: None,
            track_number: None,
            duration: None,
            cover: None,
            online_plays: None,
            gain: GainInfo::default(),
        }
    }

    /// Whether title, artist or album contain `needle`, which must be lower case.
    pub fn matches(&self, needle: &str) -> bool {
        [Some(&self.title), self.artist.as_ref(), self.album.as_ref()]
            .into_iter()
            .flatten()
            .any(|text| text.to_lowercase().contains(needle))
    }

    /// `true` when the title says nothing more than the reference itself.
    pub fn has_placeholder_title(&self) -> bool {
        self.title.is_empty() || self.title == self.track_ref.placeholder_title()
    }
}

/// A playable stream URL resolved from a [`TrackRef`] (e.g. by `yt-dlp`).
///
/// It is transient: online URLs expire and must never be stored in the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpStream {
    pub url: String,
    /// Extra request headers required by the server (from `yt-dlp` JSON).
    pub headers: Vec<(String, String)>,
    /// Content length in bytes, if known in advance.
    pub content_length: Option<u64>,
    /// Container/extension hint for the demuxer, e.g. `webm`, `m4a`, `mp3`.
    pub container_hint: Option<String>,
    /// Unix time (seconds) after which the URL is no longer valid.
    pub expires_at: Option<u64>,
}

impl HttpStream {
    /// Just an address, with nothing known about it.
    pub fn new(url: impl Into<String>) -> Self {
        HttpStream {
            url: url.into(),
            headers: Vec::new(),
            content_length: None,
            container_hint: None,
            expires_at: None,
        }
    }
}

/// How the engine gets the bytes of a track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaInput {
    File(PathBuf),
    /// A single progressive file over HTTP(S).
    Http(HttpStream),
    /// An HLS VOD media playlist (fMP4 segments); `url` is the `.m3u8`.
    Hls(HttpStream),
    /// An online track played a moment ago.
    Downloaded(Download),
}

/// What the engine needs to play a track.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaRequest {
    pub info: TrackInfo,
    pub input: MediaInput,
}

/// The real format being played, as shown on the technical line of the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamFormat {
    /// Short codec name from the decoder, e.g. `opus`, `flac`, `aac`.
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Bits per sample of the source (lossless codecs only).
    pub bits_per_sample: Option<u32>,
}

/// `mm:ss`, or `h:mm:ss` from one hour on.
pub(crate) fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soundcloud_pages_have_one_spelling() {
        let page = TrackRef::SoundCloud("https://soundcloud.com/artist/track".into());
        for url in [
            "https://soundcloud.com/artist/track",
            "http://www.soundcloud.com/artist/track/",
            "https://m.soundcloud.com/artist/track?si=abc&utm_source=x",
        ] {
            assert_eq!(TrackRef::soundcloud(url), page, "{url}");
        }
        let api = "https://api.soundcloud.com/tracks/3?secret_token=s-x";
        assert_eq!(TrackRef::soundcloud(api), TrackRef::SoundCloud(api.into()));
    }
}
