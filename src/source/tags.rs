//! Metadata and loudness tags of local audio files.
//!
//! [`read_local`] is the bridge from a path on disk to the shared
//! [`TrackInfo`] contract. Metadata comes from `lofty`, while loudness values
//! are converted to the canonical LUFS form by [`crate::dsp::gain`].

use std::error::Error as StdError;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey, Tag};

use crate::dsp::gain::{lufs_from_r128_q78, lufs_from_replaygain, parse_replaygain_db};
use crate::types::{GainInfo, GainOrigin, TrackInfo, TrackRef};
use crate::{Error, Result};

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
/// Containers not parsed by `lofty` (notably `.webm` / `.mka` downloaded from
/// YouTube Opus 251) degrade cleanly to filename-based metadata after checking
/// the EBML container magic so corrupt files are still rejected.
pub fn read_local_detailed(path: &Path) -> Result<LocalTrackTags> {
    let tagged_file = match lofty::read_from_path(path) {
        Ok(file) => file,
        Err(err) => {
            let mapped = map_lofty_error(err);
            if matches!(mapped, Error::Io(_)) {
                return Err(mapped);
            }
            if is_valid_matroska_fallback(path)? {
                return Ok(LocalTrackTags {
                    info: TrackInfo::new(
                        TrackRef::Local(canonical_path(path)),
                        fallback_title(path),
                    ),
                    has_title_tag: false,
                });
            }
            return Err(mapped);
        }
    };
    let tag = tagged_file
        .primary_tag()
        .or_else(|| tagged_file.first_tag());

    let tagged_title = tag
        .and_then(|tag| tag.title())
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.into_owned());
    let has_title_tag = tagged_title.is_some();
    let title = tagged_title.unwrap_or_else(|| fallback_title(path));
    let artist = tag
        .and_then(|tag| tag.artist())
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.into_owned());
    let album = tag
        .and_then(|tag| tag.album())
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.into_owned());
    let track_number = tag.and_then(|tag| tag.track()).filter(|number| *number > 0);

    let duration = tagged_file.properties().duration();
    let duration = (!duration.is_zero()).then_some(duration);

    let gain_pairs: Vec<(String, String)> = tagged_file
        .tags()
        .iter()
        .flat_map(gain_pairs_from_tag)
        .collect();
    let gain = parse_gain_pairs(
        gain_pairs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str())),
    );

    Ok(LocalTrackTags {
        info: TrackInfo {
            track_ref: TrackRef::Local(canonical_path(path)),
            title,
            artist,
            album,
            track_number,
            duration,
            cover: None,
            gain,
        },
        has_title_tag,
    })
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

/// Parses gain-related key/value pairs, applying the source priority:
/// ReplayGain 2.0 first, then Opus `R128_TRACK_GAIN`, then unknown.
///
/// Keys are matched case-insensitively. Invalid, empty or non-finite values
/// are ignored, so malformed tags never produce a bogus gain.
pub(crate) fn parse_gain_pairs<'a>(
    pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> GainInfo {
    let mut replaygain_db = None;
    let mut replaygain_peak = None;
    let mut r128_q78 = None;

    for (key, value) in pairs {
        let key = key.trim();
        if key.eq_ignore_ascii_case("REPLAYGAIN_TRACK_GAIN") && replaygain_db.is_none() {
            replaygain_db = parse_replaygain_db(value);
        } else if key.eq_ignore_ascii_case("REPLAYGAIN_TRACK_PEAK") && replaygain_peak.is_none() {
            replaygain_peak = parse_positive_f32(value);
        } else if key.eq_ignore_ascii_case("R128_TRACK_GAIN") && r128_q78.is_none() {
            r128_q78 = value.trim().parse::<i16>().ok();
        }
    }

    if let Some(gain_db) = replaygain_db {
        GainInfo {
            track_lufs: Some(lufs_from_replaygain(gain_db)),
            track_peak: replaygain_peak,
            origin: GainOrigin::ReplayGain,
        }
    } else if let Some(gain_q78) = r128_q78 {
        GainInfo {
            track_lufs: Some(lufs_from_r128_q78(gain_q78)),
            track_peak: None,
            origin: GainOrigin::R128,
        }
    } else {
        GainInfo::default()
    }
}

