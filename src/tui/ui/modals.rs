//! Windows over the main view.

use std::collections::HashSet;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap,
};

use crate::i18n::Text;
use crate::library::ImportReport;
use crate::tui::state::{AppState, SearchMode};

use super::style::{ACCENT, MUTED, SECONDARY, bold};
use super::text::{text_width, truncate_chars};

const SEARCH_WIDTH: u16 = 72;
const INPUT_WIDTH: u16 = 60;
const REPORT_WIDTH: u16 = 76;

pub(super) fn modal_block(title: String) -> Block<'static> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
}

/// A window as tall as its text.
fn draw_text_modal(frame: &mut Frame<'_>, width: u16, title: &str, text: Vec<Line<'_>>) {
    let area = centered_rect(width, text.len() as u16 + 2, frame.area());
    frame.render_widget(Clear, area);
    let block = modal_block(format!(" {title} "));
    frame.render_widget(Paragraph::new(text).block(block), area);
}

/// Text being typed, with the cursor at its end, which is always in sight.
fn input_line<'a>(prompt: &'a str, value: &'a str, width: u16) -> Line<'a> {
    let room = usize::from(width).saturating_sub(text_width(prompt) + 3);
    let mut start = 0;
    while text_width(&value[start..]) > room {
        start += value[start..].chars().next().map_or(1, char::len_utf8);
    }
    Line::from(vec![
        Span::styled(prompt, ACCENT),
        Span::raw(&value[start..]),
        Span::styled("█", ACCENT),
    ])
}

pub(super) fn draw_search_modal(frame: &mut Frame<'_>, query: &str, mode: SearchMode, t: &Text) {
    // Pill row: the active source is bold cyan, the others dim.
    let mut pills: Vec<Span<'_>> = Vec::with_capacity(SearchMode::ALL.len() * 2);
    for (i, m) in SearchMode::ALL.iter().enumerate() {
        if i > 0 {
            pills.push(Span::styled(" · ", MUTED));
        }
        let style = if *m == mode {
            Style::default()
                .fg(ACCENT)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(MUTED)
        };
        pills.push(Span::styled(m.pill(t), style));
    }
    let text = vec![
        Line::from(pills),
        Line::styled(mode.label(t), SECONDARY),
        input_line("> ", query, SEARCH_WIDTH.min(frame.area().width)),
        Line::raw(""),
        Line::styled(t.modal_search_hint, MUTED),
    ];
    draw_text_modal(frame, SEARCH_WIDTH, t.modal_search_title, text);
}

pub(super) fn draw_input_modal(
    frame: &mut Frame<'_>,
    title: &str,
    prompt: &str,
    value: &str,
    hint: &str,
) {
    let text = vec![
        Line::styled(prompt, MUTED),
        input_line("> ", value, INPUT_WIDTH.min(frame.area().width)),
        Line::raw(""),
        Line::styled(hint, MUTED),
    ];
    draw_text_modal(frame, INPUT_WIDTH, title, text);
}

/// Returns how far it can scroll.
pub(super) fn draw_import_report(
    frame: &mut Frame<'_>,
    name: &str,
    report: &ImportReport,
    scroll: u16,
    t: &Text,
) -> u16 {
    let mut text: Vec<Line<'_>> = Vec::new();
    let heading = |text: &mut Vec<Line<'_>>, title: &'static str| {
        if !text.is_empty() {
            text.push(Line::raw(""));
        }
        text.push(Line::styled(title, bold(ACCENT)));
    };
    if !report.missing.is_empty() {
        heading(&mut text, t.import_missing);
        text.extend(report.missing.iter().map(|song| Line::raw(song.as_str())));
    }
    if !report.doubtful.is_empty() {
        heading(&mut text, t.import_doubtful);
        for (asked, found) in &report.doubtful {
            text.push(Line::raw(asked.as_str()));
            text.push(Line::styled(format!("  → {found}"), SECONDARY));
        }
    }

    draw_reading(frame, name, text, scroll, t.info_hint)
}

