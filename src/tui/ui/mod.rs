//! Drawing of the interface.
//!
//! Only the 16 colors of the terminal are used, on its own background, so the
//! interface follows the theme of the user.

mod cover;
mod header;
mod main_list;
mod meters;
mod modals;
mod now_playing;
mod queue;
mod rows;
mod sidebar;
mod text;
mod track_info;

pub use cover::CoverProtocols;
pub use meters::MeterState;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::engine::Status;
use crate::i18n::{self, Text};
use crate::tui::state::{AppState, Overlay, Pane};

use header::{draw_header, draw_hints};
use main_list::draw_center_pane;
use modals::{
    draw_confirm_delete_modal, draw_help_modal, draw_input_modal, draw_playlist_picker,
    draw_search_modal,
};
use queue::{draw_queue_pane, draw_right_column};
use sidebar::draw_library_pane;
use text::{text_width, truncate_chars};
use track_info::{TrackInfoModalView, draw_track_info_modal};

/// Narrowest windows that fit three and two columns.
const THREE_COLUMNS_MIN: u16 = 76;
const TWO_COLUMNS_MIN: u16 = 50;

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

#[cfg(test)]
mod tests;
