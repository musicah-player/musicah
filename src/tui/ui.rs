//! Drawing of the interface.
//!
//! Only the 16 colors of the terminal are used, on its own background, so the
//! interface follows the theme of the user.

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use image::imageops::FilterType;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap,
};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};

use crate::catalog::{is_lossless_local, is_soundcloud_preview};
use crate::config::SortKey;
use crate::covers::square_area_in;
use crate::engine::{AudioMeters, PlaybackState, Status};
use crate::i18n::{self, Language, Text};
use crate::queue::RepeatMode;
use crate::track_details::TrackDetails;
use crate::types::{GainOrigin, SourceKind, TrackInfo, TrackRef};

use crate::library::AlbumInfo;

use super::keys::sort_key_label;
use super::state::{
    AlbumListKind, AppState, ArtistEntry, ArtistListKind, ArtistSection, MainView, NavItem,
    Overlay, Pane, SearchMode, TrackListKind,
};

/// Keys that open the fixed Library entries from anywhere, in sidebar order.
const NAV_SHORTCUTS: [&str; 7] = ["4", "5", "6", "7", "8", "9", "/"];

/// Narrowest windows that fit three and two columns.
const THREE_COLUMNS_MIN: u16 = 76;
const TWO_COLUMNS_MIN: u16 = 50;
/// Narrowest window whose header also shows the audio format.
const HEADER_FORMAT_MIN: u16 = 100;

const SPARK_LEN: usize = 16;
const SPARK_GLYPHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Distinctive symbol shown on online tracks that have a verified offline copy
/// on disk (kept as a single constant so the glyph can be swapped easily).
pub const DOWNLOADED_SYMBOL: &str = "↓";
/// Symbol shown while a track is queued or actively downloading.
pub const DOWNLOADING_SYMBOL: &str = "⇣";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DownloadMark {
    None,
    Pending,
    Downloaded,
}

/// Smoothed real-time stereo VU + rolling loudness history driven by the audio
/// engine's lock-free [`AudioMeters`].
#[derive(Clone, Debug)]
pub struct MeterState {
    pub left: f32,
    pub right: f32,
    pub peak_db: Option<f32>,
    history: VecDeque<f32>,
    tick: u8,
}

impl Default for MeterState {
    fn default() -> Self {
        Self {
            left: 0.0,
            right: 0.0,
            peak_db: None,
            history: VecDeque::from(vec![0.0; SPARK_LEN]),
            tick: 0,
        }
    }
}

