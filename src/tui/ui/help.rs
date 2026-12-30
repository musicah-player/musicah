//! The window that `F1` opens: the commands with their keys, and the settings.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};

use crate::config::SearchSource;
use crate::i18n::Text;
use crate::keymap::Action;
use crate::paths::display_dir;
use crate::tui::state::{AppState, HelpMode, HelpTab, HelpWindow, KeyRefused, Setting};

use super::modals::{centered_rect, modal_block};
use super::rows::selection_prefix;
use super::style::{ACCENT, MUTED, NOTICE, bold};
use super::text::{text_width, truncate_chars};

const WIDTH: u16 = 76;
const HEIGHT: u16 = 38;
/// Shorter windows leave out the empty rows.
const SPACIOUS: u16 = 18;

/// Before the keys that the user chose.
const CHOSEN_MARK: &str = "• ";

type Hint<'a> = (&'a str, &'a str);

pub(super) fn draw_help(frame: &mut Frame<'_>, state: &AppState, window: &HelpWindow, t: &Text) {
    let area = centered_rect(WIDTH, HEIGHT, frame.area());
    let gap = u16::from(area.height >= SPACIOUS);
    let (lines, selected) = match window.tab {
        HelpTab::Commands => command_lines(state, window, area, t),
        HelpTab::Settings => setting_lines(state, window, area, t),
    };

    frame.render_widget(Clear, area);
    let block = modal_block(String::new()).title_bottom(hints_line(&hints(state, window, t)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [_, tabs, _, search, _, list, _, note] = Layout::vertical([
        Constraint::Length(gap),
        Constraint::Length(1),
        Constraint::Length(gap),
        Constraint::Length(u16::from(window.tab == HelpTab::Commands)),
        Constraint::Length(if window.tab == HelpTab::Commands {
            gap
        } else {
            0
        }),
        Constraint::Min(1),
        Constraint::Length(gap),
        Constraint::Length(1),
    ])
    .areas(inner);

    frame.render_widget(tabs_line(window.tab, t), tabs);
    if window.tab == HelpTab::Commands {
        frame.render_widget(search_line(&window.filter, t), search);
    }
    draw_lines(frame, list, area, lines, selected);
    let room = usize::from(note.width).saturating_sub(4);
    let (text, style) = note_text(state, window, t);
    let text = format!("  {}", truncate_chars(&text, room));
    frame.render_widget(Line::styled(text, style), note);
}

/// The lines around the selected one, with a scroll bar on the border of
/// `window` when there are others.
fn draw_lines(
    frame: &mut Frame<'_>,
    area: Rect,
    window: Rect,
    lines: Vec<Line<'_>>,
    selected: usize,
) {
    let (total, visible) = (lines.len(), usize::from(area.height));
    let last_top = total.saturating_sub(visible);
    let top = selected.saturating_sub(visible / 2).min(last_top);
    let rows: Vec<_> = lines.into_iter().skip(top).take(visible).collect();
    frame.render_widget(Paragraph::new(rows), area);
    if last_top > 0 {
        let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .thumb_symbol("┃")
            .style(ACCENT);
        let mut position = ScrollbarState::new(last_top + 1)
            .position(top)
            .viewport_content_length(visible);
        let edge = Rect::new(window.x, area.y, window.width, area.height);
        frame.render_stateful_widget(bar, edge, &mut position);
    }
}

fn tabs_line(open: HelpTab, t: &Text) -> Line<'static> {
    let tab = |tab, name: &str| {
        let style = if tab == open {
            bold(ACCENT).add_modifier(Modifier::REVERSED)
        } else {
            Style::default().fg(MUTED)
        };
        Span::styled(format!(" {name} "), style)
    };
    Line::from(vec![
        Span::raw("  "),
        tab(HelpTab::Commands, t.tab_commands),
        Span::raw("  "),
        tab(HelpTab::Settings, t.tab_settings),
    ])
}

fn search_line<'a>(filter: &'a str, t: &Text) -> Line<'a> {
    let mut line = vec![Span::styled("  › ", ACCENT)];
    if filter.is_empty() {
        line.push(Span::styled(t.help_type_to_search, MUTED));
    } else {
        line.push(Span::raw(filter));
        line.push(Span::styled("█", ACCENT));
    }
    Line::from(line)
}

