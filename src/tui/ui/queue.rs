//! The right column: queue and cover.

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use crate::engine::Status;
use crate::i18n::Text;
use crate::tui::state::{AppState, Pane};

use crate::types::format_duration;

use super::cover::{CoverProtocols, draw_cover, draw_preview_cover, square_rows_for_cols};
use super::lyrics::draw_lyrics_pane;
use super::main_list::draw_empty_message;
use super::now_playing::draw_now_playing;
use super::rows::{draw_rows, selection_prefix};
use super::style::{ACCENT, MUTED, PLAYING, SECONDARY, bold};
use super::text::{text_width, truncate_chars};
use super::{draw_hrule, draw_section_header};

const COMPACT_MAX_WIDTH: u16 = 60;
const MIN_QUEUE_ROWS: u16 = 6;
/// Heading, the line being sung and the next ones.
const MIN_LYRICS_ROWS: u16 = 9;
pub(super) const PLAYING_ROWS: u16 = 3;

/// Draws the right column: borderless Up Next queue on top, hairline divider,
/// and a dynamically scaled 1:1 square cover preview + centered caption below.
pub(super) fn draw_right_column(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    covers: &mut CoverProtocols,
    t: &Text,
) {
    let show_preview = area.height >= 12 && area.width >= 10;
    if !show_preview {
        draw_queue_or_lyrics(frame, area, state, status, t);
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

    let [queue, divider, preview] = Layout::vertical([
        Constraint::Min(6),
        Constraint::Length(1),
        Constraint::Length(preview_h),
    ])
    .areas(area);

    draw_queue_or_lyrics(frame, queue, state, status, t);
    draw_hrule(frame, divider);
    draw_preview_cover(frame, preview, covers, state.modal_open());
}

fn draw_queue_or_lyrics(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    t: &Text,
) {
    if state.lyrics_replace_queue() {
        draw_lyrics_pane(frame, area, state, status, t);
    } else {
        draw_queue_pane(frame, area, state, t);
    }
}

/// Only queue, cover and what is playing, for a small window kept in a corner.
pub(super) fn draw_compact(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    covers: &mut CoverProtocols,
    t: &Text,
) {
    // In a large window it stays a column, in the middle.
    let width = area.width.min(COMPACT_MAX_WIDTH);
    let x = area.x + (area.width - width) / 2;
    let area = Rect::new(x, area.y, width, area.height);

    let min_rows = if state.queue_hidden() {
        MIN_LYRICS_ROWS
    } else {
        MIN_QUEUE_ROWS
    };
    let room = area.height.saturating_sub(min_rows + 1 + PLAYING_ROWS);
    let cover_rows = square_rows_for_cols(width.saturating_sub(2), covers.font_size).min(room);
    // Smaller than this it would be a stain.
    let cover_rows = if cover_rows < 4 { 0 } else { cover_rows };
    let [queue, divider, cover, playing] = Layout::vertical([
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Length(cover_rows),
        Constraint::Length(PLAYING_ROWS),
    ])
    .areas(area);
    draw_queue_or_lyrics(frame, queue, state, status, t);
    draw_hrule(frame, divider);
    draw_cover(frame, cover, covers, state.modal_open());
    draw_now_playing(frame, playing, state, status, t);
}

pub(super) fn draw_queue_pane(frame: &mut Frame<'_>, area: Rect, state: &AppState, t: &Text) {
    let active = state.pane == Pane::Queue;
    let current_idx = state.queue.current_index();

    let [heading, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(2)]).areas(area);

    let mut summary = state.queue.len().to_string();
    let total: Duration = state
        .queue
        .items()
        .iter()
        .filter_map(|tr| tr.duration)
        .sum();
    if !total.is_zero() && area.width >= 26 {
        summary.push_str(&format!(" · {}", format_duration(total)));
    }
    draw_section_header(frame, heading, t.pane_queue, &summary, active);

    let list_w = list.width as usize;
    if state.queue.is_empty() {
        draw_empty_message(frame, list, &state.keymap.fill(t.empty_queue, t));
        return;
    }
    let tracks = state.queue.items();
    draw_rows(
        frame,
        list,
        tracks.len(),
        state.queue_selected,
        |i, is_sel| {
            let track = &tracks[i];
            let is_cur = current_idx == Some(i);
            let prefix = selection_prefix(is_sel, active);
            let marker = if is_cur { "▶ " } else { "  " };
            let style = if is_cur {
                bold(PLAYING)
            } else if is_sel && active {
                bold(ACCENT)
            } else {
                Style::default().fg(SECONDARY)
            };
            let duration = track.duration.map(format_duration).unwrap_or_default();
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
            let dim = Style::default().fg(MUTED);
            ListItem::new(Line::from(vec![
                prefix,
                Span::styled(marker, style),
                Span::styled(title, style),
                Span::styled(artist, dim),
                Span::raw(" ".repeat(left + 1)),
                Span::styled(duration, dim),
            ]))
        },
    );
}
