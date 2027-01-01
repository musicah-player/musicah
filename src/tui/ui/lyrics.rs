//! The lyrics, which scroll with the music.

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::engine::Status;
use crate::i18n::Text;
use crate::lyrics::Lyrics;
use crate::tui::state::{AppState, LyricsScroll};

use super::cover::{CoverProtocols, draw_cover, square_area_in};
use super::draw_section_header;
use super::main_list::draw_empty_message;
use super::meters::{MeterState, draw_meter_bar};
use super::now_playing::draw_now_playing;
use super::queue::{PLAYING_ROWS, draw_queue_pane};
use super::style::{ACCENT, MUTED, SECONDARY, bold};
use super::text::text_width;

/// Longer lines are hard to follow.
const MAX_LINE_WIDTH: u16 = 64;
/// Lines after the one being sung that stand out, to be read in time.
const NEXT_LINES: usize = 2;
/// Further than this the text jumps, for example after moving in the track.
const MAX_SCROLL: i32 = 12;
/// Where the title and the time of the track still fit.
const MIN_COVER_WIDTH: u16 = 30;
/// In smaller windows the cover needs the room more than the levels do.
const METERS_MIN_ROWS: u16 = 22;
const METERS_MIN_WIDTH: u16 = 42;

/// With a heading, in the place of the queue.
pub(super) fn draw_lyrics_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    t: &Text,
) {
    let [heading, _, text] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(area);
    draw_section_header(frame, heading, t.pane_lyrics, guessed(state, t), false);
    draw_text(frame, text, state, status, t);
}

/// The whole window: a large cover with track and levels below, and the lyrics, or the
/// queue for a track that has none.
pub(super) fn draw_full(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    (status, meters): (&Status, &MeterState),
    covers: &mut CoverProtocols,
    t: &Text,
) {
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(46), Constraint::Min(20)]).areas(area);
    let show_meters =
        state.show_meters && left.height >= METERS_MIN_ROWS && left.width >= METERS_MIN_WIDTH + 6;
    let meter_rows = if show_meters { 3 } else { 0 };
    // One row between cover and track, and one above and below.
    let room = Rect::new(
        0,
        0,
        left.width.saturating_sub(6),
        left.height.saturating_sub(PLAYING_ROWS + meter_rows + 3),
    );
    let cover = square_area_in(room, covers.font_size);
    let min_width = if show_meters {
        METERS_MIN_WIDTH
    } else {
        MIN_COVER_WIDTH
    };
    let width = (cover.width + 2).max(min_width).min(left.width);
    let height = cover.height + 1 + PLAYING_ROWS + meter_rows;
    let block = Rect::new(
        left.x + (left.width - width) / 2,
        left.y + left.height.saturating_sub(height) / 2,
        width,
        height.min(left.height),
    );
    let [cover, _, playing, _, levels] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(PLAYING_ROWS),
        Constraint::Length(meter_rows.min(1)),
        Constraint::Length(meter_rows.saturating_sub(1)),
    ])
    .areas(block);
    draw_cover(frame, cover, covers, state.modal_open());
    draw_now_playing(frame, playing, state, status, t);
    draw_meter_bar(frame, levels, status, meters);

    let side = Rect::new(
        right.x + 1,
        right.y,
        right.width.saturating_sub(2),
        right.height,
    );
    if state.lyrics_replace_queue() {
        draw_text(frame, side, state, status, t);
    } else {
        draw_queue_pane(frame, side, state, t);
    }
}

fn guessed(state: &AppState, t: &Text) -> &'static str {
    match state.lyrics.found() {
        Some(lyrics) if lyrics.estimated => t.lyrics_guessed,
        _ => "",
    }
}

fn draw_text(frame: &mut Frame<'_>, area: Rect, state: &AppState, status: &Status, t: &Text) {
    let Some(lyrics) = state.lyrics.found() else {
        draw_empty_message(frame, area, t.lyrics_loading);
        return;
    };
    let area = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(2).min(MAX_LINE_WIDTH),
        area.height,
    );
    if area.width == 0 || area.height == 0 {
        return;
    }
    let current = lyrics.line_at(lyrics_position(state, status));
    let rows = rows(lyrics, area.width.into());
    let scroll = follow(state.lyrics.scroll.get(), &rows, current, area);
    state.lyrics.scroll.set(scroll);

    // A line that has begun above the window is left out: half of it says little.
    let cut = usize::try_from(scroll.first_row - 1)
        .ok()
        .and_then(|row| rows.get(row))
        .filter(|row| !row.text.is_empty() && Some(row.line) != current)
        .map(|row| row.line);
    let shown = (0..i32::from(area.height)).map(|row| {
        usize::try_from(row + scroll.first_row)
            .ok()
            .and_then(|row| rows.get(row))
            .filter(|row| Some(row.line) != cut)
            .map_or_else(Line::default, |row| {
                Line::styled(row.text.as_str(), line_style(row.line, current))
            })
    });
    frame.render_widget(Paragraph::new(shown.collect::<Vec<_>>()), area);
}

