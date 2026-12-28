//! Keys while a window is open.

use std::mem;

use crossterm::event::{KeyCode, KeyEvent};

use crate::i18n;
use crate::library::Library;
use crate::tui::state::{AppState, Overlay};
use crate::types::TrackInfo;

use super::types_text;
use crate::tui::actions::{
    KeyCtx, add_to_playlist, confirm_delete_playlist, confirm_rename_playlist,
    confirm_save_queue_as_playlist, create_playlist, import_playlist, run_search,
};

pub(super) fn handle_overlay_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let library = ctx.library;
    if !types_text(key) {
        return;
    }
    let info_max_scroll = state.track_info_max_scroll.get();
    match &mut state.overlay {
        Overlay::None => {}
        Overlay::ConfirmDeletePlaylist { .. } => {
            handle_confirm_delete_key(key, state, library);
        }
        Overlay::Search {
            query,
            mode,
            history_pos,
        } => match key.code {
            KeyCode::Esc => {
                state.overlay = Overlay::None;
            }
            KeyCode::Tab => *mode = mode.next(),
            KeyCode::BackTab => *mode = mode.prev(),
            KeyCode::Up => state.browse_search_history(true),
            KeyCode::Down => state.browse_search_history(false),
            KeyCode::Backspace => {
                query.pop();
                *history_pos = None;
            }
            KeyCode::Char(c) => {
                query.push(c);
                *history_pos = None;
            }
            KeyCode::Enter => {
                let q = query.trim().to_string();
                let selected_mode = *mode;
                state.overlay = Overlay::None;
                state.remember_search(&q);
                if !q.is_empty() {
                    run_search(state, ctx, q, selected_mode);
                }
            }
            _ => {}
        },
        Overlay::NewPlaylist { name: text, .. }
        | Overlay::RenamePlaylist { name: text, .. }
        | Overlay::SaveQueueAsPlaylist { name: text }
        | Overlay::ImportPlaylist { path: text } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Char(c) => text.push(c),
            KeyCode::Enter => submit_text(state, ctx),
            _ => {}
        },
        Overlay::FilterList { query, previous } => match key.code {
            KeyCode::Esc => {
                let prev = previous.clone();
                state.overlay = Overlay::None;
                state.set_view_filter(prev);
            }
            KeyCode::Enter => {
                let q = query.trim().to_string();
                state.overlay = Overlay::None;
                state.set_view_filter(q);
            }
            KeyCode::Backspace => {
                query.pop();
                let q = query.clone();
                state.set_view_filter(q);
            }
            KeyCode::Char(c) => {
                query.push(c);
                let q = query.clone();
                state.set_view_filter(q);
            }
            _ => {}
        },
        Overlay::AddToPlaylist {
            track,
            selected,
            existing_playlists,
        } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            // The last row creates a new playlist.
            KeyCode::Char('j') | KeyCode::Down => {
                *selected = (*selected + 1).min(state.playlists.len());
            }
            KeyCode::Char('n') => state.overlay = new_playlist_for(track),
            KeyCode::Char('k') | KeyCode::Up => {
                *selected = selected.saturating_sub(1);
            }
            KeyCode::Enter => match state.playlists.get(*selected).cloned() {
                Some(playlist) => {
                    let again = existing_playlists.contains(&playlist.id);
                    let track = track.clone();
                    state.overlay = Overlay::None;
                    add_to_playlist(state, library, &playlist, &track, again);
                }
                None => state.overlay = new_playlist_for(track),
            },
            _ => {}
        },
        Overlay::TrackInfo { scroll, .. } => match key.code {
            KeyCode::Esc | KeyCode::Char('i') | KeyCode::Char('q') => {
                state.overlay = Overlay::None;
            }
            KeyCode::Char('j') | KeyCode::Down => *scroll = (*scroll + 1).min(info_max_scroll),
            KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char('d') => *scroll = (*scroll + 6).min(info_max_scroll),
            KeyCode::PageUp | KeyCode::Char('u') => *scroll = scroll.saturating_sub(6),
            KeyCode::Char('g') => *scroll = 0,
            _ => {}
        },
        Overlay::Help { filter, scroll } => {
            let max = state.help_max_scroll.get();
            match key.code {
                KeyCode::Esc | KeyCode::F(1) => state.overlay = Overlay::None,
                KeyCode::Down => *scroll = (*scroll + 1).min(max),
                KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown => *scroll = (*scroll + 10).min(max),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::Home => *scroll = 0,
                KeyCode::End => *scroll = max,
                KeyCode::Backspace => {
                    filter.pop();
                    *scroll = 0;
                }
                KeyCode::Char(c) => {
                    filter.push(c);
                    *scroll = 0;
                }
                _ => {}
            }
        }
    }
}

fn new_playlist_for(track: &TrackInfo) -> Overlay {
    Overlay::NewPlaylist {
        name: String::new(),
        add_track: Some(Box::new(track.clone())),
    }
}

/// Enter in a window that asks for one line of text. Blank changes nothing.
fn submit_text(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let library = ctx.library;
    match mem::take(&mut state.overlay) {
        Overlay::NewPlaylist { name, add_track } if !name.trim().is_empty() => {
            create_playlist(state, library, name.trim(), add_track.as_deref());
        }
        Overlay::RenamePlaylist { id, name } if !name.trim().is_empty() => {
            confirm_rename_playlist(state, library, id, name.trim());
        }
        Overlay::SaveQueueAsPlaylist { name } if !name.trim().is_empty() => {
            confirm_save_queue_as_playlist(state, library, name.trim());
        }
        Overlay::ImportPlaylist { path } if !path.trim().is_empty() => {
            import_playlist(state, ctx, path.trim());
        }
        _ => {}
    }
}

/// Keys inside the delete-playlist confirmation: `y`/`Enter` delete,
/// `n`/`Esc`/`q` cancel; anything else is ignored (the dialog stays open).
pub(in crate::tui) fn handle_confirm_delete_key(
    key: KeyEvent,
    state: &mut AppState,
    library: &Library,
) {
    let Overlay::ConfirmDeletePlaylist { id, name, .. } = &state.overlay else {
        return;
    };
    let (id, name) = (*id, name.clone());
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
            state.overlay = Overlay::None;
            confirm_delete_playlist(state, library, id, &name);
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') | KeyCode::Esc => {
            state.overlay = Overlay::None;
            let t = i18n::text(state.language);
            state.set_toast(t.toast_delete_cancelled);
        }
        _ => {}
    }
}