/// What is new in this version. Returns how far it can scroll.
pub(super) fn draw_news(frame: &mut Frame<'_>, state: &AppState, scroll: u16, t: &Text) -> u16 {
    let mut text = vec![Line::styled(t.news_title, SECONDARY)];
    for (title, what) in t.news {
        text.push(Line::raw(""));
        text.push(Line::styled(*title, bold(ACCENT)));
        text.push(Line::raw(state.keymap.fill(what, t)));
    }
    text.push(Line::raw(""));
    let all = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");
    let all = all.trim_start_matches("https://");
    text.push(Line::styled(format!("{}: {all}", t.news_all), MUTED));
    let name = concat!("musicah ", env!("CARGO_PKG_VERSION"));
    draw_reading(frame, name, text, scroll, t.news_hint)
}

/// A window with a text that may be longer than the screen. Returns how far it
/// can scroll.
fn draw_reading(
    frame: &mut Frame<'_>,
    title: &str,
    text: Vec<Line<'_>>,
    scroll: u16,
    hint: &str,
) -> u16 {
    let paragraph = Paragraph::new(text).wrap(Wrap { trim: false });
    let screen = frame.area();
    let width = REPORT_WIDTH.min(screen.width.saturating_sub(2));
    let rows = paragraph.line_count(width.saturating_sub(2));
    let rows = u16::try_from(rows).unwrap_or(u16::MAX);
    let area = centered_rect(width, rows.saturating_add(2), screen);
    let title = truncate_chars(title, usize::from(area.width.saturating_sub(6)));
    let block =
        modal_block(format!(" {title} ")).title_bottom(Line::styled(format!(" {hint} "), MUTED));
    let max_scroll = rows.saturating_sub(block.inner(area).height);
    frame.render_widget(Clear, area);
    let paragraph = paragraph.scroll((scroll.min(max_scroll), 0)).block(block);
    frame.render_widget(paragraph, area);
    max_scroll
}

pub(super) fn draw_confirm_delete_modal(
    frame: &mut Frame<'_>,
    name: &str,
    track_count: usize,
    t: &Text,
) {
    let text = vec![
        Line::from(vec![
            Span::raw(t.modal_delete_playlist_prompt),
            Span::styled(format!(" \"{name}\""), ACCENT),
            Span::raw("?"),
        ]),
        Line::styled(t.tracks(track_count), MUTED),
        Line::raw(""),
        Line::styled(t.modal_delete_playlist_hint, MUTED),
    ];
    draw_text_modal(frame, 56, t.modal_delete_playlist_title, text);
}

pub(super) fn draw_playlist_picker(
    frame: &mut Frame<'_>,
    state: &AppState,
    track_title: &str,
    selected: usize,
    existing_playlists: &HashSet<i64>,
    t: &Text,
) {
    let area = centered_rect(56, 14, frame.area());
    frame.render_widget(Clear, area);

    let mut items: Vec<ListItem<'_>> = state
        .playlists
        .iter()
        .map(|p| {
            let mut spans = vec![Span::raw(format!(
                "☰ {} ({})",
                p.name,
                t.tracks(p.track_count)
            ))];
            if existing_playlists.contains(&p.id) {
                spans.push(Span::styled(" ✓", Color::Green));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    items.push(ListItem::new(t.modal_new_playlist_row));
    let title_room = (area.width as usize).saturating_sub(
        text_width(t.modal_add_to_playlist_prefix) + text_width(t.modal_add_to_playlist_suffix) + 4,
    );
    let track_title = truncate_chars(track_title, title_room);

    let list = List::new(items)
        .block(
            modal_block(format!(
                " {}{track_title}{} ",
                t.modal_add_to_playlist_prefix, t.modal_add_to_playlist_suffix
            ))
            .title_bottom(Line::styled(format!(" {} ", t.modal_picker_hint), MUTED)),
        )
        .highlight_style(bold(ACCENT))
        .highlight_symbol("▎ ");

    let mut list_state = ListState::default();
    list_state.select(Some(selected.min(state.playlists.len())));
    frame.render_stateful_widget(list, area, &mut list_state);
}

pub(super) fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width.saturating_sub(2)).max(10);
    let h = height.min(area.height.saturating_sub(2)).max(5);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}
