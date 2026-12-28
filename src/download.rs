//! Explicit user-initiated offline track downloads.
//!
//! Downloads run only on an explicit user command (`musicah download` or `D` in
//! the TUI). Audio is saved in its original format without transcoding into a
//! flat directory (`music_dir`, default `~/Music`) using a hidden temporary
//! filename during transfer so concurrent local scans never observe partial
//! files, then atomically renamed to a deterministic sanitized name.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::covers::CoverCache;
use crate::source::tags;
use crate::source::ytdlp::YtDlp;
use crate::types::{GainOrigin, TrackInfo, TrackRef};
use crate::{Error, Result};

/// Limits for the `"Artist - Title"` part of a file name. File systems allow
/// 255 bytes (or UTF-16 units) in total, ` [id8].ext` included.
const MAX_BASE_CHARS: usize = 120;
const MAX_BASE_BYTES: usize = 230;

/// Successful offline download ready to be registered in the SQLite library.
#[derive(Clone, Debug, PartialEq)]
pub struct DownloadOutcome {
    /// Canonical path of the downloaded audio file on disk.
    pub path: PathBuf,
    /// Local track metadata (with `TrackRef::Local(path)`) preserving clean
    /// online metadata and any previously measured loudness.
    pub local_info: TrackInfo,
    /// Online reference (`YouTube` / `SoundCloud`) from which the file came.
    pub origin: TrackRef,
}

/// Downloads a track whose metadata (`info`) is already known (TUI or CLI
/// search query) into `dest_dir`.
pub fn download_track(
    ytdlp: &YtDlp,
    info: &TrackInfo,
    dest_dir: &Path,
    cancel: Option<&AtomicBool>,
    show_progress: bool,
) -> Result<DownloadOutcome> {
    if matches!(info.track_ref, TrackRef::Local(_)) {
        return Err(Error::Unsupported("track is already a local file"));
    }
    download_inner(ytdlp, &info.track_ref, Some(info), dest_dir, cancel, show_progress)
}

/// Downloads a YouTube or SoundCloud track directly from its [`TrackRef`],
/// extracting metadata in the same `yt-dlp` invocation (CLI raw URL path).
///
/// If `existing` metadata (e.g. from the library DB) is provided, its stored
/// loudness and non-empty fields are preserved.
pub fn download_online_ref(
    ytdlp: &YtDlp,
    track_ref: &TrackRef,
    existing: Option<&TrackInfo>,
    dest_dir: &Path,
    cancel: Option<&AtomicBool>,
    show_progress: bool,
) -> Result<DownloadOutcome> {
    if matches!(track_ref, TrackRef::Local(_)) {
        return Err(Error::Unsupported("track is already a local file"));
    }
    download_inner(ytdlp, track_ref, existing, dest_dir, cancel, show_progress)
}

fn download_inner(
    ytdlp: &YtDlp,
    track_ref: &TrackRef,
    known_info: Option<&TrackInfo>,
    dest_dir: &Path,
    cancel: Option<&AtomicBool>,
    show_progress: bool,
) -> Result<DownloadOutcome> {
    fs::create_dir_all(dest_dir)?;

    let temp_prefix = unique_temp_prefix(track_ref);
    let temp_template = dest_dir
        .join(format!("{temp_prefix}.%(ext)s"))
        .to_string_lossy()
        .into_owned();

    let need_metadata = known_info.is_none();
    let downloaded = match ytdlp.download(
        track_ref,
        &temp_template,
        need_metadata,
        show_progress,
        cancel,
    ) {
        Ok(dl) => dl,
        Err(err) => {
            cleanup_temp_files(dest_dir, &temp_prefix);
            return Err(err);
        }
    };

    let tmp_path = &downloaded.path;
    let meta = match fs::metadata(tmp_path) {
        Ok(m) if m.is_file() && m.len() > 0 => m,
        Ok(_) => {
            cleanup_temp_files(dest_dir, &temp_prefix);
            return Err(Error::Media(format!(
                "downloaded file is missing or empty: {}",
                tmp_path.display()
            )));
        }
        Err(err) => {
            cleanup_temp_files(dest_dir, &temp_prefix);
            return Err(Error::Io(io::Error::new(
                err.kind(),
                format!("cannot verify downloaded file {}: {err}", tmp_path.display()),
            )));
        }
    };
    let _ = meta;

    let merged_online = merge_online_info(track_ref, known_info, downloaded.metadata.as_ref());
    let ext = tmp_path
        .extension()
        .and_then(|e| e.to_str())
        .map(sanitize_extension)
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "webm".to_string());

    let final_path = dest_dir.join(build_filename(&merged_online, &ext));
    if tmp_path != &final_path
        && let Err(err) = fs::rename(tmp_path, &final_path)
    {
        cleanup_temp_files(dest_dir, &temp_prefix);
        return Err(Error::Io(err));
    }
    cleanup_temp_files(dest_dir, &temp_prefix);

    let canonical = final_path.canonicalize().unwrap_or(final_path);
    let local_info = build_local_track_info(&canonical, &merged_online);

    // Warm the disk cover cache (best-effort) so artwork displays offline too.
    if let Some(cover) = &local_info.cover
        && (cover.starts_with("http://") || cover.starts_with("https://"))
    {
        let _ = CoverCache::default().load_url(cover);
    }

    Ok(DownloadOutcome {
        path: canonical,
        local_info,
        origin: merged_online.track_ref,
    })
}