impl MeterState {
    /// Updates smoothed bar levels and rolling loudness history from a live
    /// [`AudioMeters`] sample (called ~20 times/sec from the TUI loop).
    pub fn update(&mut self, meters: AudioMeters, playing: bool) {
        let (target_l, target_r, peak_lin) = if playing {
            (
                linear_to_meter(meters.left_rms),
                linear_to_meter(meters.right_rms),
                meters.peak,
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        // Fast attack, smooth analog-like decay.
        self.left = smooth_meter(self.left, target_l);
        self.right = smooth_meter(self.right, target_r);

        if playing && peak_lin > 1e-5 {
            let db = (20.0 * peak_lin.log10()).clamp(-60.0, 6.0);
            self.peak_db = Some(match self.peak_db {
                Some(prev) => db.max(prev - 0.9),
                None => db,
            });
        } else {
            self.peak_db = self.peak_db.map(|prev| prev - 2.5).filter(|&v| v > -58.0);
        }

        self.tick = self.tick.wrapping_add(1);
        if self.tick.is_multiple_of(3) {
            let avg = (self.left + self.right) * 0.5;
            if self.history.len() >= SPARK_LEN {
                self.history.pop_front();
            }
            self.history.push_back(avg);
        }
    }

    pub fn is_idle(&self) -> bool {
        self.left == 0.0 && self.right == 0.0 && self.peak_db.is_none()
    }

    fn sparkline(&self) -> String {
        self.history
            .iter()
            .map(|&v| {
                let idx = ((v.clamp(0.0, 1.0) * 7.0).round() as usize).min(7);
                SPARK_GLYPHS[idx]
            })
            .collect()
    }
}

fn linear_to_meter(rms: f32) -> f32 {
    if rms <= 1e-5 || !rms.is_finite() {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    // Map -54 dBFS..0 dBFS onto 0.0..=1.0 so meters stay lively at any volume.
    ((db + 54.0) / 54.0).clamp(0.0, 1.0)
}

fn smooth_meter(current: f32, target: f32) -> f32 {
    if target >= current {
        current + (target - current) * 0.72
    } else {
        let decayed = current * 0.80;
        if decayed < 0.01 && target == 0.0 {
            0.0
        } else {
            decayed.max(target)
        }
    }
}

/// Resizable cover art protocols rendered in the TUI.
pub struct CoverProtocols {
    pub now_playing: Option<StatefulProtocol>,
    pub preview: Option<StatefulProtocol>,
    pub preview_title: Option<String>,
    pub preview_subtitle: Option<String>,
    pub detail: Option<StatefulProtocol>,
    pub font_size: (u16, u16),
}

impl Default for CoverProtocols {
    fn default() -> Self {
        Self {
            now_playing: None,
            preview: None,
            preview_title: None,
            preview_subtitle: None,
            detail: None,
            font_size: (8, 16),
        }
    }
}

/// Draws the entire TUI frame.
pub fn draw(
    frame: &mut Frame<'_>,
    state: &AppState,
    status: &Status,
    meters: &MeterState,
    covers: &mut CoverProtocols,
) {
    let t = i18n::text(state.language);
    let modal_open = !matches!(state.overlay, Overlay::None);
    // Very short windows keep every row for the lists.
    let hint_rows = u16::from(frame.area().height >= 16);

    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Minimal top header
            Constraint::Length(1), // Hairline divider
            Constraint::Min(10),   // 3-column borderless body
            Constraint::Length(hint_rows),
        ])
        .split(frame.area());

    if hint_rows > 0 && !modal_open {
        draw_hints(frame, outer[3], state, t);
    }
    draw_header(frame, outer[0], state, status, hint_rows == 0, t);
    draw_hrule(frame, outer[1]);

    draw_body(frame, outer[2], state, status, meters, covers, t);

    match &state.overlay {
        Overlay::None => {}
        Overlay::Search { query, mode, .. } => {
            draw_search_modal(frame, query, *mode, state.language, t);
        }
        Overlay::NewPlaylist { name, .. } => {
            draw_input_modal(
                frame,
                t.modal_new_playlist_title,
                t.modal_new_playlist_prompt,
                name,
                t.modal_new_playlist_hint,
            );
        }
        Overlay::RenamePlaylist { name, .. } => {
            draw_input_modal(
                frame,
                t.modal_rename_playlist_title,
                t.modal_rename_playlist_prompt,
                name,
                t.modal_rename_playlist_hint,
            );
        }
        Overlay::SaveQueueAsPlaylist { name } => {
            draw_input_modal(
                frame,
                t.modal_save_queue_title,
                t.modal_save_queue_prompt,
                name,
                t.modal_save_queue_hint,
            );
        }
        Overlay::FilterList { query, .. } => {
            draw_input_modal(
                frame,
                t.modal_filter_title,
                t.modal_filter_prompt,
                query,
                t.modal_filter_hint,
            );
        }
        Overlay::ImportPlaylist { path } => {
            draw_input_modal(
                frame,
                t.modal_import_title,
                t.modal_import_prompt,
                path,
                t.modal_import_hint,
            );
        }
        Overlay::AddToPlaylist {
            track,
            selected,
            existing_playlists,
        } => {
            draw_playlist_picker(frame, state, &track.title, *selected, existing_playlists, t);
        }
        Overlay::TrackInfo {
            track,
            play_count,
            is_favorite,
            details,
            loading,
            error,
            scroll,
        } => {
            let max_scroll = draw_track_info_modal(
                frame,
                TrackInfoModalView {
                    track,
                    play_count: *play_count,
                    is_favorite: *is_favorite,
                    details: details.as_deref(),
                    loading: *loading,
                    error: error.as_deref(),
                    scroll: *scroll,
                    status,
                    lang: state.language,
                    t,
                },
                covers,
            );
            state.track_info_max_scroll.set(max_scroll);
        }
        Overlay::Help { filter, scroll } => draw_help_modal(frame, state, filter, *scroll, t),
        Overlay::ConfirmDeletePlaylist {
            name, track_count, ..
        } => draw_confirm_delete_modal(frame, name, *track_count, t),
    }
}

/// Three columns when there is room; narrower windows keep the list next to
/// one side pane (the queue only while focused), or just the focused pane.
fn draw_body(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    meters: &MeterState,
    covers: &mut CoverProtocols,
    t: &Text,
) {
    let modal_open = !matches!(state.overlay, Overlay::None);
    let split = |constraints: &[Constraint]| {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints(constraints)
            .split(area)
    };
    if area.width >= THREE_COLUMNS_MIN {
        let columns = split(&[
            // Wide enough for the longest section name.
            Constraint::Length((area.width / 5).max(18)),
            Constraint::Length(1),
            Constraint::Min(20),
            Constraint::Length(1),
            Constraint::Percentage(24),
        ]);
        draw_library_pane(frame, columns[0], state, t);
        draw_vrule(frame, columns[1]);
        draw_center_pane(frame, columns[2], state, status, meters, t);
        draw_vrule(frame, columns[3]);
        draw_right_column(frame, columns[4], state, covers, t, modal_open);
    } else if area.width >= TWO_COLUMNS_MIN {
        if state.pane == Pane::Queue {
            let columns = split(&[
                Constraint::Min(20),
                Constraint::Length(1),
                Constraint::Percentage(45),
            ]);
            draw_center_pane(frame, columns[0], state, status, meters, t);
            draw_vrule(frame, columns[1]);
            draw_queue_pane(frame, columns[2], state, t);
        } else {
            let columns = split(&[
                Constraint::Length(20),
                Constraint::Length(1),
                Constraint::Min(20),
            ]);
            draw_library_pane(frame, columns[0], state, t);
            draw_vrule(frame, columns[1]);
            draw_center_pane(frame, columns[2], state, status, meters, t);
        }
    } else {
        match state.pane {
            Pane::Library => draw_library_pane(frame, area, state, t),
            Pane::Main => draw_center_pane(frame, area, state, status, meters, t),
            Pane::Queue => draw_queue_pane(frame, area, state, t),
        }
    }
}

/// The few keys that matter for the focused pane, on the last row. Hints that
/// do not fit are left out; the way to the full help always stays.
fn draw_hints(frame: &mut Frame<'_>, area: Rect, state: &AppState, t: &Text) {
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
            let on_album = super::keys::highlighted_album(state).is_some();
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

fn draw_hrule(frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let line = "─".repeat(area.width as usize);
    frame.render_widget(
        Paragraph::new(Line::styled(line, Style::default().fg(Color::DarkGray))),
        area,
    );
}

fn draw_vrule(frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let lines: Vec<Line<'static>> = (0..area.height)
        .map(|_| Line::styled("│", Style::default().fg(Color::DarkGray)))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn draw_section_header(frame: &mut Frame<'_>, area: Rect, left: &str, right: &str, active: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    let right_len = text_width(right);
    let max_left = width.saturating_sub(right_len + 3);
    let left_text = truncate_chars(left, max_left);
    let left_len = text_width(&left_text);
    let gap = width.saturating_sub(left_len + right_len + 2);

    let title_style = if active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let line = Line::from(vec![
        Span::raw(" "),
        Span::styled(left_text, title_style),
        Span::raw(" ".repeat(gap)),
        Span::styled(right.to_string(), Style::default().fg(Color::DarkGray)),
        Span::raw(" "),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_header(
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

fn draw_library_pane(frame: &mut Frame<'_>, area: Rect, state: &AppState, t: &Text) {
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

fn draw_center_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    meters: &MeterState,
    t: &Text,
) {
    let show_meters = state.show_meters && area.height >= 12;
    let constraints = if show_meters {
        vec![
            Constraint::Length(3), // Editorial Now Playing (no box)
            Constraint::Length(1), // Hairline divider
            Constraint::Min(4),    // Main track/album list
            Constraint::Length(1), // Hairline divider
            Constraint::Length(2), // Stereo VU + rolling loudness sparkline
        ]
    } else {
        vec![
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Min(4),
        ]
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    draw_now_playing(frame, chunks[0], state, status, t);
    draw_hrule(frame, chunks[1]);
    draw_main_list(frame, chunks[2], state, status, t);
    if show_meters {
        draw_hrule(frame, chunks[3]);
        draw_meter_bar(frame, chunks[4], status, meters);
    }
}

fn draw_now_playing(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    t: &Text,
) {
    let width = area.width as usize;
    if let (Some(track), Some(busy)) = (&state.starting, &state.starting_message) {
        let lines = vec![
            Line::styled(
                truncate_chars(&format!(" … {busy}"), width.saturating_sub(1)),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::styled(
                format!(
                    "   {}",
                    truncate_chars(&track_credits(track, t), width.saturating_sub(4))
                ),
                Style::default().fg(Color::Gray),
            ),
            progress_line_styled(Duration::ZERO, None, width.saturating_sub(2).max(4)),
        ];
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    let icon = match status.state {
        PlaybackState::Playing => "▶",
        PlaybackState::Paused => "⏸",
        PlaybackState::Loading => "…",
        PlaybackState::Stopped => "■",
    };

    let time_str = format!(
        "{} / {}",
        format_mmss(status.position),
        status
            .duration
            .map_or_else(|| "--:--".to_string(), format_mmss)
    );

    let (row1, row2) = match &status.track {
        Some(track) => {
            let max_title = width.saturating_sub(time_str.len() + 6);
            let title_text = truncate_chars(&track.title, max_title);
            let gap1 = width.saturating_sub(text_width(&title_text) + time_str.len() + 4);
            let r1 = Line::from(vec![
                Span::styled(
                    format!(" {icon} "),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(title_text, Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(" ".repeat(gap1)),
                Span::styled(time_str, Style::default().fg(Color::Gray)),
                Span::raw(" "),
            ]);

            let r2 = Line::from(vec![
                Span::raw("   "),
                Span::styled(
                    truncate_chars(&track_credits(track, t), width.saturating_sub(4)),
                    Style::default().fg(Color::Gray),
                ),
            ]);
            (r1, r2)
        }
        None => (
            Line::styled(
                format!(" {icon} {}", t.nothing_playing),
                Style::default().fg(Color::DarkGray),
            ),
            Line::styled(
                format!("   {}", t.press_slash_hint),
                Style::default().fg(Color::DarkGray),
            ),
        ),
    };

    let bar_w = width.saturating_sub(2).max(4);
    let row3 = progress_line_styled(status.position, status.duration, bar_w);

    frame.render_widget(Paragraph::new(vec![row1, row2, row3]), area);
}

fn draw_main_list(frame: &mut Frame<'_>, area: Rect, state: &AppState, status: &Status, t: &Text) {
    let active = state.pane == Pane::Main;
    let playing_ref = status.track.as_ref().map(|tr| &tr.track_ref);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(2)])
        .split(area);

    let list_w = layout[1].width as usize;

    draw_main_rows(frame, &layout, list_w, state, playing_ref, active, t);
    // Searches and page loads are announced where their result will show up.
    if let Some(busy) = state.busy_message() {
        let text = truncate_chars(&format!(" ⏳ {busy}"), layout[0].width as usize);
        frame.render_widget(Clear, layout[0]);
        frame.render_widget(
            Paragraph::new(Line::styled(
                text,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
            layout[0],
        );
    }
}

/// The heading and rows of the current main view.
fn draw_main_rows(
    frame: &mut Frame<'_>,
    layout: &[Rect],
    list_w: usize,
    state: &AppState,
    playing_ref: Option<&TrackRef>,
    active: bool,
    t: &Text,
) {
    match &state.main_view {
        MainView::TrackList {
            title,
            kind,
            rows: track_rows,
            ..
        } => {
            let base_right = if let TrackListKind::Album(al) = kind {
                if al.saved {
                    t.album_saved_badge.to_string()
                } else {
                    t.album_save_hint.to_string()
                }
            } else {
                track_rows.len().to_string()
            };
            let right_hdr = format_view_meta_right(state, &base_right, true, t);
            draw_section_header(frame, layout[0], &title.to_uppercase(), &right_hdr, active);

            if track_rows.is_empty() {
                draw_empty_message(frame, layout[1], &empty_view_message(state, t));
                return;
            }
            let items: Vec<ListItem<'_>> = {
                let sel_idx = state.main_selected.min(track_rows.len() - 1);
                track_rows
                    .iter()
                    .map(|row| &row.info)
                    .enumerate()
                    .map(|(i, track)| {
                        let dl_mark = if state.is_downloading(&track.track_ref) {
                            DownloadMark::Pending
                        } else if state.is_downloaded(&track.track_ref) {
                            DownloadMark::Downloaded
                        } else {
                            DownloadMark::None
                        };
                        format_track_row_editorial(
                            track,
                            list_w,
                            state.is_favorite(&track.track_ref),
                            dl_mark,
                            playing_ref == Some(&track.track_ref),
                            i == sel_idx,
                            active,
                        )
                    })
                    .collect()
            };

            let list = List::new(items);
            let mut list_state = ListState::default();
            list_state.select(Some(state.main_selected.min(track_rows.len() - 1)));
            frame.render_stateful_widget(list, layout[1], &mut list_state);
        }
        MainView::AlbumList { title, albums, .. } => {
            let right_hdr = format_view_meta_right(state, &albums.len().to_string(), false, t);
            draw_section_header(frame, layout[0], &title.to_uppercase(), &right_hdr, active);

            if albums.is_empty() {
                draw_empty_message(frame, layout[1], &empty_view_message(state, t));
                return;
            }
            let items: Vec<ListItem<'_>> = {
                let sel_idx = state.main_selected.min(albums.len() - 1);
                albums
                    .iter()
                    .enumerate()
                    .map(|(i, al)| {
                        format_album_row(
                            &al.info,
                            al.tracks.as_ref().map(Vec::len),
                            list_w,
                            i == sel_idx,
                            active,
                            t,
                        )
                    })
                    .collect()
            };

            let list = List::new(items);
            let mut list_state = ListState::default();
            list_state.select(Some(state.main_selected.min(albums.len() - 1)));
            frame.render_stateful_widget(list, layout[1], &mut list_state);
        }
        MainView::ArtistList { title, artists, .. } => {
            let right_hdr = format_view_meta_right(state, &artists.len().to_string(), false, t);
            draw_section_header(frame, layout[0], &title.to_uppercase(), &right_hdr, active);
            if artists.is_empty() {
                draw_empty_message(frame, layout[1], &empty_view_message(state, t));
                return;
            }
            let items: Vec<ListItem<'_>> = {
                let sel_idx = state.main_selected.min(artists.len() - 1);
                artists
                    .iter()
                    .enumerate()
                    .map(|(i, ar)| {
                        format_artist_row(
                            &ar.name,
                            ar.subtitle.as_deref().unwrap_or(""),
                            list_w,
                            i == sel_idx,
                            active,
                        )
                    })
                    .collect()
            };
            let mut list_state = ListState::default();
            list_state.select(Some(state.main_selected.min(artists.len() - 1)));
            frame.render_stateful_widget(List::new(items), layout[1], &mut list_state);
        }
        MainView::Artist {
            page,
            entries,
            loading,
        } => {
            let mut right = page.artist.subtitle.clone().unwrap_or_default();
            if state.offline_only {
                right = format!("{} · {right}", t.offline_only_badge);
            }
            draw_section_header(
                frame,
                layout[0],
                &page.artist.name.to_uppercase(),
                &right,
                active,
            );
            let sel_idx = state.main_selected.min(entries.len().saturating_sub(1));
            let mut items: Vec<ListItem<'_>> = Vec::with_capacity(entries.len() + 3);
            let mut selected_display = None;
            let mut current_section = None;
            for (i, entry) in entries.iter().enumerate() {
                let section = entry.section();
                if current_section != Some(section) {
                    if current_section.is_some() {
                        items.push(ListItem::new(Line::raw("")));
                    }
                    current_section = Some(section);
                    items.push(artist_section_heading(section, t));
                }
                let is_sel = i == sel_idx;
                if is_sel {
                    selected_display = Some(items.len());
                }
                let item = match entry {
                    ArtistEntry::Song(track) => {
                        let dl_mark = if state.is_downloading(&track.track_ref) {
                            DownloadMark::Pending
                        } else if state.is_downloaded(&track.track_ref) {
                            DownloadMark::Downloaded
                        } else {
                            DownloadMark::None
                        };
                        format_track_row_editorial(
                            track,
                            list_w,
                            state.is_favorite(&track.track_ref),
                            dl_mark,
                            playing_ref == Some(&track.track_ref),
                            is_sel,
                            active,
                        )
                    }
                    ArtistEntry::Album { info, .. } => {
                        format_album_row(info, None, list_w, is_sel, active, t)
                    }
                    ArtistEntry::ShowAll(s) => {
                        let label = if *loading == Some(*s) {
                            t.artist_loading
                        } else {
                            t.artist_show_all
                        };
                        format_artist_row(&format!("{label} →"), "", list_w, is_sel, active)
                    }
                };
                items.push(item);
            }
            if entries.is_empty() {
                draw_empty_message(frame, layout[1], &empty_view_message(state, t));
                return;
            }
            let mut list_state = ListState::default();
            list_state.select(selected_display);
            frame.render_stateful_widget(List::new(items), layout[1], &mut list_state);
        }
    }
}

/// `Artist · Album`, or the source when neither is known.
fn track_credits(track: &TrackInfo, t: &Text) -> String {
    match (&track.artist, &track.album) {
        (Some(artist), Some(album)) => format!("{artist} · {album}"),
        (Some(one), None) | (None, Some(one)) => one.clone(),
        (None, None) => source_badge(track.track_ref.kind(), t).to_string(),
    }
}

/// Why the current view is empty and what to do about it.
fn empty_view_message(state: &AppState, t: &Text) -> String {
    if !state.view_filter.trim().is_empty() {
        return t.empty_filtered.to_string();
    }
    match &state.main_view {
        MainView::TrackList { all_rows, .. } if !all_rows.is_empty() => t.empty_offline,
        MainView::Artist { .. } if state.offline_only => t.empty_offline,
        MainView::TrackList { kind, .. } => match kind {
            TrackListKind::Favorites => t.empty_favorites,
            TrackListKind::LocalFiles => {
                return t.empty_local.replace("{dir}", &state.music_dir);
            }
            TrackListKind::RecentlyPlayed | TrackListKind::MostPlayed => t.empty_history,
            TrackListKind::Playlist { .. } => t.empty_playlist,
            TrackListKind::Album(_) | TrackListKind::Results => t.empty_results,
        },
        MainView::AlbumList {
            kind: AlbumListKind::Saved,
            ..
        } => t.empty_albums,
        MainView::ArtistList {
            kind: ArtistListKind::Library,
            ..
        } => t.empty_artists,
        MainView::AlbumList { .. } | MainView::ArtistList { .. } | MainView::Artist { .. } => {
            t.empty_results
        }
    }
    .to_string()
}

fn draw_empty_message(frame: &mut Frame<'_>, area: Rect, message: &str) {
    let padded = Rect::new(
        area.x.saturating_add(2),
        area.y,
        area.width.saturating_sub(4),
        area.height,
    );
    frame.render_widget(
        Paragraph::new(Line::styled(
            message.to_string(),
            Style::default().fg(Color::DarkGray),
        ))
        .wrap(Wrap { trim: true }),
        padded,
    );
}

/// Dim, letter-spaced section heading inside an artist page (not selectable).
fn artist_section_heading(section: ArtistSection, t: &Text) -> ListItem<'static> {
    let label = match section {
        ArtistSection::TopSongs => t.artist_top_songs,
        ArtistSection::Albums => t.artist_albums,
        ArtistSection::Singles => t.artist_singles,
    };
    ListItem::new(Line::from(vec![
        Span::raw("  "),
        Span::styled(
            label.to_uppercase(),
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        ),
    ]))
}

fn selection_prefix(is_sel: bool, active: bool) -> Span<'static> {
    if is_sel && active {
        Span::styled("▎ ", Style::default().fg(Color::Cyan))
    } else if is_sel {
        Span::styled("▸ ", Style::default().fg(Color::DarkGray))
    } else {
        Span::raw("  ")
    }
}

/// A name with a dim right-aligned detail (artists, "Show all" rows).
fn format_artist_row(
    name: &str,
    detail: &str,
    list_w: usize,
    is_sel: bool,
    active: bool,
) -> ListItem<'static> {
    let name_style = if is_sel && active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    let detail_len = text_width(detail);
    let name_disp = truncate_chars(name, list_w.saturating_sub(detail_len + 6).max(4));
    let gap = list_w.saturating_sub(2 + text_width(&name_disp) + detail_len + 1);
    ListItem::new(Line::from(vec![
        selection_prefix(is_sel, active),
        Span::styled(name_disp, name_style),
        Span::raw(" ".repeat(gap)),
        Span::styled(detail.to_string(), Style::default().fg(Color::DarkGray)),
        Span::raw(" "),
    ]))
}

/// An album row: `★ Title — Artist          year · N tracks`.
fn format_album_row(
    info: &AlbumInfo,
    track_count: Option<usize>,
    list_w: usize,
    is_sel: bool,
    active: bool,
    t: &Text,
) -> ListItem<'static> {
    let prefix = selection_prefix(is_sel, active);
    let star = if info.saved { "★ " } else { "  " };
    let artist = info.artist.as_deref().unwrap_or(t.unknown_artist);
    let right = match (info.year, track_count) {
        (Some(y), Some(n)) => format!("{y} · {}", t.tracks(n)),
        (Some(y), None) => y.to_string(),
        (None, Some(n)) => t.tracks(n),
        (None, None) => String::new(),
    };
    let title_style = if is_sel && active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    let avail = list_w.saturating_sub(text_width(&right) + 7);
    let combined_len = text_width(&info.title) + 3 + text_width(artist);
    let (t_disp, a_disp) = if combined_len <= avail {
        (info.title.clone(), format!(" — {artist}"))
    } else {
        let half = (avail * 55) / 100;
        let t_cut = truncate_chars(&info.title, half.max(6));
        let rem = avail.saturating_sub(text_width(&t_cut) + 3);
        let a_cut = if rem >= 4 {
            format!(" — {}", truncate_chars(artist, rem))
        } else {
            String::new()
        };
        (t_cut, a_cut)
    };
    let left_used = 4 + text_width(&t_disp) + text_width(&a_disp);
    let gap = list_w.saturating_sub(left_used + text_width(&right) + 1);
    ListItem::new(Line::from(vec![
        prefix,
        Span::styled(star, Style::default().fg(Color::Yellow)),
        Span::styled(t_disp, title_style),
        Span::styled(a_disp, Style::default().fg(Color::Gray)),
        Span::raw(" ".repeat(gap)),
        Span::styled(right, Style::default().fg(Color::DarkGray)),
        Span::raw(" "),
    ]))
}

fn format_track_row_editorial(
    track: &TrackInfo,
    width: usize,
    is_fav: bool,
    dl_mark: DownloadMark,
    is_playing: bool,
    is_selected: bool,
    pane_active: bool,
) -> ListItem<'static> {
    let prefix = if is_selected && pane_active {
        Span::styled("▎ ", Style::default().fg(Color::Cyan))
    } else if is_selected {
        Span::styled("▸ ", Style::default().fg(Color::DarkGray))
    } else {
        Span::raw("  ")
    };

    let dur = track
        .duration
        .map(format_mmss)
        .unwrap_or_else(|| "--:--".to_string());
    let (badge, badge_color) = track_quality_badge(track);
    let fav_str = if is_fav { "♥ " } else { "  " };
    let dl_span = match dl_mark {
        DownloadMark::Downloaded => Span::styled(
            format!("{DOWNLOADED_SYMBOL} "),
            Style::default().fg(Color::Green),
        ),
        DownloadMark::Pending => Span::styled(
            format!("{DOWNLOADING_SYMBOL} "),
            Style::default().fg(Color::Yellow),
        ),
        DownloadMark::None => Span::raw("  "),
    };
    // Right cluster: "↓ ♥ 04:44    YTM " (fixed right-aligned column!)
    let right_len = 2 + 2 + dur.len() + 1 + 6 + 1;
    let avail_left = width.saturating_sub(right_len + 3);

    let artist = track.artist.as_deref().unwrap_or("");
    let album = track
        .album
        .as_deref()
        .filter(|al| !al.is_empty() && !al.eq_ignore_ascii_case(&track.title))
        .unwrap_or("");

    let mut remaining = avail_left;
    let title_disp = if artist.is_empty() {
        truncate_chars(&track.title, remaining)
    } else {
        let cap = (remaining * 52 / 100).max(12).min(remaining);
        truncate_chars(&track.title, cap)
    };
    remaining = remaining.saturating_sub(text_width(&title_disp));

    let artist_disp = if !artist.is_empty() && remaining >= 6 {
        let cap = if album.is_empty() {
            remaining.saturating_sub(3)
        } else {
            (remaining * 58 / 100).saturating_sub(3).max(6)
        };
        let cut = truncate_chars(artist, cap);
        let formatted = format!(" — {cut}");
        remaining = remaining.saturating_sub(text_width(&formatted));
        formatted
    } else {
        String::new()
    };

    let album_disp = if !album.is_empty() && remaining >= 6 {
        let cut = truncate_chars(album, remaining.saturating_sub(3));
        format!(" · {cut}")
    } else {
        String::new()
    };

    let left_used =
        2 + text_width(&title_disp) + text_width(&artist_disp) + text_width(&album_disp);
    let gap = width.saturating_sub(left_used + right_len);

    let title_style = if is_playing {
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD)
    } else if is_selected && pane_active {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else if is_selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };

    let dur_style = if is_selected && pane_active {
        Style::default().fg(Color::Gray)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let mut spans = vec![prefix, Span::styled(title_disp, title_style)];
    if !artist_disp.is_empty() {
        spans.push(Span::styled(artist_disp, Style::default().fg(Color::Gray)));
    }
    if !album_disp.is_empty() {
        spans.push(Span::styled(
            album_disp,
            Style::default().fg(Color::DarkGray),
        ));
    }
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(dl_span);
    spans.push(Span::styled(fav_str, Style::default().fg(Color::Red)));
    spans.push(Span::styled(format!("{dur} "), dur_style));
    spans.push(Span::styled(
        format!("{badge:>6}"),
        Style::default().fg(badge_color),
    ));
    spans.push(Span::raw(" "));

    ListItem::new(Line::from(spans))
}

/// Renders the compact 2-line stereo VU meter (L/R) + rolling loudness
/// sparkline + live peak dB at the bottom of the center column.
fn draw_meter_bar(frame: &mut Frame<'_>, area: Rect, status: &Status, meters: &MeterState) {
    if area.height < 2 || area.width < 24 {
        return;
    }
    let width = area.width as usize;

    let lufs_val = status
        .track
        .as_ref()
        .and_then(|tr| tr.gain.track_lufs)
        .map_or_else(|| " --.-".to_string(), |v| format!("{v:>5.1}"));
    let spark = meters.sparkline();
    let right_top_len = 5 + text_width(&spark) + 1 + lufs_val.len() + 1;

    let (peak_text, peak_color) = match meters.peak_db {
        Some(db) => {
            let color = if db > -1.0 {
                Color::Red
            } else if db > -6.0 {
                Color::Yellow
            } else {
                Color::Green
            };
            (format!("{db:>5.1} dB"), color)
        }
        None => ("  -∞ dB".to_string(), Color::DarkGray),
    };
    let right_bot_len = 5 + text_width(&peak_text) + 1;

    let right_col_w = right_top_len.max(right_bot_len);
    let bar_len = width.saturating_sub(right_col_w + 6).clamp(8, 36);

    let mut top_spans = vec![Span::styled(" L ", Style::default().fg(Color::DarkGray))];
    push_vu_segments(&mut top_spans, meters.left, bar_len);
    let top_gap = width.saturating_sub(3 + bar_len + right_top_len);
    top_spans.push(Span::raw(" ".repeat(top_gap)));
    top_spans.push(Span::styled("LUFS ", Style::default().fg(Color::DarkGray)));
    top_spans.push(Span::styled(spark, Style::default().fg(Color::Cyan)));
    top_spans.push(Span::raw(" "));
    top_spans.push(Span::styled(lufs_val, Style::default().fg(Color::Gray)));
    top_spans.push(Span::raw(" "));

    let mut bot_spans = vec![Span::styled(" R ", Style::default().fg(Color::DarkGray))];
    push_vu_segments(&mut bot_spans, meters.right, bar_len);
    let bot_gap = width.saturating_sub(3 + bar_len + right_bot_len);
    bot_spans.push(Span::raw(" ".repeat(bot_gap)));
    bot_spans.push(Span::styled("PEAK ", Style::default().fg(Color::DarkGray)));
    bot_spans.push(Span::styled(peak_text, Style::default().fg(peak_color)));
    bot_spans.push(Span::raw(" "));

    frame.render_widget(
        Paragraph::new(vec![Line::from(top_spans), Line::from(bot_spans)]),
        area,
    );
}

fn push_vu_segments(spans: &mut Vec<Span<'static>>, level: f32, width: usize) {
    let filled = ((level.clamp(0.0, 1.0) * width as f32).round() as usize).min(width);
    let yellow_start = (width * 65) / 100;
    let red_start = (width * 85) / 100;

    let green_n = filled.min(yellow_start);
    let yellow_n = filled
        .saturating_sub(yellow_start)
        .min(red_start.saturating_sub(yellow_start));
    let red_n = filled.saturating_sub(red_start);
    let empty_n = width.saturating_sub(filled);

    if green_n > 0 {
        spans.push(Span::styled(
            "━".repeat(green_n),
            Style::default().fg(Color::Green),
        ));
    }
    if yellow_n > 0 {
        spans.push(Span::styled(
            "━".repeat(yellow_n),
            Style::default().fg(Color::Yellow),
        ));
    }
    if red_n > 0 {
        spans.push(Span::styled(
            "━".repeat(red_n),
            Style::default().fg(Color::Red),
        ));
    }
    if empty_n > 0 {
        spans.push(Span::styled(
            "─".repeat(empty_n),
            Style::default().fg(Color::DarkGray),
        ));
    }
}

/// Draws the right column: borderless Up Next queue on top, hairline divider,
/// and a dynamically scaled 1:1 square cover preview + centered caption below.
fn draw_right_column(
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

fn draw_queue_pane(frame: &mut Frame<'_>, area: Rect, state: &AppState, t: &Text) {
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

fn draw_preview_cover(
    frame: &mut Frame<'_>,
    area: Rect,
    covers: &mut CoverProtocols,
    modal_open: bool,
) {
    if area.width < 4 || area.height < 2 {
        return;
    }

    let has_caption = covers.preview_title.is_some() && area.height >= 5;
    let (img_slot, caption_slot) = if has_caption {
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(2), Constraint::Length(2)])
            .split(area);
        (parts[0], Some(parts[1]))
    } else {
        (area, None)
    };

    if !modal_open {
        let padded = Rect::new(
            img_slot.x.saturating_add(1),
            img_slot.y,
            img_slot.width.saturating_sub(2),
            img_slot.height,
        );
        let font_size = covers.font_size;
        if let Some(proto) = covers.preview.as_mut() {
            let sq = square_area_in(padded, font_size);
            render_square_cover(frame, sq, proto);
        }
    }

    if let Some(cap_area) = caption_slot
        && let Some(title) = &covers.preview_title
    {
        let max_w = cap_area.width.saturating_sub(2) as usize;
        let line1 = Line::styled(
            truncate_chars(title, max_w),
            Style::default().add_modifier(Modifier::BOLD),
        );
        let line2 = Line::styled(
            truncate_chars(covers.preview_subtitle.as_deref().unwrap_or(""), max_w),
            Style::default().fg(Color::DarkGray),
        );
        frame.render_widget(
            Paragraph::new(vec![line1, line2]).alignment(Alignment::Center),
            cap_area,
        );
    }
}

fn render_square_cover(frame: &mut Frame<'_>, area: Rect, proto: &mut StatefulProtocol) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let widget = StatefulImage::new().resize(Resize::Fit(Some(FilterType::Triangle)));
    frame.render_stateful_widget(widget, area, proto);
}

fn modal_block(title: String) -> Block<'static> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan))
}

fn draw_search_modal(
    frame: &mut Frame<'_>,
    query: &str,
    mode: SearchMode,
    lang: crate::i18n::Language,
    t: &Text,
) {
    let area = centered_rect(72, 7, frame.area());
    frame.render_widget(Clear, area);
    // Pill row: the active source is bold cyan, the others dim.
    let mut pills: Vec<Span<'_>> = Vec::with_capacity(SearchMode::ALL.len() * 2);
    for (i, m) in SearchMode::ALL.iter().enumerate() {
        if i > 0 {
            pills.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
        }
        let style = if *m == mode {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        pills.push(Span::styled(m.pill(lang), style));
    }
    let text = vec![
        Line::from(pills),
        Line::styled(mode.label(lang), Style::default().fg(Color::Gray)),
        Line::from(vec![
            Span::styled("> ", Style::default().fg(Color::Cyan)),
            Span::raw(query),
            Span::styled("█", Style::default().fg(Color::Cyan)),
        ]),
        Line::raw(""),
        Line::styled(t.modal_search_hint, Style::default().fg(Color::DarkGray)),
    ];
    let widget = Paragraph::new(text).block(modal_block(format!(" {} ", t.modal_search_title)));
    frame.render_widget(widget, area);
}

fn draw_input_modal(frame: &mut Frame<'_>, title: &str, prompt: &str, value: &str, hint: &str) {
    let area = centered_rect(60, 6, frame.area());
    frame.render_widget(Clear, area);
    let text = vec![
        Line::styled(prompt, Style::default().fg(Color::DarkGray)),
        Line::from(vec![
            Span::styled("> ", Style::default().fg(Color::Cyan)),
            Span::raw(value),
            Span::styled("█", Style::default().fg(Color::Cyan)),
        ]),
        Line::raw(""),
        Line::styled(hint, Style::default().fg(Color::DarkGray)),
    ];
    let widget = Paragraph::new(text).block(modal_block(format!(" {title} ")));
    frame.render_widget(widget, area);
}

fn draw_confirm_delete_modal(frame: &mut Frame<'_>, name: &str, track_count: usize, t: &Text) {
    let area = centered_rect(56, 6, frame.area());
    frame.render_widget(Clear, area);
    let text = vec![
        Line::from(vec![
            Span::raw(t.modal_delete_playlist_prompt),
            Span::styled(format!(" \"{name}\""), Style::default().fg(Color::Cyan)),
            Span::raw("?"),
        ]),
        Line::styled(t.tracks(track_count), Style::default().fg(Color::DarkGray)),
        Line::raw(""),
        Line::styled(
            t.modal_delete_playlist_hint,
            Style::default().fg(Color::DarkGray),
        ),
    ];
    let widget =
        Paragraph::new(text).block(modal_block(format!(" {} ", t.modal_delete_playlist_title)));
    frame.render_widget(widget, area);
}

fn format_view_meta_right(state: &AppState, base: &str, include_offline: bool, t: &Text) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(spec) = state.current_sort()
        && spec.key != SortKey::Default
    {
        let is_album_list = matches!(state.main_view, MainView::AlbumList { .. });
        parts.push(format!(
            "{} {}",
            sort_key_label(spec.key, is_album_list, t),
            spec.dir.arrow()
        ));
    }
    if include_offline && state.offline_only {
        parts.push(t.offline_only_badge.to_string());
    }
    let filter = state.view_filter.trim();
    if !filter.is_empty() {
        parts.push(format!(
            "{}: \"{}\"",
            t.filter_label,
            truncate_chars(filter, 16)
        ));
    }
    if !base.is_empty() {
        parts.push(base.to_string());
    }
    parts.join(" · ")
}

fn draw_playlist_picker(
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
                spans.push(Span::styled(" ✓", Style::default().fg(Color::Green)));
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
            .title_bottom(Line::styled(
                format!(" {} ", t.modal_picker_hint),
                Style::default().fg(Color::DarkGray),
            )),
        )
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▎ ");

    let mut list_state = ListState::default();
    list_state.select(Some(selected.min(state.playlists.len())));
    frame.render_stateful_widget(list, area, &mut list_state);
}

struct TrackInfoModalView<'a> {
    track: &'a TrackInfo,
    play_count: u64,
    is_favorite: bool,
    details: Option<&'a TrackDetails>,
    loading: bool,
    error: Option<&'a str>,
    scroll: u16,
    status: &'a Status,
    lang: Language,
    t: &'a Text,
}

fn draw_track_info_modal(
    frame: &mut Frame<'_>,
    view: TrackInfoModalView<'_>,
    covers: &mut CoverProtocols,
) -> u16 {
    let t = view.t;
    let frame_area = frame.area();
    let modal_w = ((u32::from(frame_area.width) * 86) / 100).clamp(44, 118) as u16;
    let modal_h = ((u32::from(frame_area.height) * 84) / 100).clamp(14, 42) as u16;
    let area = centered_rect(modal_w, modal_h, frame_area);
    frame.render_widget(Clear, area);

    let title_bar = format!(
        " {} — {} ",
        t.info_title,
        truncate_chars(&view.track.title, area.width.saturating_sub(24) as usize)
    );
    let block = modal_block(title_bar).title_bottom(Line::styled(
        format!(" {} ", t.info_hint),
        Style::default().fg(Color::DarkGray),
    ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let info_lines = build_track_info_lines(&view);

    let text_area = if inner.width >= 58 && inner.height >= 10 {
        let cover_col_w = ((u32::from(inner.width) * 34) / 100).clamp(18, 38) as u16;
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(cover_col_w),
                Constraint::Length(2),
                Constraint::Min(28),
            ])
            .split(inner);

        let left_parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(6), Constraint::Length(4)])
            .split(cols[0]);

