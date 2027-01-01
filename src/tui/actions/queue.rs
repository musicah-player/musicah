//! Actions on the queue, and undo.

use crate::i18n;
use crate::library::Library;
use crate::tui::library_views::{refresh_current_view, reload_playlists};
use crate::tui::state::{AppState, NavItem, Overlay, Pane, UndoAction};
use crate::types::TrackInfo;

use super::KeyCtx;
use super::albums::enqueue_album;

/// `Z`: shuffle-play the current track list, highlighted album, or highlighted
/// library playlist.
pub(in crate::tui) fn shuffle_play_selection(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let library = ctx.library;
    match state.pane {
        Pane::Library => {
            let Some(NavItem::Playlist(pl)) = state.selected_nav().cloned() else {
                return;
            };
            match library.list_playlist_tracks(pl.id) {
                Ok(tracks) => {
                    let infos: Vec<TrackInfo> = tracks.into_iter().map(|tr| tr.info).collect();
                    if let Some(first) = state.replace_queue_shuffled(infos) {
                        state.let_queue_follow(Some(pl.id));
                        state.set_toast(format!("{}: {}", t.toast_shuffle_playing, pl.name));
                        ctx.start_track(state, first);
                    }
                }
                Err(err) => state.show_db_error(&err),
            }
        }
        Pane::Main => {
            if let Some(album) = state.highlighted_album().cloned() {
                enqueue_album(state, ctx, album, false, true);
                return;
            }
            let all = state.current_track_infos();
            if all.is_empty() {
                return;
            }
            if let Some(first) = state.replace_queue_shuffled(all) {
                state.let_queue_follow(state.whole_playlist_shown());
                state.set_toast(t.toast_shuffle_playing);
                ctx.start_track(state, first);
            }
        }
        Pane::Queue => {}
    }
}

pub(in crate::tui) fn remove_selected_queue_item(state: &mut AppState) {
    let t = i18n::text(state.language);
    let index = state.queue_selected;
    if let Some((track, was_current)) = state.queue.remove_keep_playing(index) {
        state.queue_selected = index.min(state.queue.len().saturating_sub(1));
        let undo = state.keymap.fill(t.undo_suffix, t);
        let msg = format!("{} ({undo}): {}", t.toast_removed_from_queue, track.title);
        state.push_undo(UndoAction::QueueRemoved {
            index,
            track: Box::new(track),
            was_current,
        });
        state.set_toast(msg);
    }
}

pub(in crate::tui) fn clear_queue(state: &mut AppState) {
    let t = i18n::text(state.language);
    if state.queue.is_empty() {
        state.set_toast(t.toast_queue_empty);
        return;
    }
    let cleared = Box::new(state.queue.clone());
    state.queue.clear_keep_playing();
    let followed = state.queue_follows.take();
    state.queue_selected = 0;
    state.push_undo(UndoAction::QueueCleared(cleared, followed));
    let undo = state.keymap.fill(t.undo_suffix, t);
    state.set_toast(format!("{} ({undo})", t.toast_queue_cleared));
}

/// `u`: takes back the last removal from the queue or from a playlist.
pub(in crate::tui) fn undo_last(state: &mut AppState, library: &Library) {
    let t = i18n::text(state.language);
    let restored = match state.undo.pop() {
        None => {
            state.set_toast(t.toast_nothing_to_undo);
            return;
        }
        Some(UndoAction::QueueRemoved {
            index,
            track,
            was_current,
        }) => {
            let title = track.title.clone();
            state.queue_selected = state.queue.restore_removed(index, *track, was_current);
            title
        }
        Some(UndoAction::QueueCleared(queue, followed)) => {
            let count = queue.len();
            state.queue.restore_cleared(*queue);
            state.let_queue_follow(followed);
            state.queue_selected = state.queue.current_index().unwrap_or(0);
            t.tracks(count)
        }
        Some(UndoAction::PlaylistRemoved {
            playlist_id,
            position,
            track,
        }) => {
            if let Err(err) = library.restore_playlist_entry(playlist_id, position, &track) {
                state.push_undo(UndoAction::PlaylistRemoved {
                    playlist_id,
                    position,
                    track,
                });
                state.show_db_error(&err);
                return;
            }
            reload_playlists(library, state);
            if state.current_playlist_id() == Some(playlist_id) {
                let _ = refresh_current_view(library, state);
            }
            track.title
        }
    };
    state.set_toast(format!("{}: {restored}", t.toast_undone));
}

/// Adds the selected track or album to the queue: at the end, or right after
/// the current track.
pub(in crate::tui) fn enqueue_selected(
    state: &mut AppState,
    ctx: &mut KeyCtx<'_>,
    play_next: bool,
) {
    let t = i18n::text(state.language);
    if let Some(track) = state.selected_track().cloned() {
        let title = track.title.clone();
        let prefix = if play_next {
            state.queue.push_next(track);
            t.toast_play_next
        } else {
            state.queue.push(track);
            t.toast_queued
        };
        state.set_toast(format!("{prefix}: {title}"));
    } else if let Some(album) = state.highlighted_album().cloned() {
        enqueue_album(state, ctx, album, play_next, false);
    }
}

/// Moves the selected entry of the queue one place down (`1`) or up (`-1`).
pub(in crate::tui) fn move_queue_item(state: &mut AppState, delta: isize) {
    let from = state.queue_selected;
    if let Some(to) = from.checked_add_signed(delta)
        && to < state.queue.len()
        && state.queue.move_item(from, to)
    {
        state.queue_selected = to;
    }
}

/// Asks for the name of the playlist to save the queue as.
pub(in crate::tui) fn request_save_queue(state: &mut AppState) {
    if state.queue.is_empty() {
        state.set_toast(i18n::text(state.language).toast_queue_empty);
    } else {
        state.overlay = Overlay::SaveQueueAsPlaylist {
            name: String::new(),
        };
    }
}
