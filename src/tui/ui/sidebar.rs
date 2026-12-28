//! The left column: library and playlists.

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState};

use crate::i18n::{self, Language, Text};
use crate::tui::state::{AppState, NavItem, Pane};

use super::draw_section_header;
use super::text::{text_width, truncate_chars};

/// Keys that open the fixed Library entries from anywhere, in sidebar order.
const NAV_SHORTCUTS: [&str; 7] = ["4", "5", "6", "7", "8", "9", "/"];

pub(super) fn draw_library_pane(frame: &mut Frame<'_>, area: Rect, state: &AppState, t: &Text) {
    let active = state.pane == Pane::Library;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(3)])
        .split(area);

    draw_section_header(frame, rows[0], t.pane_library, "", active);

    let inner_w = rows[1].width as usize;
    let mut items: Vec<ListItem<'_>> = Vec::new();
    let mut visual_selected: Option<usize> = None;

    let playlists_start = state
        .nav_items
        .iter()
        .position(|item| matches!(item, NavItem::Playlist(_)))
        .unwrap_or(state.nav_items.len());
    for idx in 0..=state.nav_items.len() {
        // The PLAYLISTS heading is always there, also before the first playlist.
        if idx == playlists_start {
            items.push(ListItem::new(Line::styled(
                "─".repeat(inner_w.saturating_sub(2).max(1)),
                Style::default().fg(Color::DarkGray),
            )));
            let pl_count = state.playlists.len().to_string();
            let gap = inner_w.saturating_sub(text_width(t.pane_playlists) + pl_count.len() + 3);
            items.push(ListItem::new(Line::from(vec![
                Span::raw(" "),
                Span::styled(t.pane_playlists, Style::default().fg(Color::DarkGray)),
                Span::raw(" ".repeat(gap)),
                Span::styled(pl_count, Style::default().fg(Color::DarkGray)),
            ])));
            if state.playlists.is_empty() {
                items.push(ListItem::new(Line::styled(
                    format!("  {}", t.empty_playlists),
                    Style::default().fg(Color::DarkGray),
                )));
            }
        }
        let Some(item) = state.nav_items.get(idx) else {
            break;
        };
        let is_sel = idx == state.nav_selected;
        if is_sel {
            visual_selected = Some(items.len());
        }
        items.push(format_nav_item(
            item,
            NAV_SHORTCUTS.get(idx).copied().unwrap_or(""),
            state.language,
            inner_w,
            is_sel,
            active,
        ));
    }

    let list = List::new(items);
    let mut list_state = ListState::default();
    list_state.select(visual_selected);
    frame.render_stateful_widget(list, rows[1], &mut list_state);
}

fn format_nav_item(
    item: &NavItem,
    shortcut: &'static str,
    lang: Language,
    width: usize,
    selected: bool,
    pane_active: bool,
) -> ListItem<'static> {
    let t = i18n::text(lang);
    let prefix = if selected && pane_active {
        Span::styled("▎ ", Style::default().fg(Color::Cyan))
    } else if selected {
        Span::styled("▸ ", Style::default().fg(Color::DarkGray))
    } else {
        Span::raw("  ")
    };
    let text_style = if selected && pane_active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else if selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };

    let (symbol, color, label) = match item {
        NavItem::Favorites => ("♥ ", Color::Red, t.nav_favorites),
        NavItem::SavedAlbums => ("★ ", Color::Yellow, t.nav_saved_albums),
        NavItem::Artists => ("◉ ", Color::Magenta, t.nav_artists),
        NavItem::LocalFiles => ("♪ ", Color::Green, t.nav_local_files),
        // Plain ANSI blue is hard to read on dark backgrounds.
        NavItem::RecentlyPlayed => ("↺ ", Color::LightBlue, t.nav_recently_played),
        NavItem::MostPlayed => ("▲ ", Color::Yellow, t.nav_most_played),
        NavItem::Search => ("⌕ ", Color::Cyan, t.nav_search),
        NavItem::Playlist(p) => {
            let count = p.track_count.to_string();
            let max_name = width.saturating_sub(count.len() + 5);
            let name = truncate_chars(&p.name, max_name);
            let gap = width.saturating_sub(text_width(&name) + count.len() + 4);
            let name_style = if selected {
                text_style
            } else {
                Style::default().fg(Color::Gray)
            };
            return ListItem::new(Line::from(vec![
                prefix,
                Span::styled(name, name_style),
                Span::raw(" ".repeat(gap)),
                Span::styled(count, Style::default().fg(Color::DarkGray)),
                Span::raw(" "),
            ]));
        }
    };
    // Names come first: without room for both, the shortcuts go.
    let shortcut = if width >= 20 { shortcut } else { "" };
    let label = truncate_chars(label.trim_start_matches(symbol), width.saturating_sub(4));
    let gap = width.saturating_sub(4 + text_width(&label) + text_width(shortcut) + 1);
    ListItem::new(Line::from(vec![
        prefix,
        Span::styled(symbol, Style::default().fg(color)),
        Span::styled(label, text_style),
        Span::raw(" ".repeat(gap)),
        Span::styled(shortcut, Style::default().fg(Color::DarkGray)),
    ]))
}
