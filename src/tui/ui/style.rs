//! Colors by their meaning. They come from the 16 of the terminal, so that the
//! interface follows the theme of the user.

use ratatui::style::{Color, Modifier, Style};

/// Selection, titles, keys and progress.
pub(super) const ACCENT: Color = Color::Cyan;
/// Text next to the main one: artists, details.
pub(super) const SECONDARY: Color = Color::Gray;
/// Lines, hints and numbers that should not stand out.
pub(super) const MUTED: Color = Color::DarkGray;
/// The track that is playing.
pub(super) const PLAYING: Color = Color::Green;
/// Messages, and a track that is starting.
pub(super) const NOTICE: Color = Color::Yellow;

/// Something that is missing.
pub(super) const ALERT: Color = Color::Red;

pub(super) fn bold(color: Color) -> Style {
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}
