//! What the commands print, and the raw mode of the terminal.

use std::io;
use std::time::Duration;

use crossterm::terminal;

use crate::engine::{PlaybackState, Status};
use crate::types::{StreamFormat, TrackInfo};

pub(super) fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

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
        eprint!("\r{text}\r\n");
    } else {
        eprintln!("{text}");
    }
}

pub(super) fn restore_raw(raw: &mut Option<RawModeGuard>, interactive: bool) {
    if let Some(guard) = raw.as_mut() {
        guard.restore();
    }
    if interactive {
        eprintln!();
    }
}

/// Restores the terminal even when the player exits through a panic.
pub(super) struct RawModeGuard {
    active: bool,
}

impl RawModeGuard {
    pub(super) fn enable() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(RawModeGuard { active: true })
    }

    fn restore(&mut self) {
        if self.active {
            let _ = terminal::disable_raw_mode();
            self.active = false;
        }
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        self.restore();
    }
}
