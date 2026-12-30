//! Metadata and loudness tags of local audio files.
//!
//! [`read_local`] is the bridge from a path on disk to the shared
//! [`TrackInfo`] contract. Metadata comes from `lofty`, while loudness values
//! are converted to the canonical LUFS form by [`crate::dsp::gain`].

use std::error::Error as StdError;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use lofty::error::FileParseError;
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};

use crate::dsp::gain::{lufs_from_r128_q78, lufs_from_replaygain, parse_replaygain_db};
use crate::json::non_empty;
use crate::types::{GainInfo, GainOrigin, TrackInfo, TrackRef};
use crate::{Error, Result};

use super::helper::{self, Description};
use super::identify::{self, Content};

/// EBML header magic shared by Matroska (`.mka`) and WebM (`.webm`) files.
const EBML_MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

/// Local track metadata plus whether the title came from an embedded tag
/// (`true`) or fell back to the filename stem (`false`).
#[derive(Clone, Debug, PartialEq)]
pub struct LocalTrackTags {
    pub info: TrackInfo,
    pub has_title_tag: bool,
}

/// Reads tags, audio duration, and loudness metadata (ReplayGain / Opus R128)
/// from a local audio file, returning a populated [`TrackInfo`].
pub fn read_local(path: &Path) -> Result<TrackInfo> {
    read_local_detailed(path).map(|tags| tags.info)
}

/// Like [`read_local`], also reporting whether the title came from an embedded
/// tag rather than a filename fallback.
///
/// What `lofty` does not read is described by ffmpeg. Without it, the rarer
/// formats and `.webm` / `.mka` (such as the downloads from YouTube) are named
/// after the file, if they begin as they should: corrupt files are rejected.
pub fn read_local_detailed(path: &Path) -> Result<LocalTrackTags> {
    let tagged_file = match read_tagged(path) {
        Ok(file) => file,
        Err(error @ Error::Io(_)) => return Err(error),
        Err(error) => {
            // Downloads have no tags, and may be hundreds: no ffmpeg for them.
            if !identify::has_extension(path, &["webm"]) {
                match helper::describe(path) {
                    Ok(description) => return Ok(from_description(path, &description)),
                    // The file is there, and ffmpeg may arrive later.
                    Err(Error::NoFfmpeg) if is_rare(path) => return Ok(named_after_file(path)),
                    Err(_) => {}
                }
            }
            if is_valid_matroska_fallback(path)? {
                return Ok(named_after_file(path));
            }
            return Err(error);
        }
    };
    let tag = tagged_file
        .primary_tag()
        .or_else(|| tagged_file.first_tag());

    let title_tag = tag.and_then(|tag| non_empty(&tag.title()?));
    let has_title_tag = title_tag.is_some();
    let title = title_tag.unwrap_or_else(|| fallback_title(path));
    let artist = tag.and_then(|tag| non_empty(&tag.artist()?));
    let album = tag.and_then(|tag| non_empty(&tag.album()?));
    let track_number = tag.and_then(|tag| tag.track()).filter(|number| *number > 0);

    let duration = tagged_file.properties().duration();
    let duration = (!duration.is_zero()).then_some(duration);

    Ok(LocalTrackTags {
        info: TrackInfo {
            track_ref: TrackRef::Local(canonical_path(path)),
            title,
            artist,
            album,
            track_number,
            duration,
            cover: None,
            online_plays: None,
            gain: read_gain(tagged_file.tags()),
        },
        has_title_tag,
    })
}

/// Reads the tags `lofty` knows, by the content of the file and not its name.
pub(crate) fn read_tagged(path: &Path) -> Result<TaggedFile> {
    let read = || -> std::result::Result<TaggedFile, FileParseError> {
        Probe::open(path)?.guess_file_type()?.read()
    };
    let tagged = read().map_err(map_lofty_error)?;
    // It may find MPEG frames by chance in the formats it does not know.
    if tagged.file_type() == FileType::Mpeg && is_rare(path) {
        return Err(Error::Media("not an MPEG file".into()));
    }
    Ok(tagged)
}