/// Gain pairs of one tag, using the canonical tag names understood by
/// [`parse_gain_pairs`].
fn gain_pairs_from_tag(tag: &Tag) -> Vec<(String, String)> {
    const KEYS: [(ItemKey, &str); 3] = [
        (ItemKey::ReplayGainTrackGain, "REPLAYGAIN_TRACK_GAIN"),
        (ItemKey::ReplayGainTrackPeak, "REPLAYGAIN_TRACK_PEAK"),
        (ItemKey::R128TrackGain, "R128_TRACK_GAIN"),
    ];

    KEYS.iter()
        .filter_map(|&(item_key, name)| {
            tag.get_string(item_key)
                .map(|value| (name.to_string(), value.to_string()))
        })
        .collect()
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
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::*;

    fn parse(pairs: &[(&str, &str)]) -> GainInfo {
        parse_gain_pairs(pairs.iter().copied())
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
            ("REPLAYGAIN_TRACK_GAIN", "-6.54 dB"),
            ("REPLAYGAIN_TRACK_PEAK", "0.95"),
        ]);

        assert_eq!(gain.origin, GainOrigin::ReplayGain);
        assert_lufs(gain.track_lufs, -11.46);
        assert_peak(gain.track_peak, 0.95);
    }

    #[test]
    fn replaygain_keys_are_case_insensitive() {
        let gain = parse(&[
            ("replaygain_track_gain", "-6.54 dB"),
            ("ReplayGain_Track_Peak", "0.95"),
        ]);

        assert_eq!(gain.origin, GainOrigin::ReplayGain);
        assert_lufs(gain.track_lufs, -11.46);
        assert_peak(gain.track_peak, 0.95);
    }

    #[test]
    fn r128_pair_is_parsed() {
        let gain = parse(&[("R128_TRACK_GAIN", "-1280")]);

        assert_eq!(gain.origin, GainOrigin::R128);
        assert_lufs(gain.track_lufs, -18.0);
        assert_eq!(gain.track_peak, None);
    }

    #[test]
    fn replaygain_wins_over_r128() {
        let gain = parse(&[
            ("R128_TRACK_GAIN", "-1280"),
            ("REPLAYGAIN_TRACK_GAIN", "-6.0 dB"),
        ]);

        assert_eq!(gain.origin, GainOrigin::ReplayGain);
        assert_lufs(gain.track_lufs, -12.0);
    }

    #[test]
    fn invalid_values_are_ignored() {
        let gain = parse(&[
            ("REPLAYGAIN_TRACK_GAIN", ""),
            ("REPLAYGAIN_TRACK_PEAK", "NaN"),
            ("R128_TRACK_GAIN", "not-a-number"),
        ]);
        assert_eq!(gain, GainInfo::default());

        let gain = parse(&[
            ("REPLAYGAIN_TRACK_GAIN", "NaN"),
            ("REPLAYGAIN_TRACK_PEAK", "-0.5"),
            ("R128_TRACK_GAIN", ""),
        ]);
        assert_eq!(gain, GainInfo::default());

        let gain = parse(&[
            ("REPLAYGAIN_TRACK_GAIN", "inf"),
            ("REPLAYGAIN_TRACK_PEAK", "0"),
        ]);
        assert_eq!(gain, GainInfo::default());
    }

    #[test]
    fn invalid_peak_keeps_replaygain_loudness() {
        let gain = parse(&[
            ("REPLAYGAIN_TRACK_GAIN", "-6.0 dB"),
            ("REPLAYGAIN_TRACK_PEAK", "0"),
        ]);

        assert_eq!(gain.origin, GainOrigin::ReplayGain);
        assert_lufs(gain.track_lufs, -12.0);
        assert_eq!(gain.track_peak, None);
    }

    #[test]
    fn missing_path_is_an_io_error() {
        let path = temp_path("flac");
        let _ = std::fs::remove_file(&path);

        assert!(matches!(read_local(&path), Err(Error::Io(_))));
    }

    #[test]
    fn read_local_with_ffmpeg_metadata() {
        if !ffmpeg_available() {
            eprintln!("skipping ffmpeg tag test: ffmpeg not found in PATH");
            return;
        }

        let path = temp_path("flac");
        let _cleanup = TempFile(path.clone());

        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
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
            ])
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("failed to spawn ffmpeg");
        assert!(status.success(), "ffmpeg failed to create the test FLAC");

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

        if !ffmpeg_available() {
            eprintln!("skipping ffmpeg M4A tag test: ffmpeg not found in PATH");
            return;
        }
        let path = temp_path("m4a");
        let _guard = TempFile(path.clone());
        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=1",
                "-c:a",
                "aac",
            ])
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("failed to spawn ffmpeg");
        assert!(status.success(), "ffmpeg failed to create the test M4A");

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
        let valid = temp_path("webm");
        let _guard = TempFile(valid.clone());
        std::fs::write(&valid, [0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81])
            .expect("write minimal EBML header");

        let detailed = read_local_detailed(&valid).expect("valid WebM should degrade cleanly");
        assert!(!detailed.has_title_tag);
        assert!(detailed.info.title.contains("musicah-tags-"));
        assert_eq!(detailed.info.artist, None);

        let corrupt = temp_path("webm");
        let _guard2 = TempFile(corrupt.clone());
        std::fs::write(&corrupt, b"not a webm file at all").expect("write corrupt webm");
        assert!(matches!(
            read_local_detailed(&corrupt),
            Err(Error::Media(_))
        ));
    }

    fn ffmpeg_available() -> bool {
        Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn temp_path(extension: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        std::env::temp_dir().join(format!(
            "musicah-tags-{}-{timestamp}-{unique}.{extension}",
            std::process::id()
        ))
    }

    struct TempFile(PathBuf);

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}
