//! Which key does what. What they do is in [`super::actions`].

mod help;
pub(super) mod overlay;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keymap::{Action, Key};
use crate::library::Library;
use crate::queue::RepeatMode;
use crate::tui::state::{AppState, LyricsText, Overlay, Pane};

use super::actions::{
    KeyCtx, activate_selection, change_sort, clear_queue, download_selected, enqueue_selected,
    go_back_or_clear_filter, go_to_album, go_to_artist, move_queue_item, open_filter,
    open_nav_item, open_playlist_picker, open_search, open_track_info,
    remove_selected_playlist_entry, remove_selected_queue_item, reorder_playlist_entry,
    request_delete_playlist, request_rename_playlist, request_save_queue, scan_music,
    shuffle_play_selection, switch_language, toggle_favorite_selected, toggle_offline_only,
    toggle_saved, undo_last,
};
use overlay::handle_overlay_key;

pub(super) fn handle_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        state.should_quit = true;
        return;
    }
    if state.modal_open() {
        handle_overlay_key(key, state, ctx);
    } else if let Some(action) = state.keymap.action(Key::from_event(key)) {
        perform(action, key.code, state, ctx);
    }
    // Elsewhere there would be nothing left to see.
    state.compact &= state.pane == Pane::Queue;
    state.lyrics.full &= state.pane == Pane::Queue;
}

/// `key` tells apart the keys of the actions that have one for each choice.
fn perform(action: Action, key: KeyCode, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let engine = ctx.engine;
    let library = ctx.library;
    if state.queue_hidden() {
        // The only track in sight is the one that is playing.
        state.queue_selected = state.queue.current_index().unwrap_or(0);
        // The first key brings the queue back. Only moving is safe on the way.
        if uses_queue(action) && !(state.uncover_queue() && moves_selection(action)) {
            return;
        }
    } else if uses_queue(action) {
        state.lyrics.over_queue = false;
    }
    match action {
        Action::PlayPause => ctx.toggle_play(state),
        Action::Next => ctx.play_next(state),
        Action::Previous => ctx.play_previous(state),
        Action::Forward => engine.seek_by(5),
        Action::Rewind => engine.seek_by(-5),
        Action::ForwardMore => engine.seek_by(30),
        Action::RewindMore => engine.seek_by(-30),
        Action::VolumeUp => engine.step_volume(5),
        Action::VolumeDown => engine.step_volume(-5),
        Action::Repeat => cycle_repeat(state),
        Action::Shuffle => toggle_shuffle(state),

        Action::Open => {
            activate_selection(state, ctx);
            state.lyrics.over_queue = state.pane == Pane::Queue && state.settings.lyrics;
        }
        Action::Enqueue | Action::PlayNext if state.pane == Pane::Main => {
            enqueue_selected(state, ctx, action == Action::PlayNext);
        }
        Action::Enqueue | Action::PlayNext => {}
        Action::Favorite => toggle_favorite_selected(state, library),
        Action::AddToPlaylist => open_playlist_picker(state, library),
        Action::GoToArtist => go_to_artist(state, ctx),
        Action::GoToAlbum => go_to_album(state, ctx),
        Action::Info => open_track_info(state, ctx),
        Action::Download => download_selected(state, ctx),

        Action::ShuffleList => shuffle_play_selection(state, ctx),
        Action::SaveAlbum => toggle_saved(state, library),
        Action::Filter => open_filter(state),
        Action::DownloadedOnly => toggle_offline_only(state),
        Action::Sort => change_sort(state, AppState::cycle_sort),
        Action::InvertSort => change_sort(state, AppState::invert_sort),
        Action::Back if state.lyrics.full => state.close_full_lyrics(),
        Action::Back => go_back_or_clear_filter(state, library),

        Action::Remove => match state.pane {
            Pane::Library => request_delete_playlist(state),
            Pane::Main => remove_selected_playlist_entry(state, library),
            Pane::Queue => remove_selected_queue_item(state),
        },
        Action::MoveDown => move_track(state, library, 1),
        Action::MoveUp => move_track(state, library, -1),
        Action::SaveQueue if state.pane == Pane::Queue => request_save_queue(state),
        Action::ClearQueue if state.pane == Pane::Queue => clear_queue(state),
        Action::SaveQueue | Action::ClearQueue => {}
        Action::Undo => undo_last(state, library),
        Action::NewPlaylist => {
            state.overlay = Overlay::NewPlaylist {
                name: String::new(),
                add_track: None,
            };
        }
        Action::RenamePlaylist => request_rename_playlist(state),
        Action::ImportPlaylist => {
            state.overlay = Overlay::ImportPlaylist {
                path: String::new(),
            };
        }

        Action::Search => open_search(state, ctx),
        Action::SwitchPane => {
            state.lyrics.over_queue = false;
            state.pane = match key {
                KeyCode::Char('1') => Pane::Library,
                KeyCode::Char('2') => Pane::Main,
                KeyCode::Char('3') => Pane::Queue,
                KeyCode::BackTab => state.pane.prev(),
                _ => state.pane.next(),
            }
        }
        Action::OpenSection => {
            // In the order of the sidebar.
            if let KeyCode::Char(c @ '4'..='9') = key
                && let Some(item) = state.nav_items.get(c as usize - '4' as usize).cloned()
            {
                open_nav_item(state, ctx, item);
            }
        }
        Action::Down => state.move_selection(1),
        Action::Up => state.move_selection(-1),
        Action::PageDown => state.move_selection(10),
        Action::PageUp => state.move_selection(-10),
        Action::Top => state.jump_top(),
        Action::Bottom => state.jump_bottom(),

        Action::Compact => state.toggle_compact(),
        Action::Lyrics => toggle_lyrics(state, ctx),
        Action::FullLyrics => state.toggle_full_lyrics(),
        Action::Meters => {
            state.show_meters = !state.show_meters;
            let t = state.text();
            announce(state, t.toast_meters, state.show_meters);
        }
        Action::Rescan => scan_music(state, ctx),
        Action::Language => switch_language(state, ctx),
        Action::Help => state.open_help(),
        Action::Quit => state.should_quit = true,
    }
}

