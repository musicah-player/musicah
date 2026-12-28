//! Recursive scanner for a local music directory.
//!
//! The scanner walks a directory tree without following directory symlinks,
//! collects supported audio files deterministically, and reads their metadata
//! through [`crate::source::tags::read_local`]. Failures of individual paths are
//! reported in [`ScanReport::errors`] instead of aborting the whole scan.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::types::{TrackInfo, TrackRef};

use super::tags::read_local_detailed;

/// Extensions of audio files understood by the local source.
const SUPPORTED_EXTENSIONS: [&str; 13] = [
    "flac", "alac", "mp3", "m4a", "aac", "opus", "ogg", "oga", "wav", "aiff", "aif", "webm", "mka",
];

/// Non-fatal failure encountered while scanning a single path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanError {
    pub path: PathBuf,
    pub message: String,
}

/// Output of scanning a local music directory.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanReport {
    pub tracks: Vec<TrackInfo>,
    /// Tracks whose title came from a filename fallback rather than embedded tags
    /// (e.g. WebM/Opus files downloaded without container tags).
    pub untagged_refs: HashSet<TrackRef>,
    pub errors: Vec<ScanError>,
}

/// Returns `true` if `path` has a supported audio file extension (case-insensitive).
pub fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SUPPORTED_EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

/// Recursively scans `root` for supported audio files and reads their tags.
///
/// Missing `root` returns `Ok(ScanReport::default())` (an uncreated `~/Music`
/// directory is not fatal). Unreadable subdirectories or corrupt audio files
/// are recorded in `ScanReport::errors` rather than aborting the whole scan.
pub fn scan_dir(root: &Path) -> crate::Result<ScanReport> {
    let metadata = match std::fs::metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ScanReport::default());
        }
        Err(error) => return Err(error.into()),
    };

    let mut report = ScanReport::default();

    if metadata.is_file() {
        if is_supported_audio(root) {
            read_track(root, &mut report);
        }
        return Ok(report);
    }

    if !metadata.is_dir() {
        return Ok(report);
    }

    let mut paths = Vec::new();
    collect_paths(root, &mut paths, &mut report.errors);
    paths.sort();

    for path in paths {
        read_track(&path, &mut report);
    }

    sort_tracks(&mut report.tracks);
    report.errors.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.message.cmp(&right.message))
    });

    Ok(report)
}

/// Walks `dir`, appending supported audio files to `paths` and non-fatal
/// traversal failures to `errors`.
///
/// `entry.file_type()` is used deliberately: it does not follow symlinks, so
/// directory symlinks are never traversed and cannot create cycles. Symlinks
/// pointing to regular audio files are still included.
fn collect_paths(dir: &Path, paths: &mut Vec<PathBuf>, errors: &mut Vec<ScanError>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(ScanError {
                path: dir.to_path_buf(),
                message: error.to_string(),
            });
            return;
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push(ScanError {
                    path: dir.to_path_buf(),
                    message: error.to_string(),
                });
                continue;
            }
        };

        let path = entry.path();
        if is_hidden(&path) {
            continue;
        }

        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                errors.push(ScanError {
                    path,
                    message: error.to_string(),
                });
                continue;
            }
        };

        if file_type.is_dir() {
            collect_paths(&path, paths, errors);
        } else if file_type.is_file() {
            if is_supported_audio(&path) {
                paths.push(path);
            }
        } else if file_type.is_symlink() && is_supported_audio(&path) {
            // Follow the symlink only to check whether it points at a regular
            // file. Directory symlinks are intentionally ignored.
            match std::fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => paths.push(path),
                Ok(_) => {}
                Err(error) => errors.push(ScanError {
                    path,
                    message: error.to_string(),
                }),
            }
        }
    }
}

/// Reads one supported file into `report`, recording tag failures as errors.
fn read_track(path: &Path, report: &mut ScanReport) {
    if path.to_str().is_none() {
        // The library stores paths as text, and could not find it again.
        return report.errors.push(ScanError {
            path: path.to_path_buf(),
            message: "the file name is not valid UTF-8".into(),
        });
    }
    match read_local_detailed(path) {
        Ok(tags) => {
            if !tags.has_title_tag {
                report.untagged_refs.insert(tags.info.track_ref.clone());
            }
            report.tracks.push(tags.info);
        }
        Err(error) => report.errors.push(ScanError {
            path: path.to_path_buf(),
            message: error.to_string(),
        }),
    }
}

/// Sorts tracks by artist, album, track number, and title (case-insensitive
/// on text) so that the order never changes.
fn sort_tracks(tracks: &mut [TrackInfo]) {
    tracks.sort_by_cached_key(|track| {
        (
            track.artist.as_deref().unwrap_or_default().to_lowercase(),
            track.album.as_deref().unwrap_or_default().to_lowercase(),
            track.track_number.unwrap_or(u32::MAX),
            track.title.to_lowercase(),
        )
    });
}