fn merge_online_info(
    track_ref: &TrackRef,
    known: Option<&TrackInfo>,
    fetched: Option<&TrackInfo>,
) -> TrackInfo {
    match (known, fetched) {
        (Some(k), Some(f)) => TrackInfo {
            track_ref: k.track_ref.clone(),
            title: if k.title.is_empty() {
                f.title.clone()
            } else {
                k.title.clone()
            },
            artist: k.artist.clone().or_else(|| f.artist.clone()),
            album: k.album.clone().or_else(|| f.album.clone()),
            track_number: k.track_number.or(f.track_number),
            duration: k.duration.or(f.duration),
            cover: k.cover.clone().or_else(|| f.cover.clone()),
            gain: if k.gain.origin != GainOrigin::Unknown {
                k.gain
            } else {
                f.gain
            },
        },
        (Some(k), None) => k.clone(),
        (None, Some(f)) => f.clone(),
        (None, None) => TrackInfo::new(track_ref.clone(), short_id_for_ref(track_ref)),
    }
}

fn build_local_track_info(path: &Path, online: &TrackInfo) -> TrackInfo {
    let mut local = TrackInfo {
        track_ref: TrackRef::Local(path.to_path_buf()),
        title: online.title.clone(),
        artist: online.artist.clone(),
        album: online.album.clone(),
        track_number: online.track_number,
        duration: online.duration,
        cover: online.cover.clone(),
        gain: online.gain,
    };
    if let Ok(scanned) = tags::read_local_detailed(path) {
        if local.duration.is_none() {
            local.duration = scanned.info.duration;
        }
        if local.gain.origin == GainOrigin::Unknown
            && scanned.info.gain.origin != GainOrigin::Unknown
        {
            local.gain = scanned.info.gain;
        }
        if local.artist.is_none() {
            local.artist = scanned.info.artist;
        }
        if local.album.is_none() {
            local.album = scanned.info.album;
        }
        if local.track_number.is_none() {
            local.track_number = scanned.info.track_number;
        }
    }
    local
}

/// Deterministic, sanitized flat filename with extension, e.g.
/// `Deftones - Change (In the House of Flies) [hzRltUL5].webm`.
pub fn build_filename(info: &TrackInfo, ext: &str) -> String {
    let ext = sanitize_extension(ext);
    let stem = build_filename_stem(info);
    if ext.is_empty() {
        stem
    } else {
        format!("{stem}.{ext}")
    }
}

/// Deterministic, sanitized flat filename stem without extension.
pub fn build_filename_stem(info: &TrackInfo) -> String {
    let id8 = short_id_for_ref(&info.track_ref);
    let title = sanitize_component(&info.title);
    let artist = info
        .artist
        .as_deref()
        .map(sanitize_component)
        .filter(|a| !a.is_empty());

    let base = match (artist, title.is_empty()) {
        (Some(a), false) => {
            let prefix = format!("{a} - ");
            if title
                .to_lowercase()
                .starts_with(&prefix.to_lowercase())
            {
                title
            } else {
                format!("{a} - {title}")
            }
        }
        (Some(a), true) => a,
        (None, false) => title,
        (None, true) => "track".to_string(),
    };

    let base = truncate_name(&base);
    let base = if base.is_empty() {
        "track".to_string()
    } else {
        base
    };
    format!("{base} [{id8}]")
}

/// Stable 8-character ASCII identifier suffix for avoiding filename collisions
/// across homonymous tracks.
pub fn short_id_for_ref(track_ref: &TrackRef) -> String {
    match track_ref {
        TrackRef::YouTube(id) => {
            let clean: String = id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(8)
                .collect();
            if clean.is_empty() {
                format!("{:08x}", fnv1a_32(id.as_bytes()))
            } else {
                clean
            }
        }
        TrackRef::SoundCloud(url) | TrackRef::Http(url) => {
            format!("{:08x}", fnv1a_32(url.as_bytes()))
        }
        TrackRef::Local(path) => {
            format!("{:08x}", fnv1a_32(path.to_string_lossy().as_bytes()))
        }
    }
}

