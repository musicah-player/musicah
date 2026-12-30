//! The first and the last line: what is playing, and the keys that help here.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::engine::Status;
use crate::i18n::Text;
use crate::keymap::Action;
use crate::queue::RepeatMode;
use crate::tui::state::{AppState, NavItem, Pane, TrackListKind};

use super::rows::DOWNLOADED_SYMBOL;
use super::style::{ACCENT, ALERT, MUTED, NOTICE, PLAYING, bold};
use super::text::{text_width, truncate_chars};

/// Narrowest window whose header also shows the audio format.
const HEADER_FORMAT_MIN: u16 = 100;

/// The few keys that matter for the focused pane, on the last row. Hints that
/// do not fit are left out; the way to the full help always stays.
pub(super) fn draw_hints(frame: &mut Frame<'_>, area: Rect, state: &AppState, t: &Text) {
    let hints = contextual_hints(state, t);
    let hint_width = |(key, label): &Hint| text_width(key) + 1 + text_width(label);
    let help = ("F1".to_owned(), t.hint_menu);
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

    let dim = Style::default().fg(MUTED);
    let mut spans = vec![Span::raw(" ")];
    for (i, (key, label)) in shown.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", dim));
        }
        spans.push(Span::styled(key, ACCENT));
        spans.push(Span::styled(format!(" {label}"), dim));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The key of an action and what it does here.
type Hint = (String, &'static str);

fn contextual_hints(state: &AppState, t: &Text) -> Vec<Hint> {
    let mut hints = Vec::new();
    // Without a key there is nothing to suggest.
    let mut hint = |action, label| {
        if let Some(key) = state.keymap.label(action, t) {
            hints.push((key, label));
        }
    };
    match state.pane {
        Pane::Library => {
            hint(Action::Open, t.hint_open);
            hint(Action::Search, t.hint_search);
            hint(Action::OpenSection, t.hint_sections);
            hint(Action::NewPlaylist, t.hint_new_playlist);
            if matches!(state.selected_nav(), Some(NavItem::Playlist(_))) {
                hint(Action::RenamePlaylist, t.hint_rename);
                hint(Action::Remove, t.hint_delete);
            }
        }
        Pane::Main => {
            let on_track = state.selected_track().is_some();
            let on_album = state.highlighted_album().is_some();
            if on_track {
                hint(Action::Open, t.hint_play);
                hint(Action::Enqueue, t.hint_queue);
                hint(Action::Favorite, t.hint_favorite);
                hint(Action::AddToPlaylist, t.hint_playlist);
                if state.current_playlist_id().is_some() {
                    hint(Action::Remove, t.hint_remove);
                } else if matches!(state.track_list_kind(), Some(TrackListKind::Album(_))) {
                    hint(Action::SaveAlbum, t.hint_save_album);
                }
            } else if on_album {
                hint(Action::Open, t.hint_open);
                hint(Action::Enqueue, t.hint_queue);
                hint(Action::SaveAlbum, t.hint_save_album);
            } else if !state.main_view.is_empty() {
                hint(Action::Open, t.hint_open);
            }
            if state.can_go_back() {
                hint(Action::Back, t.hint_back);
            }
            hint(Action::Search, t.hint_search);
            let queue_back = state.lyrics_replace_queue();
            hint(
                Action::Lyrics,
                if queue_back {
                    t.hint_show_queue
                } else {
                    t.hint_lyrics
                },
            );
        }
        Pane::Queue if state.lyrics.full => {
            hint(Action::PlayPause, t.hint_pause);
            hint(Action::Next, t.hint_next);
            hint(Action::FullLyrics, t.hint_close);
        }
        Pane::Queue if state.queue_hidden() => {
            if state.compact {
                hint(Action::Compact, t.hint_everything);
            }
            hint(Action::Lyrics, t.hint_show_queue);
            hint(Action::PlayPause, t.hint_pause);
            hint(Action::Next, t.hint_next);
        }
        Pane::Queue => {
            if state.compact {
                hint(Action::Compact, t.hint_everything);
            }
            if !state.queue.is_empty() {
                hint(Action::Open, t.hint_play);
                hint(Action::Remove, t.hint_remove);
                hint(Action::MoveUp, t.hint_move_up);
                hint(Action::SaveQueue, t.hint_save);
                hint(Action::ClearQueue, t.hint_clear);
            }
            if !state.undo.is_empty() {
                hint(Action::Undo, t.hint_undo);
            }
            hint(Action::Search, t.hint_search);
        }
    }
    hints
}

pub(super) fn draw_header(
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
            Style::default().fg(MUTED),
        );
        if show_help_key {
            push(format!(" · {}", t.f1_menu), bold(ACCENT));
        }
    }
    if let Some((done, total)) = state.download_progress() {
        push(
            format!("   {DOWNLOADED_SYMBOL} {done}/{total}"),
            bold(PLAYING),
        );
    }
    if let Some(toast) = &state.toast {
        let style = if state.toast_is_alert {
            Style::default().fg(ALERT)
        } else {
            bold(NOTICE)
        };
        push(format!("   {toast}"), style);
    }

    let [left, volume] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(u16::try_from(right_w).unwrap_or(area.width)),
    ])
    .areas(area);
    frame.render_widget(Paragraph::new(Line::from(spans)), left);
    frame.render_widget(Paragraph::new(Line::styled(right, MUTED)), volume);
}
