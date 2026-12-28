//! The right column: queue and cover.

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState};

use crate::i18n::Text;
use crate::tui::state::{AppState, Pane};

use super::cover::{CoverProtocols, draw_preview_cover, square_rows_for_cols};
use super::main_list::draw_empty_message;
use super::text::{format_mmss, text_width, truncate_chars};
use super::{draw_hrule, draw_section_header};

/// Draws the right column: borderless Up Next queue on top, hairline divider,
/// and a dynamically scaled 1:1 square cover preview + centered caption below.
pub(super) fn draw_right_column(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    covers: &mut CoverProtocols,
    t: &Text,
    modal_open: bool,
) {
    let show_preview = area.height >= 12 && area.width >= 10;
    if !show_preview {
        draw_queue_pane(frame, area, state, t);
        return;
    }

    let pad_w = area.width.saturating_sub(2);
    let ideal_cover_rows = square_rows_for_cols(pad_w, covers.font_size);
    let caption_rows: u16 = if covers.preview_title.is_some() { 2 } else { 0 };
    // Reserve at least 6 rows for Queue + 1 row for the divider.
    let max_preview_h = area.height.saturating_sub(7);
    let preview_h = ideal_cover_rows
        .saturating_add(caption_rows)
        .min(max_preview_h)
        .max(4);

    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(6),
            Constraint::Length(1),
            Constraint::Length(preview_h),
        ])
        .split(area);

    draw_queue_pane(frame, parts[0], state, t);
    draw_hrule(frame, parts[1]);
    draw_preview_cover(frame, parts[2], covers, modal_open);
}

pub(super) fn draw_queue_pane(frame: &mut Frame<'_>, area: Rect, state: &AppState, t: &Text) {
    let active = state.pane == Pane::Queue;
    let current_idx = state.queue.current_index();

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(2)])
        .split(area);

    let mut summary = state.queue.len().to_string();
    let total: Duration = state
        .queue
        .items()
        .iter()
        .filter_map(|tr| tr.duration)
        .sum();
    if !total.is_zero() && area.width >= 26 {
        summary.push_str(&format!(" · {}", format_mmss(total)));
    }
    draw_section_header(frame, rows[0], t.pane_queue, &summary, active);

    let list_w = rows[1].width as usize;
    if state.queue.is_empty() {
        draw_empty_message(frame, rows[1], t.empty_queue);
        return;
    }
    let items: Vec<ListItem<'_>> = {
        let sel_idx = state.queue_selected.min(state.queue.len() - 1);
        state
            .queue
            .items()
            .iter()
            .enumerate()
            .map(|(i, track)| {
                let is_cur = current_idx == Some(i);
                let is_sel = i == sel_idx;
                let prefix = if is_sel && active {
                    Span::styled("▎ ", Style::default().fg(Color::Cyan))
                } else if is_sel {
                    Span::styled("▸ ", Style::default().fg(Color::DarkGray))
                } else {
                    Span::raw("  ")
                };
                let marker = if is_cur { "▶ " } else { "  " };
                let style = if is_cur {
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                } else if is_sel && active {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Gray)
                };
                let duration = track.duration.map(format_mmss).unwrap_or_default();
                let room = list_w.saturating_sub(4 + text_width(&duration) + 2);
                let title = truncate_chars(&track.title, room);
                let mut left = room.saturating_sub(text_width(&title));
                let artist = match &track.artist {
                    Some(artist) if left >= 7 => {
                        format!(" — {}", truncate_chars(artist, left - 3))
                    }
                    _ => String::new(),
                };
                left = left.saturating_sub(text_width(&artist));
                let dim = Style::default().fg(Color::DarkGray);
                ListItem::new(Line::from(vec![
                    prefix,
                    Span::styled(marker, style),
                    Span::styled(title, style),
                    Span::styled(artist, dim),
                    Span::raw(" ".repeat(left + 1)),
                    Span::styled(duration, dim),
                ]))
            })
            .collect()
    };

    let list = List::new(items);
    let mut list_state = ListState::default();
    list_state.select(Some(state.queue_selected.min(state.queue.len() - 1)));
    frame.render_stateful_widget(list, rows[1], &mut list_state);
}
