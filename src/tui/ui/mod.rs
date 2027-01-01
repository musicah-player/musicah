//! Drawing of the interface.
//!
//! Only the 16 colors of the terminal are used, on its own background, so the
//! interface follows the theme of the user.

mod choose;
mod cover;
mod header;
mod help;
mod lyrics;
mod main_list;
mod meters;
mod modals;
mod now_playing;
mod page;
mod queue;
mod rows;
mod sidebar;
mod style;
mod text;
mod track_info;

pub use cover::CoverProtocols;
pub use lyrics::lyrics_position;
pub use meters::MeterState;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::engine::Status;
use crate::i18n::{self, Text};
use crate::tui::state::{AppState, LyricsScroll, Overlay, Pane, PanesShown};

use choose::draw_song_choice;
use header::{draw_header, draw_hints};
use help::draw_help;
use lyrics::draw_full;
use main_list::draw_center_pane;
use modals::{
    draw_confirm_delete_modal, draw_import_report, draw_input_modal, draw_playlist_picker,
    draw_search_modal,
};
use page::{draw_news, draw_update};
use queue::{draw_compact, draw_right_column};
use sidebar::draw_library_pane;
use style::{ACCENT, MUTED, bold};
use text::{text_width, truncate_chars};
use track_info::{TrackInfoModalView, draw_track_info_modal};

/// Narrowest windows that fit three and two columns.
const THREE_COLUMNS_MIN: u16 = 76;
const TWO_COLUMNS_MIN: u16 = 50;
/// In shorter windows the lyrics go above the cover, not next to it.
const FULL_LYRICS_MIN_ROWS: u16 = 16;

/// Draws the entire TUI frame.
pub fn draw(
    frame: &mut Frame<'_>,
    state: &AppState,
    status: &Status,
    meters: &MeterState,
    covers: &mut CoverProtocols,
) {
    let t = i18n::text(state.language);
    match &state.overlay {
        Overlay::News { opened, scroll } => {
            let max_scroll = draw_news(frame, state, *opened, *scroll, t);
            return state.window_max_scroll.set(max_scroll);
        }
        Overlay::Update(window) => return draw_update(frame, state, window, t),
        _ => {}
    }
    // Very short windows keep every row for the lists.
    let hint_rows = u16::from(frame.area().height >= 16);

    let [header, divider, body, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(10),
        Constraint::Length(hint_rows),
    ])
    .areas(frame.area());

    if hint_rows > 0 && !state.modal_open() {
        draw_hints(frame, hints, state, t);
    }
    draw_header(frame, header, state, status, hint_rows == 0, t);
    draw_hrule(frame, divider);

    draw_body(frame, body, state, status, meters, covers, t);

    match &state.overlay {
        Overlay::None => {}
        Overlay::Search { query, mode, .. } => {
            draw_search_modal(frame, query, *mode, t);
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
        Overlay::ImportPlaylist { from } => {
            draw_input_modal(
                frame,
                t.modal_import_title,
                t.modal_import_prompt,
                from,
                t.modal_import_hint,
            );
        }
        Overlay::ChooseSongs(choice) => draw_song_choice(frame, choice, t),
        Overlay::ImportReport {
            name,
            report,
            scroll,
            ..
        } => {
            let max_scroll = draw_import_report(frame, name, report, *scroll, t);
            state.window_max_scroll.set(max_scroll);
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
                    t,
                },
                covers,
            );
            state.window_max_scroll.set(max_scroll);
        }
        Overlay::Help(window) => draw_help(frame, state, window, t),
        // Drawn in place of everything else.
        Overlay::News { .. } | Overlay::Update(_) => {}
        Overlay::ConfirmDeletePlaylist {
            name, track_count, ..
        } => draw_confirm_delete_modal(frame, name, *track_count, t),
    }
}

/// Three columns when there is room; narrower windows keep the list next to
/// one side pane (the queue only while focused, or for the lyrics), or just the
/// focused pane.
/// The queue alone always comes with its cover.
fn draw_body(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status: &Status,
    meters: &MeterState,
    covers: &mut CoverProtocols,
    t: &Text,
) {
    let panes = match area.width {
        THREE_COLUMNS_MIN.. => PanesShown::Three,
        TWO_COLUMNS_MIN.. => PanesShown::Two,
        _ => PanesShown::One,
    };
    state.panes_shown.set(panes);
    // Lyrics that are not drawn do not move.
    let scroll = state.lyrics.scroll.get();
    state.lyrics.scroll.set(LyricsScroll {
        moving: false,
        ..scroll
    });
    let queue_alone = state.compact || state.lyrics.full || panes == PanesShown::One;
    let queue_beside =
        state.pane == Pane::Queue || state.pane == Pane::Main && state.lyrics_replace_queue();
    if state.lyrics.full && panes == PanesShown::Three && area.height >= FULL_LYRICS_MIN_ROWS {
        draw_full(frame, area, state, (status, meters), covers, t);
    } else if queue_alone && state.pane == Pane::Queue {
        draw_compact(frame, area, state, status, covers, t);
    } else if panes == PanesShown::Three {
        let [library, rule, center, other_rule, right] = Layout::horizontal([
            // Wide enough for the longest section name.
            Constraint::Length((area.width / 5).max(18)),
            Constraint::Length(1),
            Constraint::Min(20),
            Constraint::Length(1),
            Constraint::Percentage(24),
        ])
        .areas(area);
        draw_library_pane(frame, library, state, t);
        draw_vrule(frame, rule);
        draw_center_pane(frame, center, state, status, meters, t);
        draw_vrule(frame, other_rule);
        draw_right_column(frame, right, state, status, covers, t);
    } else if panes == PanesShown::Two && queue_beside {
        let [center, rule, queue] = Layout::horizontal([
            Constraint::Min(20),
            Constraint::Length(1),
            Constraint::Percentage(45),
        ])
        .areas(area);
        draw_center_pane(frame, center, state, status, meters, t);
        draw_vrule(frame, rule);
        draw_right_column(frame, queue, state, status, covers, t);
    } else if panes == PanesShown::Two {
        let [library, rule, center] = Layout::horizontal([
            Constraint::Length(20),
            Constraint::Length(1),
            Constraint::Min(20),
        ])
        .areas(area);
        draw_library_pane(frame, library, state, t);
        draw_vrule(frame, rule);
        draw_center_pane(frame, center, state, status, meters, t);
    } else {
        match state.pane {
            Pane::Library => draw_library_pane(frame, area, state, t),
            _ => draw_center_pane(frame, area, state, status, meters, t),
        }
    }
}

fn draw_hrule(frame: &mut Frame<'_>, area: Rect) {
    frame.render_widget(Block::new().borders(Borders::TOP).border_style(MUTED), area);
}

fn draw_vrule(frame: &mut Frame<'_>, area: Rect) {
    frame.render_widget(
        Block::new().borders(Borders::LEFT).border_style(MUTED),
        area,
    );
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
        bold(ACCENT)
    } else {
        Style::default().fg(MUTED)
    };
    let line = Line::from(vec![
        Span::raw(" "),
        Span::styled(left_text, title_style),
        Span::raw(" ".repeat(gap)),
        Span::styled(right.to_string(), MUTED),
        Span::raw(" "),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

#[cfg(test)]
mod tests;