/// Not to be done on a queue that cannot be seen.
fn uses_queue(action: Action) -> bool {
    matches!(
        action,
        Action::Open
            | Action::Remove
            | Action::MoveDown
            | Action::MoveUp
            | Action::SaveQueue
            | Action::ClearQueue
    ) || moves_selection(action)
}

fn moves_selection(action: Action) -> bool {
    matches!(
        action,
        Action::Down
            | Action::Up
            | Action::PageDown
            | Action::PageUp
            | Action::Top
            | Action::Bottom
    )
}

fn toggle_lyrics(state: &mut AppState, ctx: &KeyCtx<'_>) {
    let playing = ctx.engine.status().track.is_some() || state.starting.is_some();
    let was_missing = state.lyrics.text == LyricsText::Missing;
    let on = state.toggle_lyrics();
    // Otherwise nothing would seem to happen.
    if !playing && state.resume.is_none() || was_missing && !on {
        announce(state, state.text().toast_lyrics, on);
    }
}

fn cycle_repeat(state: &mut AppState) {
    let t = state.text();
    let mode = match state.queue.cycle_repeat() {
        RepeatMode::Off => t.repeat_off,
        RepeatMode::All => t.repeat_all,
        RepeatMode::One => t.repeat_one,
    };
    state.set_toast(format!("{}: {mode}", t.toast_repeat));
}

fn toggle_shuffle(state: &mut AppState) {
    let next = !state.queue.shuffle();
    state.queue.set_shuffle(next);
    state.queue_selected = state.queue.current_index().unwrap_or(0);
    let t = state.text();
    announce(state, t.toast_shuffle, next);
}

fn announce(state: &mut AppState, what: &str, on: bool) {
    let t = state.text();
    state.set_toast(format!("{what}: {}", if on { t.on } else { t.off }));
}

/// In the queue or in a playlist.
fn move_track(state: &mut AppState, library: &Library, by: isize) {
    match state.pane {
        Pane::Queue => move_queue_item(state, by),
        Pane::Main => reorder_playlist_entry(state, library, by),
        Pane::Library => {}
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