fn is_rare(path: &Path) -> bool {
    matches!(identify::content(path), Ok(Content::Rare | Content::Dsd))
}

fn named_after_file(path: &Path) -> LocalTrackTags {
    LocalTrackTags {
        info: TrackInfo::new(TrackRef::Local(canonical_path(path)), fallback_title(path)),
        has_title_tag: false,
    }
}

/// The tags as ffmpeg tells them.
fn from_description(path: &Path, description: &Description) -> LocalTrackTags {
    let tag = |name| description.tag(name).map(str::to_owned);
    let mut found = named_after_file(path);
    if let Some(title) = tag("title") {
        found.info.title = title;
        found.has_title_tag = true;
    }
    found.info.artist = tag("artist");
    found.info.album = tag("album");
    // `3/12`: the third of twelve.
    found.info.track_number = description
        .tag("track")
        .and_then(|track| track.split('/').next()?.trim().parse().ok())
        .filter(|number| *number > 0);
    found.info.duration = description.duration;
    if let Some(gain_db) = description
        .tag("replaygain_track_gain")
        .and_then(parse_replaygain_db)
    {
        found.info.gain = GainInfo {
            track_lufs: Some(lufs_from_replaygain(gain_db)),
            track_peak: description
                .tag("replaygain_track_peak")
                .and_then(parse_positive_f32),
            origin: GainOrigin::ReplayGain,
        };
    }
    found
}

fn is_valid_matroska_fallback(path: &Path) -> Result<bool> {
    let is_mkv_ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("webm") || ext.eq_ignore_ascii_case("mka"));
    if !is_mkv_ext {
        return Ok(false);
    }
    let mut file = File::open(path)?;
    let mut magic = [0u8; 4];
    match file.read_exact(&mut magic) {
        Ok(()) => Ok(magic == EBML_MAGIC),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(err) => Err(Error::Io(err)),
    }
}

/// The loudness in the tags: ReplayGain 2.0 first, then Opus `R128_TRACK_GAIN`.
/// Values that make no sense are ignored.
fn read_gain(tags: &[Tag]) -> GainInfo {
    let values = |key| tags.iter().filter_map(move |tag| tag.get_string(key));
    if let Some(gain_db) = values(ItemKey::ReplayGainTrackGain).find_map(parse_replaygain_db) {
        GainInfo {
            track_lufs: Some(lufs_from_replaygain(gain_db)),
            track_peak: values(ItemKey::ReplayGainTrackPeak).find_map(parse_positive_f32),
            origin: GainOrigin::ReplayGain,
        }
    } else if let Some(gain_q78) =
        values(ItemKey::R128TrackGain).find_map(|value| value.trim().parse().ok())
    {
        GainInfo {
            track_lufs: Some(lufs_from_r128_q78(gain_q78)),
            track_peak: None,
            origin: GainOrigin::R128,
        }
    } else {
        GainInfo::default()
    }
}

