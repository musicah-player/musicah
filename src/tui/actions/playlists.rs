//! Actions on playlists.

use std::collections::HashSet;
use std::path::Path;

use crate::i18n;
use crate::library::{Library, PlaylistSummary};
use crate::links;
use crate::paths::expand_tilde;
use crate::tui::FAILURE_TOAST_DURATION;
use crate::tui::library_views::{
    load_favorites_view, open_playlist_view, playlist_is_visible, playlist_title,
    refresh_current_view, reload_playlists,
};
use crate::tui::state::{
    ActivityKind, AppState, MainView, NavItem, Overlay, Pane, SongChoice, TrackRow, UndoAction,
};
use crate::tui::worker::Job;
use crate::types::TrackInfo;

use super::KeyCtx;

/// Opens the rename modal for the highlighted playlist in Library or the
/// playlist currently displayed in Main.
pub(in crate::tui) fn request_rename_playlist(state: &mut AppState) {
    let target = match state.pane {
        Pane::Library => match state.selected_nav() {
            Some(NavItem::Playlist(p)) => Some((p.id, p.name.clone())),
            _ => None,
        },
        Pane::Main => state.current_playlist_id().and_then(|id| {
            state
                .playlists
                .iter()
                .find(|p| p.id == id)
                .map(|p| (p.id, p.name.clone()))
        }),
        Pane::Queue => None,
    };
    if let Some((id, name)) = target {
        state.overlay = Overlay::RenamePlaylist { id, name };
    }
}

/// Moves the selected entry inside a playlist up (`delta = -1`) or down
/// (`delta = 1`), only when viewing the playlist in its natural SQL order.
pub(in crate::tui) fn reorder_playlist_entry(
    state: &mut AppState,
    library: &Library,
    delta: isize,
) {
    let t = i18n::text(state.language);
    let Some(pid) = state.current_playlist_id() else {
        return;
    };
    if !state.is_natural_playlist_order() {
        state.set_toast(t.toast_playlist_reorder_blocked);
        return;
    }
    let len = state.main_len();
    if len < 2 {
        return;
    }
    let from = state.main_selected;
    let target = from as isize + delta;
    if target < 0 || target >= len as isize {
        return;
    }
    let to = target as usize;
    let (from_pos, to_pos) = match &state.main_view {
        MainView::TrackList { rows, .. } => {
            let (Some(a), Some(b)) = (
                rows.get(from).and_then(|r| r.playlist_position),
                rows.get(to).and_then(|r| r.playlist_position),
            ) else {
                return;
            };
            (a, b)
        }
        _ => return,
    };
    match library.move_playlist_position(pid, from_pos, to_pos) {
        Ok(true) => {
            if let Err(err) = refresh_current_view(library, state) {
                state.show_db_error(&err);
            } else {
                state.main_selected = to.min(state.main_len().saturating_sub(1));
            }
        }
        Ok(false) => {}
        Err(err) => state.show_db_error(&err),
    }
}

/// `d` on a playlist in the Library pane: ask for confirmation first.
pub(in crate::tui) fn request_delete_playlist(state: &mut AppState) {
    if let Some(NavItem::Playlist(p)) = state.selected_nav().cloned() {
        state.overlay = Overlay::ConfirmDeletePlaylist {
            id: p.id,
            name: p.name,
            track_count: p.track_count,
        };
    }
}

/// Deletes a playlist after confirmation. If it was on screen (or in the
/// back-navigation history) the view falls back to Favorites.
pub(in crate::tui) fn confirm_delete_playlist(
    state: &mut AppState,
    library: &Library,
    id: i64,
    name: &str,
) {
    let t = i18n::text(state.language);
    match library.delete_playlist(id) {
        Ok(_) => {
            let was_visible = playlist_is_visible(state, id);
            reload_playlists(library, state);
            if was_visible {
                load_favorites_view(library, state);
            }
            state.set_toast(format!("{}: {name}", t.toast_playlist_deleted));
        }
        Err(err) => state.show_db_error(&err),
    }
}

/// `d` on a playlist row in the Main pane: removes that entry using its stored
/// playlist position (never the visual index, which may differ once the view
/// is sorted or filtered).
pub(in crate::tui) fn remove_selected_playlist_entry(state: &mut AppState, library: &Library) {
    let t = i18n::text(state.language);
    let Some(pid) = state.current_playlist_id() else {
        return;
    };
    let Some(TrackRow {
        playlist_position: Some(position),
        info,
        ..
    }) = state.selected_row().cloned()
    else {
        return;
    };
    match library.remove_playlist_entry(pid, position, &info.track_ref) {
        Ok(true) => {
            reload_playlists(library, state);
            if let Err(err) = refresh_current_view(library, state) {
                state.show_db_error(&err);
                return;
            }
            let undo = state.keymap.fill(t.undo_suffix, t);
            let msg = format!("{} ({undo}): {}", t.toast_removed_from_playlist, info.title);
            state.push_undo(UndoAction::PlaylistRemoved {
                playlist_id: pid,
                position,
                track: Box::new(info),
            });
            state.set_toast(msg);
        }
        Ok(false) => {}
        Err(err) => state.show_db_error(&err),
    }
}