        let font_size = covers.font_size;
        if let Some(proto) = covers.detail.as_mut() {
            let sq = square_area_in(left_parts[0], font_size);
            render_square_cover(frame, sq, proto);
        }

        let summary_lines = build_cover_caption_lines(&view);
        frame.render_widget(
            Paragraph::new(summary_lines).wrap(Wrap { trim: true }),
            left_parts[1],
        );

        cols[2]
    } else {
        inner
    };

    let paragraph = Paragraph::new(info_lines).wrap(Wrap { trim: false });
    let rows = u16::try_from(paragraph.line_count(text_area.width)).unwrap_or(u16::MAX);
    let max_scroll = rows.saturating_sub(text_area.height);
    let paragraph = paragraph.scroll((view.scroll.min(max_scroll), 0));
    frame.render_widget(paragraph, text_area);
    max_scroll
}

fn build_cover_caption_lines(view: &TrackInfoModalView<'_>) -> Vec<Line<'static>> {
    let t = view.t;
    let source = source_badge(view.track.track_ref.kind(), t);
    let (badge, badge_color) = track_quality_badge(view.track);
    let mut top = vec![
        Span::styled(
            format!("[{badge}] "),
            Style::default()
                .fg(badge_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(source.to_string(), Style::default().fg(Color::Gray)),
    ];
    if view.is_favorite {
        top.push(Span::styled("  ♥", Style::default().fg(Color::Red)));
    }
    let dur = view
        .track
        .duration
        .map(format_mmss)
        .unwrap_or_else(|| "--:--".to_string());
    let bottom = Line::styled(
        format!("{dur} · {} {}", view.play_count, t.info_plays),
        Style::default().fg(Color::DarkGray),
    );
    vec![Line::raw(""), Line::from(top), bottom]
}

fn build_track_info_lines(view: &TrackInfoModalView<'_>) -> Vec<Line<'static>> {
    let t = view.t;
    let tr = view.track;
    let d = view.details;
    let mut lines: Vec<Line<'static>> = Vec::new();

    push_section(&mut lines, t.info_section_general);
    push_kv(&mut lines, t.info_field_title, &tr.title);
    if let Some(artist) = &tr.artist {
        push_kv(&mut lines, t.info_field_artist, artist);
    }
    if let Some(album) = &tr.album {
        push_kv(&mut lines, t.info_field_album, album);
    }
    if let Some(num) = tr.track_number {
        push_kv(&mut lines, t.info_field_track, &num.to_string());
    }
    if let Some(date) = d.and_then(|x| x.release_date.as_deref()) {
        push_kv(&mut lines, t.info_field_year, date);
    }
    if let Some(dur) = tr.duration {
        push_kv(&mut lines, t.info_field_duration, &format_mmss(dur));
    }
    push_kv(
        &mut lines,
        t.info_field_source,
        source_badge(tr.track_ref.kind(), t),
    );
    if let Some(channel) = d.and_then(|x| x.channel.as_deref()) {
        push_kv(&mut lines, t.info_field_channel, channel);
    }
    if let Some(genre) = d.and_then(|x| x.genre.as_deref()) {
        push_kv(&mut lines, t.info_field_genre, genre);
    }
    if let Some(label) = d.and_then(|x| x.label.as_deref()) {
        push_kv(&mut lines, t.info_field_label, label);
    }
    if let Some(copyright) = d.and_then(|x| x.copyright.as_deref()) {
        push_kv(&mut lines, t.info_field_copyright, copyright);
    }
    if let Some(license) = d.and_then(|x| x.license.as_deref()) {
        push_kv(&mut lines, t.info_field_license, license);
    }

    if let Some(det) = d {
        let mut stats = Vec::new();
        if let Some(v) = det.view_count {
            stats.push(format!("{} {}", format_count(v), t.info_views));
        }
        if let Some(l) = det.like_count {
            stats.push(format!("{} {}", format_count(l), t.info_likes));
        }
        if let Some(r) = det.repost_count {
            stats.push(format!("{} {}", format_count(r), t.info_reposts));
        }
        if !stats.is_empty() {
            push_kv(&mut lines, t.info_field_stats, &stats.join(" · "));
        }
    }

    let mut lib_parts = vec![format!("{} {}", view.play_count, t.info_plays)];
    if view.is_favorite {
        lib_parts.insert(0, t.info_favorite.to_string());
    }
    push_kv(&mut lines, t.info_field_library, &lib_parts.join(" · "));
    push_kv(
        &mut lines,
        t.info_field_location,
        &track_location(&tr.track_ref),
    );

    lines.push(Line::raw(""));
    push_section(&mut lines, t.info_section_audio);

    let is_playing_this = view
        .status
        .track
        .as_ref()
        .is_some_and(|cur| cur.track_ref == tr.track_ref);

    if is_playing_this && let Some(fmt) = &view.status.format {
        let bits = fmt
            .bits_per_sample
            .map(|b| format!(" {b}-bit"))
            .unwrap_or_default();
        let val = format!(
            "{} {:.1} kHz{bits} {}ch",
            fmt.codec,
            f64::from(fmt.sample_rate) / 1000.0,
            fmt.channels
        );
        push_kv(&mut lines, t.info_field_format, &val);
    } else if let Some(det) = d
        && det.audio_codec.is_some()
    {
        let mut fmt = det.audio_codec.clone().unwrap_or_default();
        if let Some(sr) = det.sample_rate {
            fmt.push_str(&format!(" {:.1} kHz", f64::from(sr) / 1000.0));
        }
        if let Some(bd) = det.bit_depth {
            fmt.push_str(&format!(" {bd}-bit"));
        }
        if let Some(ch) = det.channels {
            fmt.push_str(&format!(" {ch}ch"));
        }
        push_kv(&mut lines, t.info_field_format, &fmt);
    }

    if let Some(kbps) = d.and_then(|x| x.bitrate_kbps) {
        push_kv(&mut lines, t.info_field_bitrate, &format!("{kbps} kbps"));
    }
    if let Some(bytes) = d.and_then(|x| x.file_size_bytes) {
        push_kv(&mut lines, t.info_field_filesize, &format_bytes(bytes));
    }

    let loudness_str = match tr.gain.track_lufs {
        Some(lufs) => {
            let origin = match tr.gain.origin {
                GainOrigin::ReplayGain => "ReplayGain",
                GainOrigin::R128 => "R128",
                GainOrigin::YouTube => "YouTube",
                GainOrigin::Measured => match view.lang {
                    Language::En => "EBU R128 measured",
                    Language::It => "misurato EBU R128",
                },
                GainOrigin::Unknown => "?",
            };
            match tr.gain.track_peak {
                Some(peak) => format!("{lufs:.1} LUFS · peak {peak:.3} ({origin})"),
                None => format!("{lufs:.1} LUFS ({origin})"),
            }
        }
        None => t.info_not_measured.to_string(),
    };
    push_kv(&mut lines, t.info_field_loudness, &loudness_str);

    if is_playing_this {
        push_kv(&mut lines, t.info_field_gain, &format_gain(view.status));
        let mut dropouts = view.status.underruns.to_string();
        if view.status.output_errors > 0 {
            dropouts.push_str(&format!(" · {} err", view.status.output_errors));
        }
        push_kv(&mut lines, t.info_field_dropouts, &dropouts);
    }

    lines.push(Line::raw(""));
    push_section(&mut lines, t.info_section_credits);
    if view.loading {
        lines.push(Line::styled(
            format!("  ⏳ {}", t.info_loading_details),
            Style::default().fg(Color::Yellow),
        ));
    } else if let Some(err) = view.error {
        lines.push(Line::styled(
            format!("  ({err})"),
            Style::default().fg(Color::DarkGray),
        ));
    } else if let Some(det) = d {
        if det.credits.is_empty() {
            lines.push(Line::styled(
                format!("  {}", t.info_no_extra),
                Style::default().fg(Color::DarkGray),
            ));
        } else {
            for (role, names) in &det.credits {
                push_kv(&mut lines, role, names);
            }
        }
        if let Some(desc) = &det.description {
            lines.push(Line::raw(""));
            push_section(&mut lines, t.info_section_description);
            for raw in desc.lines() {
                lines.push(Line::styled(
                    format!("  {raw}"),
                    Style::default().fg(Color::Gray),
                ));
            }
        }
    } else {
        lines.push(Line::styled(
            format!("  {}", t.info_no_extra),
            Style::default().fg(Color::DarkGray),
        ));
    }

    lines
}

fn push_section(lines: &mut Vec<Line<'static>>, title: &str) {
    lines.push(Line::styled(
        format!("▸ {title}"),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ));
}

fn push_kv(lines: &mut Vec<Line<'static>>, key: &str, value: &str) {
    lines.push(Line::from(vec![
        Span::styled(
            format!("  {key:<15} "),
            Style::default().fg(Color::DarkGray),
        ),
        Span::raw(value.to_string()),
    ]));
}

fn track_location(track_ref: &TrackRef) -> String {
    match track_ref {
        TrackRef::Local(path) => path.display().to_string(),
        TrackRef::YouTube(id) => format!("https://music.youtube.com/watch?v={id}"),
        TrackRef::SoundCloud(url) | TrackRef::Http(url) => url.clone(),
    }
}

fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn draw_help_modal(frame: &mut Frame<'_>, state: &AppState, filter: &str, scroll: usize, t: &Text) {
    let entries = AppState::filtered_help(state.language, filter, state.pane);
    let mut lines: Vec<Line<'_>> = Vec::with_capacity(entries.len() * 2);
    let mut section = None;
    for entry in &entries {
        if section != Some(entry.scope) {
            if section.is_some() {
                lines.push(Line::raw(""));
            }
            section = Some(entry.scope);
            lines.push(Line::styled(
                format!(" {}", entry.scope.label(t).to_uppercase()),
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        lines.push(Line::from(vec![
            Span::styled(
                format!("   {:<17}", entry.keys),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(entry.action),
        ]));
    }
    if lines.is_empty() {
        lines.push(Line::styled(
            format!(" {}", t.help_no_match),
            Style::default().fg(Color::DarkGray),
        ));
    }

    let total = lines.len();
    let height = u16::try_from(total + 4).unwrap_or(u16::MAX).max(12);
    let area = centered_rect(78, height, frame.area());
    let visible = usize::from(area.height.saturating_sub(4));
    let max_scroll = total.saturating_sub(visible);
    state.help_max_scroll.set(max_scroll);
    let scroll = scroll.min(max_scroll);

    let mut footer = vec![Span::raw(" ")];
    if max_scroll > 0 {
        footer.push(Span::styled("↑↓", Style::default().fg(Color::Cyan)));
        footer.push(Span::raw(format!(
            " {} {}/{total} · ",
            t.hint_scroll,
            (scroll + visible).min(total)
        )));
    }
    footer.push(Span::styled("Esc", Style::default().fg(Color::Cyan)));
    footer.push(Span::raw(format!(" {} ", t.hint_close)));

    frame.render_widget(Clear, area);
    let block = modal_block(format!(" {} ", t.modal_help_title)).title_bottom(Line::from(footer));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(1)])
        .split(inner);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                format!(" {}", t.modal_help_filter),
                Style::default().fg(Color::DarkGray),
            ),
            Span::raw(filter),
            Span::styled("█", Style::default().fg(Color::Cyan)),
        ])),
        parts[0],
    );
    let rows: Vec<Line<'_>> = lines.into_iter().skip(scroll).take(visible).collect();
    frame.render_widget(Paragraph::new(rows), parts[1]);
}

fn track_quality_badge(track: &TrackInfo) -> (&'static str, Color) {
    match &track.track_ref {
        TrackRef::Local(path) if is_lossless_local(path) => ("FLAC", Color::Green),
        TrackRef::Local(_) => ("LOC", Color::Green),
        TrackRef::YouTube(_) => ("YTM", Color::Cyan),
        TrackRef::SoundCloud(_) if is_soundcloud_preview(track) => ("SC 30s", Color::Yellow),
        TrackRef::SoundCloud(_) => ("SC", Color::Yellow),
        TrackRef::Http(_) => ("HTTP", Color::DarkGray),
    }
}

fn format_gain(status: &Status) -> String {
    if status.volume == 1.0 && status.gain_db == 0.0 {
        "bit-transparent (0.0 dB)".to_string()
    } else {
        // Avoids printing "-0.0".
        let gain = if status.gain_db == 0.0 {
            0.0
        } else {
            status.gain_db
        };
        format!("{gain:+.1} dB")
    }
}

fn progress_line_styled(
    position: Duration,
    duration: Option<Duration>,
    width: usize,
) -> Line<'static> {
    let width = width.max(4);
    let ratio = match duration {
        Some(total) if !total.is_zero() => {
            (position.as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0)
        }
        _ => 0.0,
    };
    let filled = ((width - 1) as f64 * ratio).round() as usize;
    let remaining = width.saturating_sub(filled + 1);
    Line::from(vec![
        Span::raw(" "),
        Span::styled("━".repeat(filled), Style::default().fg(Color::Cyan)),
        Span::styled("●", Style::default().fg(Color::Cyan)),
        Span::styled("─".repeat(remaining), Style::default().fg(Color::DarkGray)),
    ])
}