/// A name on the left and what it has now on the right.
fn row<'a>(name: &str, value: Vec<Span<'a>>, selected: bool, window: Rect) -> Line<'a> {
    // Borders, selection mark and one column at the end.
    let room = usize::from(window.width).saturating_sub(6);
    let value_width: usize = value.iter().map(Span::width).sum();
    let name = truncate_chars(name, room.saturating_sub(value_width + 2));
    let gap = room.saturating_sub(text_width(&name) + value_width);
    let style = if selected {
        bold(ACCENT)
    } else {
        Style::default()
    };
    let mut line = vec![
        Span::raw(" "),
        selection_prefix(selected, true),
        Span::styled(name, style),
        Span::raw(" ".repeat(gap)),
    ];
    line.extend(value);
    Line::from(line)
}

/// The rows, with a title before each section, and which one is selected.
fn command_lines(
    state: &AppState,
    window: &HelpWindow,
    area: Rect,
    t: &Text,
) -> (Vec<Line<'static>>, usize) {
    let mut lines = Vec::new();
    let mut selected = 0;
    let mut section = None;
    for (i, action) in state.listed_commands(window).into_iter().enumerate() {
        if section != Some(action.scope()) {
            if section.is_some() {
                lines.push(Line::raw(""));
            }
            section = Some(action.scope());
            let title = action.scope().label(t).to_uppercase();
            lines.push(Line::styled(format!("   {title}"), bold(MUTED)));
        }
        let is_selected = i == window.selected;
        if is_selected {
            selected = lines.len();
        }
        let keys = keys_shown(state, window, action, t);
        lines.push(row((t.action)(action), keys, is_selected, area));
    }
    if lines.is_empty() {
        lines.push(Line::styled(format!("   {}", t.help_no_match), MUTED));
    }
    (lines, selected)
}

fn keys_shown(
    state: &AppState,
    window: &HelpWindow,
    action: Action,
    t: &Text,
) -> Vec<Span<'static>> {
    if matches!(window.mode, HelpMode::NewKey { action: changing, .. } if changing == action) {
        return vec![Span::styled(t.key_press, bold(NOTICE))];
    }
    let mut spans = Vec::new();
    if state.keymap.is_chosen(action) {
        spans.push(Span::styled(CHOSEN_MARK, NOTICE));
    }
    let keys = state.keymap.labels(action, t);
    if keys.is_empty() {
        spans.push(Span::styled(t.key_none, MUTED));
    } else {
        let style = if action.can_change() {
            bold(ACCENT)
        } else {
            Style::default().fg(MUTED)
        };
        spans.push(Span::styled(keys, style));
    }
    spans
}

fn setting_lines(
    state: &AppState,
    window: &HelpWindow,
    area: Rect,
    t: &Text,
) -> (Vec<Line<'static>>, usize) {
    let mut lines = Vec::new();
    for setting in Setting::ALL {
        let selected = setting == window.setting();
        let name = setting_name(setting, t);
        let room = value_room(area, name);
        let value = match (&window.mode, setting) {
            (HelpMode::Folder { path, .. }, Setting::Folder) => typed_path(path, room),
            _ => setting_value(state, setting, selected, room, t),
        };
        lines.push(row(name, value, selected, area));
        lines.push(Line::raw(""));
    }
    lines.pop();
    (lines, window.selected * 2)
}

/// Room for the value of a setting: borders, selection and arrows take the rest.
fn value_room(area: Rect, name: &str) -> usize {
    usize::from(area.width).saturating_sub(text_width(name) + 12)
}

/// The end of what is being typed, where the cursor is.
fn typed_path(path: &str, room: usize) -> Vec<Span<'static>> {
    let mut shown = path;
    while text_width(shown) > room {
        let mut chars = shown.chars();
        chars.next();
        shown = chars.as_str();
    }
    vec![Span::raw(shown.to_owned()), Span::styled("█", ACCENT)]
}

fn setting_name(setting: Setting, t: &Text) -> &'static str {
    match setting {
        Setting::Language => t.set_language,
        Setting::Folder => t.set_folder,
        Setting::Output => t.set_output,
        Setting::Loudness => t.set_loudness,
        Setting::Source => t.set_source,
        Setting::Lyrics => t.set_lyrics,
        Setting::Meters => t.set_meters,
    }
}