fn sanitize_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        let forbidden = matches!(
            ch,
            '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        ) || ch.is_control();
        if forbidden || ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim_matches(|c: char| c == ' ' || c == '.').to_string()
}

fn sanitize_extension(ext: &str) -> String {
    ext.trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .take(8)
        .collect()
}

fn truncate_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars().take(MAX_BASE_CHARS) {
        if out.len() + ch.len_utf8() > MAX_BASE_BYTES {
            break;
        }
        out.push(ch);
    }
    while out.ends_with([' ', '.']) {
        out.pop();
    }
    out
}

fn unique_temp_prefix(track_ref: &TrackRef) -> String {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let id8 = short_id_for_ref(track_ref);
    format!(".musicah-dl-{}-{id8}-{seq}", std::process::id())
}

/// Removes any leftover temporary or `.part` files matching `prefix` inside
/// `dest_dir` after a cancelled, failed, or renamed download.
fn cleanup_temp_files(dest_dir: &Path, prefix: &str) {
    let Ok(entries) = fs::read_dir(dest_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_formats_artist_and_title_with_youtube_id_prefix() {
        let mut info = TrackInfo::new(
            TrackRef::YouTube("hzRltUL5M3k".to_string()),
            "Change (In the House of Flies)",
        );
        info.artist = Some("Deftones".to_string());
        assert_eq!(
            build_filename(&info, "webm"),
            "Deftones - Change (In the House of Flies) [hzRltUL5].webm"
        );
    }

    #[test]
    fn filename_avoids_duplicate_artist_prefix_and_sanitizes_forbidden_chars() {
        let mut info = TrackInfo::new(
            TrackRef::YouTube("abcDEF12345".to_string()),
            "AC/DC: Back *In* Black? \"Live\"",
        );
        info.artist = Some("AC/DC".to_string());
        let name = build_filename(&info, ".M4A");
        assert!(!name.contains('/'));
        assert!(!name.contains(':'));
        assert!(!name.contains('*'));
        assert!(!name.contains('?'));
        assert!(!name.contains('"'));
        assert!(name.ends_with("[abcDEF12].m4a"));

        let mut dup = TrackInfo::new(
            TrackRef::YouTube("abcDEF12345".to_string()),
            "Deftones - Digital Bath",
        );
        dup.artist = Some("Deftones".to_string());
        assert_eq!(
            build_filename(&dup, "webm"),
            "Deftones - Digital Bath [abcDEF12].webm"
        );
    }

    #[test]
    fn filename_handles_missing_artist_empty_title_and_long_unicode() {
        let no_artist = TrackInfo::new(
            TrackRef::SoundCloud("https://soundcloud.com/artist/track".to_string()),
            "Solo Track",
        );
        let sc_name = build_filename(&no_artist, "m4a");
        assert!(sc_name.starts_with("Solo Track ["));
        assert!(sc_name.ends_with("].m4a"));
        assert_eq!(
            sc_name,
            build_filename(&no_artist, "m4a"),
            "SoundCloud filename must be deterministic"
        );

        let empty = TrackInfo::new(TrackRef::YouTube("dQw4w9WgXcQ".to_string()), "///...   ");
        assert_eq!(build_filename(&empty, "webm"), "track [dQw4w9Wg].webm");

        let long_title = "à".repeat(250);
        let long = TrackInfo::new(TrackRef::YouTube("dQw4w9WgXcQ".to_string()), long_title);
        let stem = build_filename_stem(&long);
        assert!(stem.ends_with(" [dQw4w9Wg]"));
        assert!(stem.chars().count() <= MAX_BASE_CHARS + 11);
    }

    #[test]
    fn download_track_rejects_local_ref() {
        let info = TrackInfo::new(TrackRef::Local(PathBuf::from("/music/a.flac")), "A");
        let err = download_track(
            &YtDlp::for_download(),
            &info,
            Path::new("/tmp"),
            None,
            false,
        )
        .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)));
    }

    #[test]
    fn long_names_fit_the_file_system_in_every_script() {
        for letter in ['a', '\u{e8}', '\u{97f3}', '\u{1f3b5}'] {
            let info = TrackInfo::new(
                TrackRef::YouTube("dQw4w9WgXcQ".into()),
                letter.to_string().repeat(300),
            );
            let name = build_filename(&info, "webm");
            assert!(name.len() <= 255, "{letter}: {} bytes", name.len());
            assert!(name.ends_with(" [dQw4w9Wg].webm"), "{name}");
        }
    }
}
