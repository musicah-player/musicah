//! Copies of the programs found on this computer, and their versions.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use std::{fs, io, thread};

use super::YTDLP;

/// Dotted numeric version, such as `2026.12.12`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Version(pub(super) Vec<u32>);

impl Version {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let parts: Option<Vec<u32>> = text
            .trim()
            .trim_start_matches('v')
            .split('.')
            .map(|part| part.parse().ok())
            .collect();
        parts.map(Version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // yt-dlp versions are dates, with two-digit months and days.
        let is_date = self.0.first().is_some_and(|year| *year > 2000);
        for (i, part) in self.0.iter().enumerate() {
            match i {
                0 => write!(f, "{part}")?,
                _ if is_date => write!(f, ".{part:02}")?,
                _ => write!(f, ".{part}")?,
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ToolCopy {
    pub(super) version: Version,
    pub(super) program: PathBuf,
}

pub(super) fn find_in_path(name: &str) -> Option<PathBuf> {
    let file = OsString::from(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}

/// Subdirectories named after a version, oldest first.
pub(super) fn scan_dirs(dir: &Path) -> Vec<(Version, PathBuf)> {
    let mut found: Vec<(Version, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let version = Version::parse(&entry.file_name().to_string_lossy())?;
            Some((version, entry.path()))
        })
        .collect();
    found.sort();
    found
}

pub(super) fn scan_copies(dir: &Path) -> Vec<ToolCopy> {
    scan_dirs(dir)
        .into_iter()
        .filter_map(|(version, dir)| {
            managed_program(&dir).map(|program| ToolCopy { version, program })
        })
        .collect()
}

/// The program in an unpacked yt-dlp archive; its name depends on the system.
pub(super) fn managed_program(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(YTDLP))
        })
}

/// `2026.12.12` (yt-dlp) or `deno 2.9.10 (stable, …)` and more lines (Deno).
pub(super) fn parse_version_output(text: &str) -> Option<Version> {
    text.lines()
        .next()?
        .split_whitespace()
        .find_map(Version::parse)
}

pub(super) fn program_version(program: &Path) -> Option<Version> {
    let mut command = Command::new(program);
    command.arg("--version").stdin(Stdio::null());
    let output = output_when_free(&mut command).ok()?;
    output
        .status
        .success()
        .then(|| parse_version_output(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}

/// Runs a program that may have just been written. Another process that starts
/// in that moment holds the file for an instant, and Linux refuses to run it:
/// that does not mean that the program is broken.
fn output_when_free(command: &mut Command) -> io::Result<Output> {
    for _ in 0..50 {
        match command.output() {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy => {
                thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
    command.output()
}

/// `ffmpeg version 8.1.3 Copyright …`, or `n8.1`, or the name of a build.
pub(super) fn ffmpeg_version(program: &Path) -> Option<String> {
    let output = Command::new(program)
        .arg("-version")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.strip_prefix("ffmpeg version ")?
        .split_whitespace()
        .next()
        .map(str::to_owned)
}
