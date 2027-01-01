//! What takes the whole window for a moment: the news of a version, and the
//! offer of a new one. The mascot is on the left, the text next to it.

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::i18n::Text;
use crate::mascot;
use crate::tui::state::{AppState, Opened, UpdateStep, UpdateWindow};

use super::lyrics::wrap;
use super::style::{ACCENT, ALERT, MUTED, SECONDARY, bold};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Lines of text longer than this are tiring.
const TEXT_WIDTH: u16 = 56;
/// Narrower than this, the text goes below the mascot.
const TEXT_MIN_WIDTH: u16 = 38;
const MARGIN: u16 = 3;
const GAP: u16 = 6;
/// Rows under the text: a blank one, the hint and another blank one.
const FOOTER: u16 = 3;
/// The colors of the notes of the logo.
const NOTES: [Color; 3] = [Color::Red, Color::Yellow, Color::Green];

/// What is new in this version. Returns how far it can scroll.
pub(super) fn draw_news(
    frame: &mut Frame<'_>,
    state: &AppState,
    opened: Opened,
    scroll: u16,
    t: &Text,
) -> u16 {
    let text = |width: usize, space: usize| {
        let mut text = heading(t.news_title, format!("{} {VERSION}", t.news_version));
        let updates = state.updates_itself.then_some(&t.news_updates);
        for (n, (title, what)) in t.news.iter().chain(updates).enumerate() {
            text.extend(vec![Line::raw(""); space]);
            text.push(Line::from(vec![
                Span::styled("♪ ", bold(NOTES[n % NOTES.len()])),
                Span::styled(*title, Style::new().add_modifier(Modifier::BOLD)),
            ]));
            for row in wrap(&state.keymap.fill(what, t), width.saturating_sub(2)) {
                text.push(Line::styled(format!("  {row}"), SECONDARY));
            }
        }
        text
    };
    draw_page(frame, text, t.news_hint, opened.shown_for(), scroll)
}

/// A new version: the question, how far it is, or why it did not work.
pub(super) fn draw_update(
    frame: &mut Frame<'_>,
    state: &AppState,
    window: &UpdateWindow,
    t: &Text,
) {
    let text = |width: usize, space: usize| {
        let versions = format!("musicah {} · {} {VERSION}", window.version, t.update_from);
        let title = match window.step {
            UpdateStep::Failed(_) => t.update_failed,
            _ => t.update_title,
        };
        let mut text = heading(title, versions);
        text.extend(vec![Line::raw(""); space]);
        let mut say = |what: &str, color| {
            let rows = wrap(what, width).into_iter();
            text.extend(rows.map(|row| Line::styled(row, color)));
        };
        match &window.step {
            UpdateStep::Offer => say(&state.keymap.fill(t.update_what, t), SECONDARY),
            UpdateStep::Working(_) => say(t.update_working, SECONDARY),
            UpdateStep::Ready(_) => say(t.update_waiting, SECONDARY),
            UpdateStep::Failed(why) => say(why, ALERT),
        }
        text.extend(vec![Line::raw(""); space]);
        text.push(match window.step {
            UpdateStep::Offer => answers([t.update_now, t.update_later], window.later),
            UpdateStep::Failed(_) => answers([t.update_retry, t.update_close], window.later),
            UpdateStep::Working(percent) => bar(percent, width),
            UpdateStep::Ready(_) => bar(100, width),
        });
        text
    };
    let hint = match window.step {
        UpdateStep::Offer => t.update_hint,
        UpdateStep::Failed(_) => t.update_failed_hint,
        UpdateStep::Working(_) | UpdateStep::Ready(_) => t.update_working_hint,
    };
    draw_page(frame, text, hint, window.opened.shown_for(), 0);
}

fn heading(title: &'static str, below: String) -> Vec<Line<'static>> {
    vec![
        Line::styled(title, bold(ACCENT)),
        Line::styled(below, MUTED),
    ]
}

fn answers(names: [&'static str; 2], second: bool) -> Line<'static> {
    let style = |selected| match selected {
        true => bold(ACCENT).add_modifier(Modifier::REVERSED),
        false => Style::new().fg(SECONDARY),
    };
    Line::from(vec![
        Span::styled(format!("  {}  ", names[0]), style(!second)),
        Span::raw("  "),
        Span::styled(format!("  {}  ", names[1]), style(second)),
    ])
}

fn bar(percent: u8, width: usize) -> Line<'static> {
    let cells = width.saturating_sub(6);
    let done = cells * usize::from(percent) / 100;
    Line::from(vec![
        Span::styled("━".repeat(done), ACCENT),
        Span::styled("─".repeat(cells - done), MUTED),
        Span::styled(format!(" {percent:>3}%"), SECONDARY),
    ])
}

/// Draws the mascot and the `text`, made for a width and with some blank rows
/// between its parts. Returns how far it can scroll.
fn draw_page(
    frame: &mut Frame<'_>,
    text: impl Fn(usize, usize) -> Vec<Line<'static>>,
    hint: &str,
    shown: Duration,
    scroll: u16,
) -> u16 {
    let screen = frame.area();
    frame.render_widget(Clear, screen);
    let room = Rect {
        y: screen.y + 1,
        height: screen.height.saturating_sub(FOOTER + 1),
        ..screen
    };
    let inside = screen.width.saturating_sub(2 * MARGIN);
    let beside = inside.saturating_sub(mascot::WIDTH + GAP);
    let is_beside = beside >= TEXT_MIN_WIDTH && room.height >= mascot::HEIGHT;
    let width = if is_beside { beside } else { inside }.min(TEXT_WIDTH);

    let rows = |text: &[Line<'_>]| u16::try_from(text.len()).unwrap_or(u16::MAX);
    let fits = |space| {
        let text = text(usize::from(width), space);
        (rows(&text) <= room.height).then_some(text)
    };
    let text = fits(2).unwrap_or_else(|| text(usize::from(width), 1));
    let text_rows = rows(&text);
    let above = mascot::HEIGHT + 1;
    let is_above = !is_beside && inside >= mascot::WIDTH && room.height >= text_rows + above;

    let middle = |whole: u16, part: u16| whole.saturating_sub(part) / 2;
    let mut text_area = Rect { width, ..room };
    let mut mascot_area = Rect {
        width: mascot::WIDTH,
        height: mascot::HEIGHT,
        ..room
    };
    if is_beside {
        mascot_area.x += middle(room.width, mascot::WIDTH + GAP + width);
        mascot_area.y += middle(room.height, mascot::HEIGHT);
        text_area.x = mascot_area.right() + GAP;
        text_area.y += middle(room.height, text_rows);
    } else {
        text_area.x += middle(room.width, width);
        let top = if is_above { above } else { 0 };
        let start = middle(room.height, text_rows + top);
        mascot_area.x += middle(room.width, mascot::WIDTH);
        mascot_area.y += start;
        text_area.y += start + top;
    }
    text_area.height = room.bottom().saturating_sub(text_area.y);
    let max_scroll = text_rows.saturating_sub(text_area.height);

    if is_beside || is_above {
        let mascot = Paragraph::new(mascot::lines(shown));
        frame.render_widget(mascot, mascot_area.intersection(screen));
    }
    let text = Paragraph::new(text).scroll((scroll.min(max_scroll), 0));
    frame.render_widget(text, text_area.intersection(screen));
    let hint_area = Rect {
        y: screen.bottom().saturating_sub(2),
        height: 1,
        ..screen
    };
    let hint = Line::styled(hint, MUTED).alignment(Alignment::Center);
    frame.render_widget(hint, hint_area.intersection(screen));
    max_scroll
}
