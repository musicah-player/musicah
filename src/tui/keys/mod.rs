//! Which key does what. What they do is in [`super::actions`].

pub(super) mod overlay;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::i18n;
use crate::queue::RepeatMode;
use crate::tui::playback::{seek_by, start_track, step_engine_volume, toggle_play};
use crate::tui::state::{AppState, Overlay, Pane};

use super::actions::{
    KeyCtx, activate_selection, change_sort, clear_queue, download_selected, enqueue_selected,
    go_back_or_clear_filter, go_to_album, go_to_artist, move_queue_item, open_filter,
    open_nav_item, open_playlist_picker, open_track_info, remove_selected_playlist_entry,
    remove_selected_queue_item, reorder_playlist_entry, request_delete_playlist,
    request_rename_playlist, request_save_queue, scan_music, shuffle_play_selection,
    switch_language, toggle_favorite_selected, toggle_offline_only, toggle_saved, undo_last,
};
use overlay::handle_overlay_key;

pub(super) fn handle_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        state.should_quit = true;
        return;
    }

    if !matches!(state.overlay, Overlay::None) {
        handle_overlay_key(key, state, ctx);
        return;
    }

    if handle_global_key(key, state, ctx) {
        return;
    }
    handle_list_key(key, state, ctx);
}

/// Pane switching, playback, language, help/search/info. Returns `true` if
/// the key was consumed.
fn handle_global_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) -> bool {
    let t = i18n::text(state.language);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let engine = ctx.engine;
    match key.code {
        KeyCode::Char('q') => state.should_quit = true,
        KeyCode::F(1) | KeyCode::Char('?') => state.open_help(),
        KeyCode::Char('/') => state.open_search(),
        KeyCode::Tab => state.pane = state.pane.next(),
        KeyCode::BackTab => state.pane = state.pane.prev(),
        KeyCode::Char('1') => state.pane = Pane::Library,
        KeyCode::Char('2') => state.pane = Pane::Main,
        KeyCode::Char('3') => state.pane = Pane::Queue,
        // The Library sections, in sidebar order.
        KeyCode::Char(c @ '4'..='9') => {
            let index = c as usize - '4' as usize;
            if let Some(item) = state.nav_items.get(index).cloned() {
                open_nav_item(state, ctx, item);
            }
        }
        KeyCode::Char('L') => switch_language(state, ctx),
        KeyCode::Char('i') => open_track_info(state, ctx),

        KeyCode::Char(' ') | KeyCode::Char('p') => {
            toggle_play(engine, ctx.library, ctx.worker, state, ctx.play_ctrl);
        }
        KeyCode::Left => seek_by(engine, if shift { -30 } else { -5 }),
        KeyCode::Right => seek_by(engine, if shift { 30 } else { 5 }),
        KeyCode::Char('+') | KeyCode::Char('=') => step_engine_volume(engine, 5),
        KeyCode::Char('-') => step_engine_volume(engine, -5),
        KeyCode::Char('N') => {
            if let Some(next) = state.queue.next_manual().cloned() {
                start_track(ctx.library, ctx.worker, state, ctx.play_ctrl, next);
            }
        }
        KeyCode::Char('P') => {
            if let Some(prev) = state.queue.prev().cloned() {
                start_track(ctx.library, ctx.worker, state, ctx.play_ctrl, prev);
            }
        }
        KeyCode::Char('r') => {
            let mode_str = match state.queue.cycle_repeat() {
                RepeatMode::Off => t.repeat_off,
                RepeatMode::All => t.repeat_all,
                RepeatMode::One => t.repeat_one,
            };
            state.set_toast(format!("{}: {mode_str}", t.toast_repeat));
        }
        KeyCode::Char('z') => {
            let next = !state.queue.shuffle();
            state.queue.set_shuffle(next);
            state.queue_selected = state.queue.current_index().unwrap_or(0);
            let label = if next { t.on } else { t.off };
            state.set_toast(format!("{}: {label}", t.toast_shuffle));
        }
        KeyCode::Char('M') => {
            state.show_meters = !state.show_meters;
            let label = if state.show_meters { t.on } else { t.off };
            state.set_toast(format!("{}: {label}", t.toast_meters));
        }
        _ => return false,
    }
    true
}