/// Returns `true` for entries whose name starts with a dot.
fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::types::GainOrigin;

    use super::*;

    #[test]
    fn supported_extensions_are_recognized() {
        for extension in [
            "flac", "FLAC", "mp3", "opus", "m4a", "wav", "webm", "WEBM", "mka",
        ] {
            let path = PathBuf::from(format!("track.{extension}"));
            assert!(
                is_supported_audio(&path),
                "expected .{extension} to be supported"
            );
        }

        for name in ["track.txt", "cover.jpg", "playlist.m3u", "README"] {
            assert!(
                !is_supported_audio(Path::new(name)),
                "expected {name} to be unsupported"
            );
        }
    }

    #[test]
    fn missing_root_returns_an_empty_report() {
        let dir = TempDir::new();
        let missing = dir.path().join("does-not-exist");

        let report = scan_dir(&missing).expect("missing root must not be an error");
        assert_eq!(report, ScanReport::default());
    }

    #[test]
    fn hidden_and_non_audio_entries_are_skipped_and_corrupt_files_are_reported() {
        let dir = TempDir::new();
        let nested = dir.path().join("nested").join("album");
        let hidden = dir.path().join(".hidden");
        fs::create_dir_all(&nested).expect("create nested directory");
        fs::create_dir_all(&hidden).expect("create hidden directory");

        fs::write(hidden.join("a.flac"), b"not audio").expect("write hidden file");
        fs::write(dir.path().join("cover.jpg"), b"not audio").expect("write cover");
        fs::write(dir.path().join("playlist.m3u"), b"track.flac").expect("write playlist");
        fs::write(nested.join("notes.txt"), b"not audio").expect("write notes");
        let broken = nested.join("broken.flac");
        fs::write(&broken, b"not a valid FLAC file").expect("write corrupt file");

        let report = scan_dir(dir.path()).expect("scan should succeed");

        assert!(report.tracks.is_empty(), "no valid tracks expected");
        assert_eq!(report.errors.len(), 1, "only the corrupt file should fail");
        assert_eq!(report.errors[0].path, broken);
        assert!(
            !report.errors[0].message.is_empty(),
            "error should carry a message"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_cycles_terminate_without_looping() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new();
        let nested = dir.path().join("nested");
        fs::create_dir_all(&nested).expect("create nested directory");
        symlink(dir.path(), nested.join("to-root")).expect("create root symlink");
        symlink(&nested, nested.join("to-self")).expect("create self symlink");

        let report = scan_dir(dir.path()).expect("scan should terminate");

        assert!(report.tracks.is_empty());
        assert!(report.errors.is_empty(), "directory symlinks are skipped");
    }

    #[test]
    fn scans_real_flac_files_when_ffmpeg_is_available() {
        if !ffmpeg_available() {
            eprintln!("skipping ffmpeg scan test: ffmpeg not found in PATH");
            return;
        }

        let dir = TempDir::new();
        let first = dir.path().join("album").join("cd1").join("z-first.flac");
        let second = dir.path().join("album").join("cd2").join("a-second.flac");
        write_flac(&first, "First Song", 1);
        write_flac(&second, "Second Song", 2);

        let report = scan_dir(dir.path()).expect("scan should succeed");

        assert!(
            report.errors.is_empty(),
            "unexpected errors: {:?}",
            report.errors
        );
        assert_eq!(report.tracks.len(), 2);

        let first_track = &report.tracks[0];
        assert_eq!(first_track.title, "First Song");
        assert_eq!(first_track.artist.as_deref(), Some("Scan Artist"));
        assert_eq!(first_track.album.as_deref(), Some("Scan Album"));
        assert_eq!(first_track.track_number, Some(1));
        assert_eq!(first_track.gain.origin, GainOrigin::ReplayGain);
        assert_lufs(first_track.gain.track_lufs, -13.0);
        assert_peak(first_track.gain.track_peak, 0.8);
        assert!(first_track.duration.is_some(), "duration should be read");

        let second_track = &report.tracks[1];
        assert_eq!(second_track.title, "Second Song");
        assert_eq!(second_track.track_number, Some(2));
        assert_eq!(second_track.gain.origin, GainOrigin::ReplayGain);
    }

    fn ffmpeg_available() -> bool {
        Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn write_flac(path: &Path, title: &str, track: u32) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create FLAC parent directory");
        }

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
            ])
            .arg("-metadata")
            .arg(format!("title={title}"))
            .arg("-metadata")
            .arg("artist=Scan Artist")
            .arg("-metadata")
            .arg("album=Scan Album")
            .arg("-metadata")
            .arg(format!("track={track}"))
            .arg("-metadata")
            .arg("REPLAYGAIN_TRACK_GAIN=-5.0 dB")
            .arg("-metadata")
            .arg("REPLAYGAIN_TRACK_PEAK=0.80")
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("failed to spawn ffmpeg");

        assert!(status.success(), "ffmpeg failed to create {path:?}");
    }

    fn assert_lufs(actual: Option<f32>, expected: f32) {
        let actual = actual.expect("expected LUFS value");
        assert!(
            (actual - expected).abs() < 1e-4,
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

    fn unique_temp_path(prefix: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        std::env::temp_dir().join(format!(
            "{prefix}-{}-{timestamp}-{unique}",
            std::process::id()
        ))
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = unique_temp_path("musicah-scan");
            fs::create_dir_all(&path).expect("create temporary directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
