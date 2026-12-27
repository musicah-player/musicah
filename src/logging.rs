//! Lightweight file logger writing to `~/.local/state/musicah/musicah.log`.
//!
//! Because stdout and stderr belong to the TUI, runtime diagnostics go strictly
//! to a rotated log file and never print to the terminal.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::default_state_dir;

/// Default maximum log size before rotating to `<path>.old` on startup (2 MiB).
pub const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
        }
    }
}

/// Self-contained file logger instance.
pub struct FileLogger {
    file: Mutex<File>,
    max_level: Level,
}

impl FileLogger {
    /// Opens (or creates) a log file at `path`, creating missing parent
    /// directories and rotating to `<path>.old` if the file already meets or
    /// exceeds `max_bytes`.
    pub fn open(path: &Path, max_level: Level, max_bytes: u64) -> crate::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        if max_bytes > 0
            && let Ok(meta) = fs::metadata(path)
            && meta.len() >= max_bytes
        {
            let backup = rotated_path(path);
            let _ = fs::rename(path, backup);
        }

        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            file: Mutex::new(file),
            max_level,
        })
    }

    /// Writes one single-line entry when `level <= self.max_level`.
    /// Never panics and never writes to stdout or stderr.
    pub fn write_entry(&self, level: Level, target: &str, message: &str) {
        if level > self.max_level {
            return;
        }
        let Ok(mut file) = self.file.lock() else {
            return;
        };
        let (secs, millis) = timestamp_parts();
        let clean = sanitize_line(message);
        let _ = writeln!(file, "{secs}.{millis:03} [{}] {target}: {clean}", level.tag());
    }
}

static GLOBAL: OnceLock<FileLogger> = OnceLock::new();

/// Initializes the global file logger at `path`.
/// Calling `init` more than once is a harmless no-op.
pub fn init(path: &Path, max_level: Level) -> crate::Result<()> {
    if GLOBAL.get().is_some() {
        return Ok(());
    }
    let logger = FileLogger::open(path, max_level, MAX_LOG_BYTES)?;
    let _ = GLOBAL.set(logger);
    Ok(())
}

/// Initializes the global file logger at `default_state_dir().join("musicah.log")`.
pub fn init_default(max_level: Level) -> crate::Result<()> {
    init(&default_state_dir().join("musicah.log"), max_level)
}

/// Logs a single entry if the global logger is initialized.
pub fn log(level: Level, target: &str, message: &str) {
    if let Some(logger) = GLOBAL.get() {
        logger.write_entry(level, target, message);
    }
}

pub fn error(target: &str, message: &str) {
    log(Level::Error, target, message);
}

pub fn warn(target: &str, message: &str) {
    log(Level::Warn, target, message);
}

pub fn info(target: &str, message: &str) {
    log(Level::Info, target, message);
}

pub fn debug(target: &str, message: &str) {
    log(Level::Debug, target, message);
}

fn rotated_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn timestamp_parts() -> (u64, u32) {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (duration.as_secs(), duration.subsec_millis())
}

fn sanitize_line(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for ch in message.chars() {
        match ch {
            '\r' | '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn temp_dir() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!("musicah-log-{}-{nanos}-{id}", std::process::id()))
    }

    #[test]
    fn creates_dirs_filters_levels_and_sanitizes_newlines() {
        let dir = temp_dir();
        let path = dir.join("nested").join("musicah.log");
        let logger = FileLogger::open(&path, Level::Info, MAX_LOG_BYTES).unwrap();

        logger.write_entry(Level::Debug, "engine", "hidden debug");
        logger.write_entry(Level::Info, "engine", "loaded\ntrack\r\nok");
        logger.write_entry(Level::Warn, "http", "retrying");
        logger.write_entry(Level::Error, "ytdlp", "failed");

        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(!content.contains("hidden debug"));
        assert!(lines[0].contains("[INFO] engine: loaded track  ok"));
        assert!(lines[1].contains("[WARN] http: retrying"));
        assert!(lines[2].contains("[ERROR] ytdlp: failed"));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rotates_when_exceeding_max_bytes() {
        let dir = temp_dir();
        let path = dir.join("musicah.log");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, vec![b'x'; 128]).unwrap();

        let logger = FileLogger::open(&path, Level::Info, 64).unwrap();
        logger.write_entry(Level::Info, "app", "fresh start");

        let backup = rotated_path(&path);
        assert!(backup.is_file());
        assert_eq!(fs::metadata(&backup).unwrap().len(), 128);

        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content.lines().count(), 1);
        assert!(content.contains("fresh start"));

        fs::remove_dir_all(&dir).unwrap();
    }
}