/// Navigation inside panes and actions on the selected track / list / queue.
fn handle_list_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let library = ctx.library;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('d') if ctrl => state.move_selection(10),
        KeyCode::Char('u') if ctrl => state.move_selection(-10),
        KeyCode::Char('u') => undo_last(state, library),
        KeyCode::PageDown => state.move_selection(10),
        KeyCode::PageUp => state.move_selection(-10),
        KeyCode::Char('j') | KeyCode::Down => state.move_selection(1),
        KeyCode::Char('k') | KeyCode::Up => state.move_selection(-1),
        KeyCode::Char('g') => state.jump_top(),
        KeyCode::Char('G') => state.jump_bottom(),
        KeyCode::Backspace | KeyCode::Esc => go_back_or_clear_filter(state, library),
        KeyCode::Enter => activate_selection(state, ctx),
        KeyCode::Char('Z') => shuffle_play_selection(state, ctx),

        // Sorting & filtering
        KeyCode::Char('o') => change_sort(state, AppState::cycle_sort),
        KeyCode::Char('O') => change_sort(state, AppState::invert_sort),
        KeyCode::Char('f') => open_filter(state),
        KeyCode::Char('F') => toggle_offline_only(state),

        KeyCode::Char('s') => toggle_favorite_selected(state, library),
        KeyCode::Char('D') => download_selected(state, ctx),
        KeyCode::Char('b') => toggle_saved(state, library),
        KeyCode::Char(c @ ('a' | 'A')) if state.pane == Pane::Main => {
            enqueue_selected(state, ctx, c == 'A')
        }
        KeyCode::Char('v') => go_to_artist(state, ctx),
        KeyCode::Char('V') => go_to_album(state, ctx),
        KeyCode::Char('m') => open_playlist_picker(state, library),
        KeyCode::Char('n') => {
            state.overlay = Overlay::NewPlaylist {
                name: String::new(),
                add_track: None,
            };
        }
        KeyCode::Char('e') => request_rename_playlist(state),
        KeyCode::Char('I') => {
            state.overlay = Overlay::ImportPlaylist {
                path: String::new(),
            };
        }
        KeyCode::Char('R') => scan_music(state, ctx),
        KeyCode::Char('d') | KeyCode::Delete => match state.pane {
            Pane::Library => request_delete_playlist(state),
            Pane::Main => remove_selected_playlist_entry(state, library),
            Pane::Queue => remove_selected_queue_item(state),
        },
        KeyCode::Char('x') if state.pane == Pane::Queue => {
            remove_selected_queue_item(state);
        }
        KeyCode::Char('c') if state.pane == Pane::Queue => {
            clear_queue(state);
        }
        KeyCode::Char('w') if state.pane == Pane::Queue => request_save_queue(state),
        KeyCode::Char('J') if state.pane == Pane::Queue => move_queue_item(state, 1),
        KeyCode::Char('K') if state.pane == Pane::Queue => move_queue_item(state, -1),
        KeyCode::Char('J') if state.pane == Pane::Main => {
            reorder_playlist_entry(state, library, 1);
        }
        KeyCode::Char('K') if state.pane == Pane::Main => {
            reorder_playlist_entry(state, library, -1);
        }
        _ => {}
    }
}

/// `false` for Ctrl+letter, which is no text. AltGr is Ctrl+Alt on Windows.
fn types_text(key: KeyEvent) -> bool {
    !matches!(key.code, KeyCode::Char(_))
        || !key.modifiers.contains(KeyModifiers::CONTROL)
        || key.modifiers.contains(KeyModifiers::ALT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_combinations_are_not_text() {
        let press = |modifiers| types_text(KeyEvent::new(KeyCode::Char('u'), modifiers));
        assert!(press(KeyModifiers::NONE));
        assert!(press(KeyModifiers::SHIFT));
        assert!(!press(KeyModifiers::CONTROL));
        assert!(
            press(KeyModifiers::CONTROL | KeyModifiers::ALT),
            "AltGr on Windows"
        );
    }
}
