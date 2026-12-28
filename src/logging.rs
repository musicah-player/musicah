//! Log file (`~/.local/state/musicah/musicah.log`), because the interface owns
//! the terminal.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::paths::default_state_dir;

/// Default maximum log size before rotating to `<path>.old` on startup (2 MiB).
pub const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub enum Level {
    Error,
    Warn,
    Info,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
        }
    }
}

/// Self-contained file logger instance.
pub struct FileLogger {
    file: Mutex<File>,
}

impl FileLogger {
    /// Opens (or creates) a log file at `path`, creating missing parent
    /// directories and rotating to `<path>.old` if the file already meets or
    /// exceeds `max_bytes`.
    pub fn open(path: &Path, max_bytes: u64) -> crate::Result<Self> {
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
        })
    }

    /// Writes one single-line entry.
    /// Never panics and never writes to stdout or stderr.
    pub fn write_entry(&self, level: Level, target: &str, message: &str) {
        let Ok(mut file) = self.file.lock() else {
            return;
        };
        let (secs, millis) = timestamp_parts();
        let clean = message.replace(['\r', '\n'], " ");
        let _ = writeln!(
            file,
            "{secs}.{millis:03} [{}] {target}: {clean}",
            level.tag()
        );
    }
}

static GLOBAL: OnceLock<FileLogger> = OnceLock::new();

/// Starts writing to the log file. More than once is a harmless no-op.
pub fn init() -> crate::Result<()> {
    if GLOBAL.get().is_none() {
        let path = default_state_dir().join("musicah.log");
        let _ = GLOBAL.set(FileLogger::open(&path, MAX_LOG_BYTES)?);
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;

    #[test]
    fn creates_dirs_and_writes_one_line_per_entry() {
        let dir = TempDir::new();
        let path = dir.join("nested").join("musicah.log");
        let logger = FileLogger::open(&path, MAX_LOG_BYTES).unwrap();

        logger.write_entry(Level::Warn, "http", "retrying\nafter\r\n403");
        logger.write_entry(Level::Error, "ytdlp", "failed");

        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("[WARN] http: retrying after  403"));
        assert!(lines[1].contains("[ERROR] ytdlp: failed"));
    }

    #[test]
    fn rotates_when_exceeding_max_bytes() {
        let dir = TempDir::new();
        let path = dir.join("musicah.log");
        fs::write(&path, vec![b'x'; 128]).unwrap();

        let logger = FileLogger::open(&path, 64).unwrap();
        logger.write_entry(Level::Info, "app", "fresh start");

        let backup = rotated_path(&path);
        assert!(backup.is_file());
        assert_eq!(fs::metadata(&backup).unwrap().len(), 128);

        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content.lines().count(), 1);
        assert!(content.contains("fresh start"));
    }
}