fn parse_positive_f32(value: &str) -> Option<f32> {
    value
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn canonical_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn fallback_title(path: &Path) -> String {
    path.file_stem()
        .or_else(|| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Maps `lofty` failures to the shared error type, preserving I/O errors such
/// as a missing or unreadable file.
fn map_lofty_error(error: lofty::error::FileParseError) -> Error {
    let mut source: Option<&(dyn StdError + 'static)> = StdError::source(&error);
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return Error::Io(std::io::Error::new(io.kind(), io.to_string()));
        }
        source = cause.source();
    }
    Error::Media(error.to_string())
}

#[cfg(test)]
mod tests {

    use std::process::Command;

    use std::time::Duration;

    use lofty::tag::TagType;

    use super::*;
    use crate::temp_dir::TempDir;

    fn parse(pairs: &[(ItemKey, &str)]) -> GainInfo {
        let mut tag = Tag::new(TagType::VorbisComments);
        for (key, value) in pairs {
            tag.insert_text(*key, value.to_string());
        }
        read_gain(&[tag])
    }

    fn assert_lufs(actual: Option<f32>, expected: f32) {
        let actual = actual.expect("expected LUFS value");
        assert!(
            (actual - expected).abs() < 1e-5,
            "LUFS {actual} != {expected}"
        );
    }

    fn assert_peak(actual: Option<f32>, expected: f32) {
        let actual = actual.expect("expected peak value");
        assert!(
            (actual - expected).abs() < 1e-6,
            "peak {actual} != {expected}"
        );
    }

    #[test]
    fn replaygain_pair_is_parsed() {
        let gain = parse(&[
            (ItemKey::ReplayGainTrackGain, "-6.54 dB"),
            (ItemKey::ReplayGainTrackPeak, "0.95"),
        ]);

        assert_eq!(gain.origin, GainOrigin::ReplayGain);
        assert_lufs(gain.track_lufs, -11.46);
        assert_peak(gain.track_peak, 0.95);
    }

    #[test]
    fn r128_pair_is_parsed() {
        let gain = parse(&[(ItemKey::R128TrackGain, "-1280")]);

        assert_eq!(gain.origin, GainOrigin::R128);
        assert_lufs(gain.track_lufs, -18.0);
        assert_eq!(gain.track_peak, None);
    }

    #[test]
    fn replaygain_wins_over_r128() {
        let gain = parse(&[
            (ItemKey::R128TrackGain, "-1280"),
            (ItemKey::ReplayGainTrackGain, "-6.0 dB"),
        ]);

        assert_eq!(gain.origin, GainOrigin::ReplayGain);
        assert_lufs(gain.track_lufs, -12.0);
    }

    #[test]
    fn invalid_values_are_ignored() {
        let gain = parse(&[
            (ItemKey::ReplayGainTrackGain, ""),
            (ItemKey::ReplayGainTrackPeak, "NaN"),
            (ItemKey::R128TrackGain, "not-a-number"),
        ]);
        assert_eq!(gain, GainInfo::default());

        let gain = parse(&[
            (ItemKey::ReplayGainTrackGain, "NaN"),
            (ItemKey::ReplayGainTrackPeak, "-0.5"),
            (ItemKey::R128TrackGain, ""),
        ]);
        assert_eq!(gain, GainInfo::default());

        let gain = parse(&[
            (ItemKey::ReplayGainTrackGain, "inf"),
            (ItemKey::ReplayGainTrackPeak, "0"),
        ]);
        assert_eq!(gain, GainInfo::default());
    }

    #[test]
    fn invalid_peak_keeps_replaygain_loudness() {
        let gain = parse(&[
            (ItemKey::ReplayGainTrackGain, "-6.0 dB"),
            (ItemKey::ReplayGainTrackPeak, "0"),
        ]);

        assert_eq!(gain.origin, GainOrigin::ReplayGain);
        assert_lufs(gain.track_lufs, -12.0);
        assert_eq!(gain.track_peak, None);
    }

    #[test]
    fn missing_path_is_an_io_error() {
        let dir = TempDir::new();
        let path = dir.join("missing.flac");

        assert!(matches!(read_local(&path), Err(Error::Io(_))));
    }

    #[test]
    fn read_local_with_ffmpeg_metadata() {
        let dir = TempDir::new();
        let path = dir.join("sample.flac");

        if !ffmpeg_sine(
            &path,
            &[
                "-c:a",
                "flac",
                "-metadata",
                "title=Tag Test",
                "-metadata",
                "artist=Tag Artist",
                "-metadata",
                "album=Tag Album",
                "-metadata",
                "track=3",
                "-metadata",
                "REPLAYGAIN_TRACK_GAIN=-5.0 dB",
                "-metadata",
                "REPLAYGAIN_TRACK_PEAK=0.80",
            ],
        ) {
            return;
        }

        let info = read_local(&path).expect("generated FLAC should be readable");

        assert_eq!(info.title, "Tag Test");
        assert_eq!(info.artist.as_deref(), Some("Tag Artist"));
        assert_eq!(info.album.as_deref(), Some("Tag Album"));
        assert_eq!(info.track_number, Some(3));
        assert_eq!(info.cover, None);
        assert_eq!(info.gain.origin, GainOrigin::ReplayGain);
        assert_lufs(info.gain.track_lufs, -13.0);
        assert_peak(info.gain.track_peak, 0.80);

        let duration = info.duration.expect("duration should be present");
        assert!(
            duration >= Duration::from_millis(900) && duration <= Duration::from_millis(1100),
            "unexpected duration: {duration:?}"
        );

        let canonical = path.canonicalize().expect("temporary file should exist");
        assert_eq!(info.track_ref, TrackRef::Local(canonical));
    }

    /// M4A with ReplayGain written as iTunes freeform atoms
    /// (`----:com.apple.iTunes:replaygain_track_gain`, as iTunes, foobar2000
    /// and Picard store it), written here by lofty itself.
    #[test]
    fn read_local_m4a_freeform_replaygain() {
        use lofty::config::WriteOptions;
        use lofty::file::TaggedFileExt;

        let dir = TempDir::new();
        let path = dir.join("sample.m4a");
        if !ffmpeg_sine(&path, &["-c:a", "aac"]) {
            return;
        }

        let mut file = lofty::read_from_path(&path).expect("readable M4A");
        let tag_type = file.primary_tag_type();
        if file.primary_tag_mut().is_none() {
            file.insert_tag(Tag::new(tag_type));
        }
        let tag = file.primary_tag_mut().expect("primary tag");
        tag.insert_text(ItemKey::ReplayGainTrackGain, "-5.00 dB".to_string());
        tag.insert_text(ItemKey::ReplayGainTrackPeak, "0.800000".to_string());
        file.save_to_path(&path, WriteOptions::default())
            .expect("write M4A tags");

        let info = read_local(&path).expect("tagged M4A should be readable");
        assert_eq!(info.gain.origin, GainOrigin::ReplayGain);
        assert_lufs(info.gain.track_lufs, -13.0);
        assert_peak(info.gain.track_peak, 0.80);
    }

    #[test]
    fn webm_without_lofty_support_degrades_to_filename_when_ebml_valid() {
        let dir = TempDir::new();
        let valid = dir.join("sample.webm");
        std::fs::write(&valid, [0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81])
            .expect("write minimal EBML header");

        let detailed = read_local_detailed(&valid).expect("valid WebM should degrade cleanly");
        assert!(!detailed.has_title_tag);
        assert!(detailed.info.title.contains("sample"));
        assert_eq!(detailed.info.artist, None);

        let corrupt = dir.join("corrupt.webm");
        std::fs::write(&corrupt, b"not a webm file at all").expect("write corrupt webm");
        assert!(matches!(
            read_local_detailed(&corrupt),
            Err(Error::Media(_))
        ));
    }

    /// Writes a second of audio at `path`; `false`, and the test is skipped, if
    /// there is no ffmpeg.
    fn ffmpeg_sine(path: &Path, args: &[&str]) -> bool {
        let status = Command::new("ffmpeg")
            .args(["-loglevel", "error", "-y", "-f", "lavfi"])
            .args(["-i", "sine=frequency=440:duration=1"])
            .args(args)
            .arg(path)
            .status();
        let Ok(status) = status else {
            eprintln!("skipped: ffmpeg not found in PATH");
            return false;
        };
        assert!(status.success(), "ffmpeg failed to write {path:?}");
        true
    }
}