fn setting_value(
    state: &AppState,
    setting: Setting,
    selected: bool,
    room: usize,
    t: &Text,
) -> Vec<Span<'static>> {
    let on_off = |on: bool| if on { t.on } else { t.off }.to_owned();
    let value = match setting {
        Setting::Language => state.language.native_name().to_owned(),
        Setting::Folder => display_dir(&state.settings.music_dir),
        Setting::Output => state
            .chosen_output()
            .unwrap_or(t.set_output_system)
            .to_owned(),
        Setting::Loudness => on_off(state.settings.normalization.enabled),
        Setting::Source => match state.settings.default_source {
            SearchSource::YouTubeMusic => "YouTube Music",
            SearchSource::YouTube => "YouTube",
            SearchSource::SoundCloud => "SoundCloud",
        }
        .to_owned(),
        Setting::Lyrics => on_off(state.settings.lyrics),
        Setting::Meters => on_off(state.show_meters),
    };
    let value = Span::styled(truncate_chars(&value, room), bold(ACCENT));
    if selected && setting != Setting::Folder {
        return vec![Span::styled("‹ ", MUTED), value, Span::styled(" ›", MUTED)];
    }
    vec![value]
}

/// The line at the bottom: an answer to the last key, or a word more about
/// what is selected.
fn note_text(state: &AppState, window: &HelpWindow, t: &Text) -> (String, Style) {
    let warning = |text: String| (text, bold(NOTICE));
    let quiet = |text: String| (text, Style::default().fg(MUTED));
    match &window.mode {
        HelpMode::NewKey { refused, .. } => match refused {
            None => quiet(String::new()),
            Some(KeyRefused::Fixed(key)) => warning(format!("{} {}", key.label(t), t.key_reserved)),
            Some(KeyRefused::Unusable) => warning(t.key_unusable.into()),
            Some(KeyRefused::Taken(key, action)) => warning(format!(
                "{} {} \"{}\". {}",
                key.label(t),
                t.key_taken,
                (t.action)(*action),
                t.key_take
            )),
        },
        HelpMode::Folder { missing: true, .. } => warning(t.toast_folder_missing.into()),
        _ if window.tab == HelpTab::Commands => {
            let commands = state.listed_commands(window);
            let fixed = commands
                .get(window.selected)
                .is_some_and(|action| !action.can_change());
            quiet(if fixed { t.key_fixed } else { "" }.into())
        }
        _ => {
            let note = match window.setting() {
                Setting::Language => t.set_language_note,
                Setting::Folder => t.set_folder_note,
                Setting::Output => t.set_output_note,
                Setting::Loudness => t.set_loudness_note,
                Setting::Source => t.set_source_note,
                Setting::Lyrics => t.set_lyrics_note,
                Setting::Meters => t.set_meters_note,
            };
            quiet(match window.setting() {
                Setting::Folder | Setting::Output => format!("{note} {}", t.set_next_start),
                _ => state.keymap.fill(note, t),
            })
        }
    }
}

/// What the keys do right now.
fn hints<'a>(state: &AppState, window: &HelpWindow, t: &'a Text) -> Vec<Hint<'a>> {
    match window.mode {
        HelpMode::NewKey { .. } => return vec![("Esc", t.hint_cancel)],
        HelpMode::Folder { .. } => {
            return vec![(t.key_enter, t.hint_save), ("Esc", t.hint_cancel)];
        }
        HelpMode::Browse => {}
    }
    let mut hints = Vec::new();
    match window.tab {
        HelpTab::Commands => {
            let commands = state.listed_commands(window);
            if let Some(action) = commands.get(window.selected).filter(|a| a.can_change()) {
                hints.push((t.key_enter, t.hint_change_key));
                if state.keymap.is_chosen(*action) {
                    hints.push((t.key_delete, t.hint_reset));
                }
            }
            hints.push(("Tab", t.tab_settings));
        }
        HelpTab::Settings => {
            hints.push(match window.setting() {
                Setting::Folder => (t.key_enter, t.hint_change),
                _ => ("← →", t.hint_change),
            });
            hints.push(("Tab", t.tab_commands));
        }
    }
    hints.push(("Esc", t.hint_close));
    hints
}

fn hints_line(hints: &[Hint<'_>]) -> Line<'static> {
    let mut line = vec![Span::raw(" ")];
    for (i, (key, label)) in hints.iter().enumerate() {
        if i > 0 {
            line.push(Span::styled(" · ", MUTED));
        }
        line.push(Span::styled((*key).to_owned(), ACCENT));
        line.push(Span::styled(format!(" {}", label.to_lowercase()), MUTED));
    }
    line.push(Span::raw(" "));
    Line::from(line)
}
