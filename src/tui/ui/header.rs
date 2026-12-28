//! The first and the last line: what is playing, and the keys that help here.

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::engine::Status;
use crate::i18n::Text;
use crate::queue::RepeatMode;
use crate::tui::state::{AppState, NavItem, Pane, TrackListKind};

use super::rows::DOWNLOADED_SYMBOL;
use super::text::{text_width, truncate_chars};

/// Narrowest window whose header also shows the audio format.
const HEADER_FORMAT_MIN: u16 = 100;

/// The few keys that matter for the focused pane, on the last row. Hints that
/// do not fit are left out; the way to the full help always stays.
pub(super) fn draw_hints(frame: &mut Frame<'_>, area: Rect, state: &AppState, t: &Text) {
    let hints = contextual_hints(state, t);
    let hint_width = |(key, label): &(&str, &str)| text_width(key) + 1 + text_width(label);
    let help = ("F1", t.hint_all_keys);
    let mut room = (area.width as usize).saturating_sub(2 + hint_width(&help));
    let mut shown = Vec::new();
    for hint in hints {
        let needed = hint_width(&hint) + 3;
        if needed > room {
            break;
        }
        room -= needed;
        shown.push(hint);
    }
    shown.push(help);

    let dim = Style::default().fg(Color::DarkGray);
    let mut spans = vec![Span::raw(" ")];
    for (i, (key, label)) in shown.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", dim));
        }
        spans.push(Span::styled(key, Style::default().fg(Color::Cyan)));
        spans.push(Span::styled(format!(" {label}"), dim));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn contextual_hints(state: &AppState, t: &Text) -> Vec<(&'static str, &'static str)> {
    let mut hints = Vec::new();
    match state.pane {
        Pane::Library => {
            hints.push((t.key_enter, t.hint_open));
            hints.push(("/", t.hint_search));
            hints.push(("4-9", t.hint_sections));
            hints.push(("n", t.hint_new_playlist));
            if matches!(state.selected_nav(), Some(NavItem::Playlist(_))) {
                hints.push(("e", t.hint_rename));
                hints.push(("d", t.hint_delete));
            }
        }
        Pane::Main => {
            let on_track = state.selected_track().is_some();
            let on_album = state.highlighted_album().is_some();
            if on_track {
                hints.push((t.key_enter, t.hint_play));
                hints.push(("a", t.hint_queue));
                hints.push(("s", t.hint_favorite));
                hints.push(("m", t.hint_playlist));
                if state.current_playlist_id().is_some() {
                    hints.push(("d", t.hint_remove));
                } else if matches!(state.track_list_kind(), Some(TrackListKind::Album(_))) {
                    hints.push(("b", t.hint_save_album));
                }
            } else if on_album {
                hints.push((t.key_enter, t.hint_open));
                hints.push(("a", t.hint_queue));
                hints.push(("b", t.hint_save_album));
            } else if !state.main_view.is_empty() {
                hints.push((t.key_enter, t.hint_open));
            }
            if state.can_go_back() {
                hints.push(("Esc", t.hint_back));
            }
            hints.push(("/", t.hint_search));
        }
        Pane::Queue => {
            if !state.queue.is_empty() {
                hints.push((t.key_enter, t.hint_play));
                hints.push(("d", t.hint_remove));
                hints.push(("J/K", t.hint_move));
                hints.push(("w", t.hint_save));
                hints.push(("c", t.hint_clear));
            }
            if !state.undo.is_empty() {
                hints.push(("u", t.hint_undo));
            }
            hints.push(("/", t.hint_search));
        }
    }
    hints
}

pub(super) fn draw_header(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    show_help_key: bool,
    t: &Text,
) {
    let repeat_label = match state.queue.repeat() {
        RepeatMode::Off => t.repeat_off,
        RepeatMode::All => t.repeat_all,
        RepeatMode::One => t.repeat_one,
    };
    let shuffle_label = if state.queue.shuffle() { t.on } else { t.off };

    let vol = (status.volume * 100.0).round().clamp(0.0, 100.0) as u32;
    let mut right = format!("{} {vol}% ", t.volume_label);
    if let Some(f) = &status.format
        && area.width >= HEADER_FORMAT_MIN
    {
        let khz = f64::from(f.sample_rate) / 1000.0;
        right = format!("{} {khz:.1}kHz · {right}", f.codec);
    }
    let right_w = text_width(&right);
    // One blank column always separates the two sides.
    let mut room = (area.width as usize).saturating_sub(right_w + 1);
    let mut spans: Vec<Span<'_>> = Vec::new();
    let mut push = |text: String, style: Style| {
        let text = truncate_chars(&text, room);
        room = room.saturating_sub(text_width(&text));
        spans.push(Span::styled(text, style));
    };
    let bold = |color: Color| Style::default().fg(color).add_modifier(Modifier::BOLD);

    push(
        " MUSICAH".to_string(),
        Style::default().add_modifier(Modifier::BOLD),
    );
    // In narrow windows a message takes the place of the modes.
    if state.toast.is_none() || area.width >= HEADER_FORMAT_MIN {
        push(
            format!(
                "   {}:{repeat_label} · {}:{shuffle_label}",
                t.repeat_label, t.shuffle_label
            ),
            Style::default().fg(Color::DarkGray),
        );
        if show_help_key {
            push(format!(" · {}", t.f1_help), bold(Color::Cyan));
        }
    }
    if let Some((done, total)) = state.download_progress() {
        push(
            format!("   {DOWNLOADED_SYMBOL} {done}/{total}"),
            bold(Color::Green),
        );
    }
    if let Some(toast) = &state.toast {
        push(format!("   {toast}"), bold(Color::Yellow));
    }

    let parts = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(u16::try_from(right_w).unwrap_or(area.width)),
        ])
        .split(area);
    frame.render_widget(Paragraph::new(Line::from(spans)), parts[0]);
    frame.render_widget(
        Paragraph::new(Line::styled(right, Style::default().fg(Color::DarkGray))),
        parts[1],
    );
}