fn format_mmss(d: Duration) -> String {
    let secs = d.as_secs();
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn source_badge(kind: SourceKind, t: &Text) -> &'static str {
    match kind {
        SourceKind::Local => t.source_local,
        SourceKind::YouTube => "YT Music",
        SourceKind::SoundCloud => "SoundCloud",
        SourceKind::Http => "HTTP",
    }
}

fn square_rows_for_cols(cols: u16, font_size: (u16, u16)) -> u16 {
    let cell_w = u32::from(font_size.0.max(1));
    let cell_h = u32::from(font_size.1.max(1));
    ((u32::from(cols) * cell_w) / cell_h).max(1) as u16
}

/// Terminal columns taken by `s` (CJK and emoji take two).
fn text_width(s: &str) -> usize {
    Span::raw(s).width()
}

/// Shortens `s` to at most `max_width` terminal columns.
fn truncate_chars(s: &str, max_width: usize) -> String {
    if text_width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    // An emoji may be several characters: only whole ones have a true width.
    let mut out = String::new();
    for grapheme in Span::raw(s).styled_graphemes(Style::default()) {
        let end = out.len();
        out.push_str(grapheme.symbol);
        if text_width(&out) > max_width - 1 {
            out.truncate(end);
            break;
        }
    }
    out.push('…');
    out
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width.saturating_sub(2)).max(10);
    let h = height.min(area.height.saturating_sub(2)).max(5);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::DefaultSearchSource;
    use crate::types::{StreamFormat, TrackRef};

    use super::*;

    fn sample_status() -> Status {
        Status {
            state: PlaybackState::Playing,
            track: Some(TrackInfo {
                track_ref: TrackRef::YouTube("hzRltUL5M3k".into()),
                title: "Change (In the House of Flies)".into(),
                artist: Some("Deftones".into()),
                album: Some("White Pony".into()),
                track_number: Some(11),
                duration: Some(Duration::from_secs(300)),
                cover: None,
                gain: Default::default(),
            }),
            format: Some(StreamFormat {
                codec: "opus".into(),
                sample_rate: 48_000,
                channels: 2,
                bits_per_sample: None,
            }),
            position: Duration::from_secs(90),
            duration: Some(Duration::from_secs(300)),
            volume: 0.85,
            gain_db: -3.2,
            underruns: 0,
            output_errors: 0,
        }
    }

    #[test]
    fn renders_main_layout_and_overlays_without_panicking() {
        for lang in [Language::En, Language::It] {
            let mut state = AppState::new(DefaultSearchSource::YouTubeMusic, lang);
            let st = sample_status();
            let mut meters = MeterState::default();
            meters.update(
                AudioMeters {
                    left_rms: 0.25,
                    right_rms: 0.20,
                    peak: 0.65,
                },
                true,
            );
            let mut covers = CoverProtocols::default();
            state.queue.push(st.track.clone().unwrap());
            state.queue.select(0);

            for (w, h) in [(120, 36), (80, 24), (50, 14)] {
                let backend = TestBackend::new(w, h);
                let mut terminal = Terminal::new(backend).unwrap();
                terminal
                    .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                    .unwrap();

                state.open_search();
                terminal
                    .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                    .unwrap();

                state.open_help();
                terminal
                    .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                    .unwrap();

                state.open_track_info(st.track.clone().unwrap(), 7, true);
                terminal
                    .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                    .unwrap();

                state.overlay = Overlay::None;
            }
        }
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn sample_artist_page() -> crate::catalog::ArtistPage {
        use crate::catalog::{ArtistMoreRef, ArtistPage, ArtistSummary};
        ArtistPage {
            artist: ArtistSummary {
                id: "ytm:UCdeftones".into(),
                name: "Deftones".into(),
                subtitle: Some("3.1M monthly audience".into()),
                cover: None,
            },
            top_songs: vec![sample_status().track.unwrap()],
            albums: vec![AlbumInfo {
                id: "ytm:MPREb_wp".into(),
                title: "White Pony".into(),
                artist: Some("Deftones".into()),
                year: Some(2000),
                cover: None,
                saved: true,
            }],
            singles: Vec::new(),
            more_songs: Some(ArtistMoreRef {
                browse_id: "VLtop".into(),
                params: None,
            }),
            more_albums: None,
            more_singles: None,
        }
    }

    #[test]
    fn renders_search_pills_artist_list_artist_page_and_confirm_dialog() {
        let st = sample_status();
        let meters = MeterState::default();
        let mut covers = CoverProtocols::default();
        let mut state = AppState::new(DefaultSearchSource::YouTubeMusic, Language::En);
        let mut terminal = Terminal::new(TestBackend::new(140, 36)).unwrap();

        state.open_search();
        if let Overlay::Search { mode, .. } = &mut state.overlay {
            *mode = SearchMode::YouTubeMusicArtists;
        }
        terminal
            .draw(|f| draw(f, &state, &st, &meters, &mut covers))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("Artists"),
            "pill row shows the Artists source"
        );
        assert!(text.contains("YouTube Music · Artists"));
        state.overlay = Overlay::None;

        state.show_artists(
            "Artists — deftones",
            crate::tui::state::ArtistListKind::Results,
            vec![sample_artist_page().artist],
        );
        state.pane = Pane::Main;
        terminal
            .draw(|f| draw(f, &state, &st, &meters, &mut covers))
            .unwrap();
        assert!(buffer_text(&terminal).contains("3.1M monthly audience"));

        state.push_view(MainView::artist(sample_artist_page()));
        terminal
            .draw(|f| draw(f, &state, &st, &meters, &mut covers))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("TOP SONGS"));
        assert!(text.contains("Show all"));
        assert!(text.contains("ALBUMS"));
        assert!(text.contains("★ White Pony"));

        state.overlay = Overlay::ConfirmDeletePlaylist {
            id: 1,
            name: "Road Trip".into(),
            track_count: 12,
        };
        terminal
            .draw(|f| draw(f, &state, &st, &meters, &mut covers))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Road Trip"));
        assert!(text.contains("12 tracks"));

        state.overlay = Overlay::None;
        state.show_tracks(
            "♥ Favorites",
            TrackListKind::Favorites,
            vec![crate::tui::state::TrackRow::new(st.track.clone().unwrap())],
        );
        state.cycle_sort();
        state.toggle_offline_only();
        state.set_view_filter("change".into());
        terminal
            .draw(|f| draw(f, &state, &st, &meters, &mut covers))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Title ↑"));
        assert!(text.contains("↓ offline"));
        assert!(text.contains("filter: \"change\""));

        for overlay in [
            Overlay::FilterList {
                query: "deftones".into(),
                previous: String::new(),
            },
            Overlay::RenamePlaylist {
                id: 1,
                name: "Chill".into(),
            },
            Overlay::SaveQueueAsPlaylist {
                name: "Night".into(),
            },
        ] {
            state.overlay = overlay;
            terminal
                .draw(|f| draw(f, &state, &st, &meters, &mut covers))
                .unwrap();
        }
    }

    #[test]
    fn gain_label_honors_exact_bit_transparent() {
        let mut st = sample_status();
        st.volume = 1.0;
        st.gain_db = 0.0;
        assert!(format_gain(&st).contains("bit-transparent"));

        st.volume = 0.99;
        assert!(!format_gain(&st).contains("bit-transparent"));
    }

    #[test]
    fn meter_state_rises_on_signal_and_decays_when_paused() {
        let mut m = MeterState::default();
        m.update(
            AudioMeters {
                left_rms: 0.3,
                right_rms: 0.15,
                peak: 0.7,
            },
            true,
        );
        assert!(m.left > m.right && m.right > 0.0);
        assert!(m.peak_db.is_some());

        let peak_before = m.left;
        for _ in 0..30 {
            m.update(AudioMeters::default(), false);
        }
        assert!(m.left < peak_before);
        assert_eq!(m.left, 0.0);
    }

    #[test]
    fn formats_large_counts_with_commas() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_287_881), "1,287,881");
        assert_eq!(format_count(114_054_786), "114,054,786");
    }

    fn rendered(state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut covers = CoverProtocols::default();
        terminal
            .draw(|f| {
                draw(
                    f,
                    state,
                    &sample_status(),
                    &MeterState::default(),
                    &mut covers,
                )
            })
            .unwrap();
        buffer_text(&terminal)
    }

    #[test]
    fn help_scrolls_to_its_last_row_in_small_windows() {
        let mut state = AppState::new(DefaultSearchSource::YouTubeMusic, Language::En);
        state.open_help();
        assert!(!rendered(&state, 80, 24).contains("Quit"));
        assert!(state.help_max_scroll.get() > 0);
        if let Overlay::Help { scroll, .. } = &mut state.overlay {
            *scroll = usize::MAX;
        }
        assert!(rendered(&state, 80, 24).contains("Quit"));

        state.overlay = Overlay::Help {
            filter: "zzz".into(),
            scroll: 0,
        };
        assert!(rendered(&state, 80, 24).contains("No command matches"));
    }

    #[test]
    fn hints_follow_the_pane_and_empty_views_explain_themselves() {
        let mut state = AppState::new(DefaultSearchSource::YouTubeMusic, Language::En);
        state.music_dir = "~/Songs".into();
        assert!(rendered(&state, 130, 38).contains("n new playlist"));
        state.pane = Pane::Queue;
        state.queue.push(sample_status().track.unwrap());
        for width in [130, 80, 50] {
            assert!(rendered(&state, width, 24).contains("F1 all keys"));
        }
        assert!(rendered(&state, 130, 38).contains("c clear"));
        state.show_tracks("Local", TrackListKind::LocalFiles, Vec::new());
        assert!(rendered(&state, 130, 38).contains("Put files in ~/Songs"));
        assert!(rendered(&state, 130, 38).contains("LUFS"));
        state.show_meters = false;
        assert!(!rendered(&state, 130, 38).contains("LUFS"));
    }

    #[test]
    fn truncation_counts_terminal_columns() {
        assert_eq!(truncate_chars("hello", 5), "hello");
        assert_eq!(truncate_chars("hello", 4), "hel…");
        let korean = truncate_chars("방탄소년단", 6);
        assert_eq!(korean, "방탄…");
        assert!(text_width(&korean) <= 6);
    }

    #[test]
    fn narrow_windows_drop_columns_and_never_overlap_the_header() {
        let mut state = AppState::new(DefaultSearchSource::YouTubeMusic, Language::En);
        state.queue.push(sample_status().track.unwrap());
        let t = i18n::text(Language::En);
        let panes = |state: &AppState, width| {
            let text = rendered(state, width, 24);
            (text.contains(t.pane_library), text.contains(t.pane_queue))
        };
        assert_eq!(panes(&state, 130), (true, true));
        assert_eq!(panes(&state, 60), (true, false));
        state.pane = Pane::Queue;
        assert_eq!(panes(&state, 60), (false, true));
        state.pane = Pane::Main;
        assert_eq!(panes(&state, 40), (false, false));

        state.toast = Some("a very long message that cannot possibly fit in here at all".into());
        for width in [40, 60, 80] {
            let text = rendered(&state, width, 24);
            let header = text.lines().next().unwrap();
            assert!(header.contains("vol "), "{header}");
            assert_eq!(header.contains('…'), width < 80, "{header}");
        }
    }

    #[test]
    fn emoji_never_exceed_the_room_for_a_title() {
        let title = "I ❤️ you ❤️ a very long song title 👨‍👩‍👧 that does not fit in the column at all";
        for width in 0..60 {
            assert!(
                text_width(&truncate_chars(title, width)) <= width,
                "{width}"
            );
        }
        let mut state = AppState::new(DefaultSearchSource::YouTubeMusic, Language::En);
        let mut track = TrackInfo::new(TrackRef::YouTube("a".into()), title);
        track.artist = Some("Some ❤️ one".into());
        track.duration = Some(Duration::from_secs(200));
        state.queue.push(track);
        state.toast = Some(title.repeat(3));
        for width in 20..200 {
            rendered(&state, width, 30);
        }
    }

    #[test]
    fn track_info_scrolls_to_its_last_line() {
        let prose = "The quick brown fox jumps over the lazy dog while international communication \
                     representatives continuously demonstrate extraordinary responsibilities. ";
        let link =
            "Follow the artist here: https://www.example.com/some/really/long/path/index.html\n";
        for text in [prose.repeat(20), link.repeat(15)] {
            for (width, height) in [(80, 24), (120, 36), (160, 45)] {
                let mut state = AppState::new(DefaultSearchSource::YouTubeMusic, Language::En);
                state.open_track_info(TrackInfo::new(TrackRef::YouTube("a".into()), "T"), 0, false);
                if let Overlay::TrackInfo {
                    details,
                    loading,
                    scroll,
                    ..
                } = &mut state.overlay
                {
                    let description = Some(format!("{text}\nTHE-END"));
                    *details = Some(Box::new(TrackDetails {
                        description,
                        ..Default::default()
                    }));
                    *loading = false;
                    *scroll = u16::MAX;
                }
                let screen = rendered(&state, width, height);
                assert!(screen.contains("THE-END"), "{width}x{height}\n{screen}");
            }
        }
    }
}
