//! What the commands print, and the raw mode of the terminal.

use std::io;
use std::path::Path;

use crossterm::terminal;
use serde_json::json;

use crate::engine::{PlaybackState, Status};
use crate::types::{StreamFormat, TrackInfo, format_duration};

pub(super) fn format_track(info: &TrackInfo) -> String {
    let mut line = format!("♪ {}", info.title);
    if let Some(artist) = &info.artist {
        line.push_str(" · ");
        line.push_str(artist);
    }
    if let Some(album) = &info.album {
        line.push_str(" · ");
        line.push_str(album);
    }
    printable(&line).replace('\n', " ")
}

/// Windows spells the full path of a file as `\\?\C:\…`, which many programs
/// do not accept.
pub(super) fn format_path(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC") => plain.to_owned(),
        _ => text,
    }
}

/// The tracks found, for other programs to read.
pub(super) fn tracks_json(tracks: &[TrackInfo]) -> serde_json::Value {
    let track = |info: &TrackInfo| {
        json!({
            "title": info.title,
            "artist": info.artist,
            "album": info.album,
            "duration": info.duration.map(|duration| duration.as_secs()),
            "plays": info.online_plays,
            "url": info.track_ref.link(),
        })
    };
    tracks.iter().map(track).collect()
}

fn state_icon(state: PlaybackState) -> &'static str {
    match state {
        PlaybackState::Playing => "▶",
        PlaybackState::Paused => "⏸",
        PlaybackState::Loading => "…",
        PlaybackState::Stopped => "■",
    }
}

pub(super) fn format_status_line(status: &Status) -> String {
    let format = status.format.as_ref().map_or_else(
        || "unknown".to_string(),
        |format: &StreamFormat| {
            format!(
                "{} {:.1} kHz {}ch",
                format.codec,
                f64::from(format.sample_rate) / 1000.0,
                format.channels
            )
        },
    );
    let duration = status
        .duration
        .map_or_else(|| "--:--".to_string(), format_duration);
    let volume = (status.volume * 100.0).round().clamp(0.0, 100.0) as u32;
    // Only an exact unity volume and unity gain skip sample multiplication.
    let gain = if status.volume == 1.0 && status.gain_db == 0.0 {
        "bit-transparent".to_string()
    } else {
        let gain_db = if status.gain_db == 0.0 {
            0.0
        } else {
            status.gain_db
        };
        format!("gain {gain_db:+.1} dB")
    };
    let mut line = format!(
        "{} {} / {} · {} · vol {volume}% · {gain} · {} underrun",
        state_icon(status.state),
        format_duration(status.position),
        duration,
        format,
        status.underruns
    );
    if status.output_errors > 0 {
        let plural = if status.output_errors == 1 { "" } else { "s" };
        line.push_str(&format!(" · {} output error{plural}", status.output_errors));
    }
    line
}

pub(super) fn print_status(status: &Status, interactive: bool) {
    let line = format_status_line(status);
    if interactive {
        // Carriage return + clear to end of line: one honest updating line.
        // A line that wraps could not be written over.
        let columns = terminal::size().map_or(80, |(columns, _)| usize::from(columns));
        let line: String = line.chars().take(columns.saturating_sub(1)).collect();
        eprint!("\r{line}\x1b[K");
    } else {
        eprintln!("{line}");
    }
}

/// Titles and messages from outside must not control the terminal.
fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect()
}

pub(super) fn print_error(error: &impl std::fmt::Display) {
    eprintln!("error: {}", printable(&error.to_string()));
}

pub(super) fn write_line(interactive: bool, text: &str) {
    let text = printable(text);
    if interactive {
        // Raw mode disables the usual newline -> carriage return mapping.
        eprint!("\r{text}\x1b[K\r\n");
    } else {
        eprintln!("{text}");
    }
}

/// Restores the terminal, even when the player exits through a panic, and
/// leaves the status line.
pub(super) struct RawModeGuard;

impl RawModeGuard {
    pub(super) fn enable() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(RawModeGuard)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        eprintln!();
    }
}
