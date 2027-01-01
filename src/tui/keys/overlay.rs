//! Keys while a window is open.

use std::mem;

use crossterm::event::{KeyCode, KeyEvent};

use crate::i18n;
use crate::library::Library;
use crate::tools;
use crate::tui::state::{AppState, Overlay, UpdateStep};
use crate::types::TrackInfo;

use super::help::handle_help_key;
use super::types_text;
use crate::tui::actions::{
    KeyCtx, add_to_playlist, close_import_report, confirm_delete_playlist, confirm_rename_playlist,
    confirm_save_queue_as_playlist, create_playlist, import_chosen_songs, import_playlist,
    run_search,
};

pub(super) fn handle_overlay_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let library = ctx.library;
    if matches!(state.overlay, Overlay::Help(_)) {
        // There Ctrl+letter counts, to choose it.
        return handle_help_key(key, state, ctx);
    }
    if !types_text(key) {
        return;
    }
    let max_scroll = state.window_max_scroll.get();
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
        | Overlay::ImportPlaylist { from: text } => match key.code {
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
            KeyCode::Char('j') | KeyCode::Down => *scroll = (*scroll + 1).min(max_scroll),
            KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char('d') => *scroll = (*scroll + 6).min(max_scroll),
            KeyCode::PageUp | KeyCode::Char('u') => *scroll = scroll.saturating_sub(6),
            KeyCode::Char('g') => *scroll = 0,
            _ => {}
        },
        Overlay::ChooseSongs(choice) => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Enter if choice.any_chosen() => {
                choice.confirmed = true;
                if !choice.reading {
                    import_chosen_songs(state, library);
                }
            }
            KeyCode::Char(' ') => choice.toggle(),
            KeyCode::Char('a') => choice.toggle_all(),
            KeyCode::Char('j') | KeyCode::Down => choice.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => choice.move_by(-1),
            KeyCode::PageDown => choice.move_by(10),
            KeyCode::PageUp => choice.move_by(-10),
            KeyCode::Home | KeyCode::Char('g') => choice.selected = 0,
            KeyCode::End | KeyCode::Char('G') => choice.move_by(isize::MAX),
            _ => {}
        },
        // It opens by itself: a key pressed for something else must not close it.
        Overlay::ImportReport {
            playlist_id,
            scroll,
            ..
        } => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                let id = *playlist_id;
                state.overlay = Overlay::None;
                close_import_report(state, library, id);
            }
            KeyCode::Char('j') | KeyCode::Down => *scroll = (*scroll + 1).min(max_scroll),
            KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::PageDown => *scroll = (*scroll + 6).min(max_scroll),
            KeyCode::PageUp => *scroll = scroll.saturating_sub(6),
            _ => {}
        },
        // They open by themselves: a key pressed for something else is not for
        // them.
        Overlay::News { opened, .. } if !opened.takes_keys() => {}
        Overlay::Update(_) => handle_update_key(key, state),
        Overlay::News { scroll, .. } => match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => state.overlay = Overlay::None,
            KeyCode::Char('j') | KeyCode::Down => *scroll = (*scroll + 1).min(max_scroll),
            KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::PageDown => *scroll = (*scroll + 6).min(max_scroll),
            KeyCode::PageUp => *scroll = scroll.saturating_sub(6),
            _ => {}
        },
        Overlay::Help(_) => {}
    }
}

fn handle_update_key(key: KeyEvent, state: &mut AppState) {
    let Overlay::Update(window) = &mut state.overlay else {
        return;
    };
    if !window.opened.takes_keys() {
        return;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => close_update(state),
        KeyCode::Enter if window.asks() && window.later => close_update(state),
        KeyCode::Enter if window.asks() => {
            window.step = UpdateStep::Working(0);
            tools::update_in_background(env!("CARGO_PKG_REPOSITORY"));
        }
        KeyCode::Left | KeyCode::Char('h') => window.later = false,
        KeyCode::Right | KeyCode::Char('l') => window.later = true,
        KeyCode::Tab | KeyCode::BackTab => window.later = !window.later,
        _ => {}
    }
}

/// An update that is going on ends in the background.
fn close_update(state: &mut AppState) {
    if let Overlay::Update(window) = mem::take(&mut state.overlay)
        && matches!(window.step, UpdateStep::Ready(_))
    {
        state.set_toast(i18n::text(state.language).toast_updated);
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
        Overlay::ImportPlaylist { from } if !from.trim().is_empty() => {
            import_playlist(state, ctx, from.trim());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SearchSource;
    use crate::i18n::Language;
    use crate::tui::state::{Opened, UpdateWindow};

    #[test]
    fn a_new_version_is_installed_only_when_the_user_says_so() {
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let press = |state: &mut AppState, code: KeyCode| {
            handle_update_key(KeyEvent::from(code), state);
            match &state.overlay {
                Overlay::Update(window) => Some(window.step.clone()),
                _ => None,
            }
        };
        let mut window = UpdateWindow::new("9.9.9".into());
        state.overlay = Overlay::Update(window.clone());
        // Meant for the list that was there.
        assert_eq!(press(&mut state, KeyCode::Enter), Some(UpdateStep::Offer));

        window.opened = Opened::a_while_ago();
        state.overlay = Overlay::Update(window.clone());
        assert_eq!(press(&mut state, KeyCode::Right), Some(UpdateStep::Offer));
        assert_eq!(press(&mut state, KeyCode::Enter), None);

        state.overlay = Overlay::Update(window);
        let working = Some(UpdateStep::Working(0));
        assert_eq!(press(&mut state, KeyCode::Enter), working);
        // Once is enough.
        assert_eq!(press(&mut state, KeyCode::Right), working);
        assert_eq!(press(&mut state, KeyCode::Enter), working);
        assert_eq!(press(&mut state, KeyCode::Esc), None);
    }
}