/// A track that is starting is still at its beginning.
pub fn lyrics_position(state: &AppState, status: &Status) -> Duration {
    match state.starting {
        Some(_) => Duration::ZERO,
        None => status.position,
    }
}

fn line_style(line: usize, current: Option<usize>) -> Style {
    let next = current.map_or(0, |current| current + 1);
    if Some(line) == current {
        bold(ACCENT)
    } else if (next..next + NEXT_LINES).contains(&line) {
        Style::default().fg(SECONDARY)
    } else {
        Style::default().fg(MUTED)
    }
}

/// A row of the screen, with the line it belongs to.
struct Row {
    text: String,
    line: usize,
}

/// Long lines go on in the row below; an empty row separates each line.
fn rows(lyrics: &Lyrics, width: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    for (line, sung) in lyrics.lines.iter().enumerate() {
        let text = if sung.text.is_empty() {
            "♪"
        } else {
            &sung.text
        };
        let wrapped = wrap(text, width).into_iter().chain([String::new()]);
        rows.extend(wrapped.map(|text| Row { text, line }));
    }
    rows
}

/// Moves by one row at a time, to keep the line being sung a bit above the
/// middle.
fn follow(scroll: LyricsScroll, rows: &[Row], current: Option<usize>, area: Rect) -> LyricsScroll {
    let current = current.unwrap_or(0);
    let start = rows.partition_point(|row| row.line < current);
    let end = rows.partition_point(|row| row.line <= current);
    // Without the empty row at its end.
    let middle = (start + end.saturating_sub(2).max(start)) / 2;
    let wanted = middle as i32 - i32::from(area.height.saturating_sub(1)) * 2 / 5;
    let distance = wanted - scroll.first_row;
    let first_row = if scroll.width != area.width || distance.abs() > MAX_SCROLL {
        wanted
    } else {
        scroll.first_row + distance.signum()
    };
    LyricsScroll {
        first_row,
        width: area.width,
        moving: first_row != wanted,
    }
}

/// Cuts a line at the spaces, and inside a word only when it is too long.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    for word in text.split_whitespace() {
        let row = rows.last_mut().expect("never empty");
        let space = usize::from(!row.is_empty());
        if text_width(row) + space + text_width(word) <= width {
            if space > 0 {
                row.push(' ');
            }
            row.push_str(word);
            continue;
        }
        if space > 0 {
            rows.push(String::new());
        }
        for grapheme in Span::raw(word).styled_graphemes(Style::default()) {
            let row = rows.last_mut().expect("never empty");
            if !row.is_empty() && text_width(row) + text_width(grapheme.symbol) > width {
                rows.push(grapheme.symbol.to_owned());
            } else {
                row.push_str(grapheme.symbol);
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_cut_at_the_spaces() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("a lighthouse", 6), ["a", "lighth", "ouse"]);
        assert_eq!(wrap("방탄 소년단", 5), ["방탄", "소년", "단"]);
        assert_eq!(wrap("", 5), [""]);
    }

    #[test]
    fn the_text_reaches_the_line_one_row_at_a_time() {
        let text: String = (0..40).map(|i| format!("[00:{i:02}.00] line\n")).collect();
        let lyrics = Lyrics::parse(&text, None).unwrap();
        let rows = rows(&lyrics, 20);
        let area = Rect::new(0, 0, 20, 11);
        let at = |scroll, line| follow(scroll, &rows, Some(line), area);

        let start = at(LyricsScroll::default(), 5);
        assert_eq!((start.first_row, start.moving), (10 - 4, false));
        let step = at(start, 6);
        assert_eq!((step.first_row, step.moving), (7, true));
        assert_eq!(at(step, 6).first_row, 8);
        assert!(!at(at(step, 6), 6).moving);
        assert_eq!(at(start, 30).first_row, 60 - 4, "far away it jumps");
    }
}