/// Creates a playlist, optionally with a first track in it.
pub(in crate::tui) fn create_playlist(
    state: &mut AppState,
    library: &Library,
    name: &str,
    first_track: Option<&TrackInfo>,
) {
    let t = i18n::text(state.language);
    let created = library
        .create_playlist(name)
        .and_then(|id| match first_track {
            Some(track) => library.add_track_to_playlist(id, track),
            None => Ok(()),
        });
    reload_playlists(library, state);
    let msg = match (created, first_track) {
        (Err(err), _) => return state.show_db_error(&err),
        (Ok(()), Some(track)) => {
            format!("{} \"{name}\": {}", t.toast_added_to_playlist, track.title)
        }
        (Ok(()), None) => format!("{}: {name}", t.toast_playlist_created),
    };
    state.set_toast(msg);
}

pub(in crate::tui) fn confirm_rename_playlist(
    state: &mut AppState,
    library: &Library,
    id: i64,
    new_name: &str,
) {
    let t = i18n::text(state.language);
    match library.rename_playlist(id, new_name) {
        Ok(true) => {
            reload_playlists(library, state);
            state.retitle_playlist(id, &playlist_title(new_name));
            state.set_toast(format!("{}: {new_name}", t.toast_playlist_renamed));
        }
        Ok(false) => {}
        Err(err) => state.show_db_error(&err),
    }
}

pub(in crate::tui) fn confirm_save_queue_as_playlist(
    state: &mut AppState,
    library: &Library,
    name: &str,
) {
    let t = i18n::text(state.language);
    if state.queue.is_empty() {
        state.set_toast(t.toast_queue_empty);
        return;
    }
    match library.import_playlist(name, state.queue.items(), &HashSet::new()) {
        Ok(_) => {
            reload_playlists(library, state);
            state.set_toast(format!(
                "{}: \"{name}\" ({})",
                t.toast_queue_saved,
                t.tracks(state.queue.len())
            ));
        }
        Err(err) => state.show_db_error(&err),
    }
}

/// Reads a playlist file in the background, or opens the window to choose the
/// songs of a link.
pub(in crate::tui) fn import_playlist(state: &mut AppState, ctx: &mut KeyCtx<'_>, from: &str) {
    let t = i18n::text(state.language);
    if let Some(id) = links::spotify_playlist(from) {
        state.overlay = Overlay::ChooseSongs(SongChoice::new(id));
        return;
    }
    if from.contains("://") && !from.starts_with("file://") {
        return state.set_toast_for(t.toast_import_wrong_link, FAILURE_TOAST_DURATION);
    }
    let message = format!("{} {from}…", t.busy_importing);
    let job = Job::ImportPlaylist {
        path: expand_tilde(Path::new(from)),
        default_source: state.settings.default_source,
    };
    ctx.start_job(state, ActivityKind::Library, message, job);
}

/// Makes the playlist, whose songs will come one at a time, and opens it.
pub(in crate::tui) fn import_chosen_songs(state: &mut AppState, library: &Library) {
    let Overlay::ChooseSongs(choice) = &mut state.overlay else {
        return;
    };
    // Kept open if it fails, since choosing may take long.
    choice.confirmed = false;
    let name = match choice.name.trim() {
        "" => "Spotify",
        name => name,
    };
    let started = library.start_import(name, &choice.chosen());
    let id = match started.and_then(|id| Ok((id, library.imports()?))) {
        Ok((id, imports)) => {
            state.imports.set(imports);
            id
        }
        Err(err) => return state.show_db_error(&err),
    };
    state.overlay = Overlay::None;
    reload_playlists(library, state);
    if let Some(playlist) = state.playlists.iter().find(|p| p.id == id).cloned() {
        let _ = open_playlist_view(library, state, &playlist);
        state.pane = Pane::Main;
    }
}

/// The report of an import was read.
pub(in crate::tui) fn close_import_report(state: &mut AppState, library: &Library, id: i64) {
    let closed = library.forget_import(id).and_then(|()| library.imports());
    match closed {
        Ok(imports) => {
            state.imports.set(imports);
        }
        Err(err) => state.show_db_error(&err),
    }
}

/// Appends a track to a playlist. `again` when it is already there.
pub(in crate::tui) fn add_to_playlist(
    state: &mut AppState,
    library: &Library,
    playlist: &PlaylistSummary,
    track: &TrackInfo,
    again: bool,
) {
    let t = i18n::text(state.language);
    if let Err(err) = library.add_track_to_playlist(playlist.id, track) {
        return state.show_db_error(&err);
    }
    reload_playlists(library, state);
    if state.current_playlist_id() == Some(playlist.id) {
        let _ = refresh_current_view(library, state);
    }
    let mut message = format!("{} \"{}\"", t.toast_added_to_playlist, playlist.name);
    if again {
        message.push_str(&format!(" {}", t.toast_added_duplicate_suffix));
    }
    state.set_toast(format!("{message}: {}", track.title));
}

/// Lets the user choose a playlist for the selected track.
pub(in crate::tui) fn open_playlist_picker(state: &mut AppState, library: &Library) {
    let Some(track) = state.selected_track().cloned() else {
        return;
    };
    let existing_playlists: HashSet<i64> = state
        .playlists
        .iter()
        .filter(|pl| {
            library
                .playlist_contains_track(pl.id, &track.track_ref)
                .unwrap_or(false)
        })
        .map(|pl| pl.id)
        .collect();
    state.overlay = Overlay::AddToPlaylist {
        track: Box::new(track),
        selected: 0,
        existing_playlists,
    };
}
