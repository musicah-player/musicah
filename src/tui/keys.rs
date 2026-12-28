//! Keyboard handling for the TUI: global keys, list actions and overlays.
//!
//! Actions that only touch [`AppState`] and the [`Library`] are kept in small
//! functions so they can be unit-tested with an in-memory database, without a
//! terminal, audio engine or worker threads.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::Config;
use crate::covers::{CoverLoader, CoverSlot};
use crate::engine::Engine;
use crate::i18n::{self, Language, Text};
use crate::library::{AlbumInfo, Library};
use crate::queue::RepeatMode;
use crate::tui::sort::SortKey;
use crate::types::{TrackInfo, TrackRef};

use super::downloader::{Downloader, EnqueueResult};
use super::state::{
    ActivityKind, AlbumListKind, AlbumSummary, AppState, ArtistEntry, ArtistSection, MainView,
    NavItem, Overlay, Pane, SearchMode, TrackListKind, TrackRow, UndoAction,
};
use super::ui::CoverProtocols;
use super::views::{
    go_back, load_favorites_view, load_library_artists_view, load_local_files_view,
    load_most_played_view, load_recently_played_view, load_saved_albums_view,
    open_library_artist_view, open_playlist_view, playlist_is_visible, playlist_title,
    refresh_favorites_view, refresh_playlist_view, reload_playlists,
};
use super::worker::{Job, Worker};
use super::{
    PlayControl, attach_stored_gain, seek_by, set_toast, start_track, step_engine_volume,
    toggle_play,
};

/// Everything a key press may need besides the [`AppState`] itself.
pub(super) struct KeyCtx<'a> {
    pub engine: &'a Engine,
    pub library: &'a Library,
    pub worker: &'a Worker,
    pub downloader: &'a Downloader,
    pub covers: &'a CoverLoader,
    pub cover_protocols: &'a mut CoverProtocols,
    pub config: &'a Config,
    pub play_ctrl: &'a mut PlayControl,
    pub toast_until: &'a mut Option<Instant>,
    pub session_language_override: &'a mut Option<Language>,
}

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
            set_toast(
                state,
                ctx.toast_until,
                format!("{}: {mode_str}", t.toast_repeat),
            );
        }
        KeyCode::Char('z') => {
            let next = !state.queue.shuffle();
            state.queue.set_shuffle(next);
            state.queue_selected = state.queue.current_index().unwrap_or(0);
            let label = if next { t.on } else { t.off };
            set_toast(
                state,
                ctx.toast_until,
                format!("{}: {label}", t.toast_shuffle),
            );
        }
        KeyCode::Char('M') => {
            state.show_meters = !state.show_meters;
            let label = if state.show_meters { t.on } else { t.off };
            set_toast(
                state,
                ctx.toast_until,
                format!("{}: {label}", t.toast_meters),
            );
        }
        _ => return false,
    }
    true
}

/// Navigation inside panes and actions on the selected track / list / queue.
fn handle_list_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let library = ctx.library;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('d') if ctrl => state.move_selection(10),
        KeyCode::Char('u') if ctrl => state.move_selection(-10),
        KeyCode::Char('u') => undo_last(state, library, ctx.toast_until),
        KeyCode::PageDown => state.move_selection(10),
        KeyCode::PageUp => state.move_selection(-10),
        KeyCode::Char('j') | KeyCode::Down => state.move_selection(1),
        KeyCode::Char('k') | KeyCode::Up => state.move_selection(-1),
        KeyCode::Char('g') => state.jump_top(),
        KeyCode::Char('G') => state.jump_bottom(),
        KeyCode::Backspace | KeyCode::Esc => {
            if state.pane == Pane::Main {
                if state.clear_view_filter() {
                    set_toast(state, ctx.toast_until, t.toast_filter_cleared);
                } else {
                    go_back(ctx.library, state);
                }
            }
        }
        KeyCode::Enter => activate_selection(state, ctx),
        KeyCode::Char('Z') => shuffle_play_selection(state, ctx),

        // Sorting & filtering
        KeyCode::Char('o') => {
            let is_album_list = matches!(state.main_view, MainView::AlbumList { .. });
            if let Some(spec) = state.cycle_sort() {
                let label = format_sort_toast(spec.key, spec.dir, is_album_list, t);
                set_toast(state, ctx.toast_until, format!("{}: {label}", t.toast_sort));
            }
        }
        KeyCode::Char('O') => {
            let is_album_list = matches!(state.main_view, MainView::AlbumList { .. });
            if let Some(spec) = state.invert_sort() {
                let label = format_sort_toast(spec.key, spec.dir, is_album_list, t);
                set_toast(state, ctx.toast_until, format!("{}: {label}", t.toast_sort));
            }
        }
        KeyCode::Char('f') => {
            if !matches!(state.main_view, MainView::Artist { .. }) {
                // A view arriving now would change what is being filtered.
                state.abandon_page();
                state.pane = Pane::Main;
                state.overlay = Overlay::FilterList {
                    query: state.view_filter.clone(),
                    previous: state.view_filter.clone(),
                };
            }
        }
        KeyCode::Char('F') => {
            if !state.offline_only && !state.supports_offline_filter() {
                set_toast(state, ctx.toast_until, t.toast_offline_unavailable);
                return;
            }
            let enabled = state.toggle_offline_only();
            set_toast(
                state,
                ctx.toast_until,
                if enabled {
                    t.toast_offline_on
                } else {
                    t.toast_offline_off
                },
            );
        }

        KeyCode::Char('s') => toggle_favorite_selected(state, library, ctx.toast_until),
        KeyCode::Char('D') => download_selected(state, ctx),
        KeyCode::Char('b') => {
            if highlighted_album(state).is_some() {
                toggle_highlighted_album_saved(state, library, ctx.toast_until);
            } else {
                toggle_album_saved(state, library, ctx.toast_until);
            }
        }
        KeyCode::Char(c @ ('a' | 'A')) if state.pane == Pane::Main => {
            let play_next = c == 'A';
            if let Some(track) = state.selected_track().cloned() {
                let title = track.title.clone();
                let prefix = if play_next {
                    state.queue.push_next(track);
                    t.toast_play_next
                } else {
                    state.queue.push(track);
                    t.toast_queued
                };
                set_toast(state, ctx.toast_until, format!("{prefix}: {title}"));
            } else if let Some(album) = highlighted_album(state) {
                enqueue_album(state, ctx, album, play_next, false);
            }
        }
        KeyCode::Char('v') => go_to_artist(state, ctx),
        KeyCode::Char('V') => go_to_album(state, ctx),
        KeyCode::Char('m') => {
            if let Some(track) = state.selected_track().cloned() {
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
        }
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
        KeyCode::Char('R') => {
            let dir = ctx.config.music_dir.clone();
            let message = format!("{} {}…", t.busy_scanning, dir.display());
            let activity = state.begin_activity(ActivityKind::Library, message);
            ctx.worker.send_for(activity, Job::ScanLocal { dir });
        }
        KeyCode::Char('d') | KeyCode::Delete => match state.pane {
            Pane::Library => request_delete_playlist(state),
            Pane::Main => remove_selected_playlist_entry(state, library, ctx.toast_until),
            Pane::Queue => remove_selected_queue_item(state, ctx.toast_until),
        },
        KeyCode::Char('x') if state.pane == Pane::Queue => {
            remove_selected_queue_item(state, ctx.toast_until);
        }
        KeyCode::Char('c') if state.pane == Pane::Queue => {
            clear_queue(state, ctx.toast_until);
        }
        KeyCode::Char('w') if state.pane == Pane::Queue => {
            if state.queue.is_empty() {
                set_toast(state, ctx.toast_until, t.toast_queue_empty);
            } else {
                state.overlay = Overlay::SaveQueueAsPlaylist {
                    name: String::new(),
                };
            }
        }
        KeyCode::Char('J') if state.pane == Pane::Queue => {
            let from = state.queue_selected;
            if from + 1 < state.queue.len() && state.queue.move_item(from, from + 1) {
                state.queue_selected = from + 1;
            }
        }
        KeyCode::Char('K') if state.pane == Pane::Queue => {
            let from = state.queue_selected;
            if from > 0 && state.queue.move_item(from, from - 1) {
                state.queue_selected = from - 1;
            }
        }
        KeyCode::Char('J') if state.pane == Pane::Main => {
            reorder_playlist_entry(state, library, ctx.toast_until, 1);
        }
        KeyCode::Char('K') if state.pane == Pane::Main => {
            reorder_playlist_entry(state, library, ctx.toast_until, -1);
        }
        _ => {}
    }
}

pub(super) fn sort_key_label(key: SortKey, is_album_list: bool, t: &Text) -> &'static str {
    match key {
        SortKey::Default => t.sort_default,
        SortKey::Title => t.sort_title,
        SortKey::Artist => t.sort_artist,
        SortKey::Album => t.sort_album,
        SortKey::Duration => t.sort_duration,
        SortKey::PlayCount => t.sort_plays,
        SortKey::Recent if is_album_list => t.sort_year,
        SortKey::Recent => t.sort_recent,
    }
}

fn format_sort_toast(
    key: SortKey,
    dir: crate::tui::sort::SortDir,
    is_album_list: bool,
    t: &Text,
) -> String {
    let label = sort_key_label(key, is_album_list, t);
    if key == SortKey::Default {
        label.to_string()
    } else {
        format!("{label} {}", dir.arrow())
    }
}

/// Opens the rename modal for the highlighted playlist in Library or the
/// playlist currently displayed in Main.
pub(super) fn request_rename_playlist(state: &mut AppState) {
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
pub(super) fn reorder_playlist_entry(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
    delta: isize,
) {
    let t = i18n::text(state.language);
    let Some(pid) = state.current_playlist_id() else {
        return;
    };
    if !state.is_natural_playlist_order() {
        set_toast(state, toast_until, t.toast_playlist_reorder_blocked);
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
            if let Err(err) = refresh_playlist_view(library, state) {
                set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error));
            } else {
                state.main_selected = to.min(state.main_len().saturating_sub(1));
            }
        }
        Ok(false) => {}
        Err(err) => set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error)),
    }
}

/// `Z`: shuffle-play the current track list, highlighted album, or highlighted
/// library playlist.
fn shuffle_play_selection(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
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
                        set_toast(
                            state,
                            ctx.toast_until,
                            format!("{}: {}", t.toast_shuffle_playing, pl.name),
                        );
                        start_track(library, ctx.worker, state, ctx.play_ctrl, first);
                    }
                }
                Err(err) => set_toast(
                    state,
                    ctx.toast_until,
                    format!("{}: {err}", t.toast_db_error),
                ),
            }
        }
        Pane::Main => {
            if let Some(album) = highlighted_album(state) {
                enqueue_album(state, ctx, album, false, true);
                return;
            }
            let all = state.current_track_infos();
            if all.is_empty() {
                return;
            }
            if let Some(first) = state.replace_queue_shuffled(all) {
                set_toast(state, ctx.toast_until, t.toast_shuffle_playing);
                start_track(library, ctx.worker, state, ctx.play_ctrl, first);
            }
        }
        Pane::Queue => {}
    }
}

fn switch_language(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let next_lang = state.language.toggle();
    state.language = next_lang;
    *ctx.session_language_override = Some(next_lang);
    state.retitle_standard_views();
    let nt = i18n::text(next_lang);
    set_toast(
        state,
        ctx.toast_until,
        format!("{}: {}", nt.toast_language_changed, next_lang.native_name()),
    );
}

/// Track info modal (metrics, enlarged cover, credits).
fn open_track_info(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let status = ctx.engine.status();
    let Some(mut track) = state.inspectable_track(status.track.as_ref()).cloned() else {
        set_toast(state, ctx.toast_until, t.toast_no_track_selected);
        return;
    };
    let stored = ctx.library.get_track(&track.track_ref).ok().flatten();
    let play_count = stored.as_ref().map_or(0, |s| s.play_count);
    let is_fav = stored
        .as_ref()
        .map_or_else(|| state.is_favorite(&track.track_ref), |s| s.favorite);
    if track.gain.track_lufs.is_none()
        && let Some(s) = &stored
    {
        track.gain = s.info.gain;
    }
    let track_ref = track.track_ref.clone();
    ctx.cover_protocols.detail = None;
    ctx.covers.request_track(CoverSlot::Detail, track.clone());
    state.open_track_info(track, play_count, is_fav);
    ctx.worker.send(Job::FetchTrackDetails { track_ref });
}

pub(super) fn toggle_favorite_selected(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
) {
    let t = i18n::text(state.language);
    let Some(track) = state.selected_track().cloned() else {
        return;
    };
    match library.toggle_favorite(&track) {
        Ok(true) => {
            state.favorite_refs.insert(track.track_ref.clone());
            set_toast(
                state,
                toast_until,
                format!("{}: {}", t.toast_saved_favorite, track.title),
            );
        }
        Ok(false) => {
            state.favorite_refs.remove(&track.track_ref);
            set_toast(
                state,
                toast_until,
                format!("{}: {}", t.toast_removed_favorite, track.title),
            );
            refresh_favorites_view(library, state);
        }
        Err(err) => set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error)),
    }
}

fn download_selected(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let Some(mut track) = state.selected_track().cloned() else {
        return;
    };
    match &track.track_ref {
        TrackRef::Local(_) => set_toast(state, ctx.toast_until, t.toast_already_local),
        TrackRef::Http(_) => set_toast(state, ctx.toast_until, t.toast_download_unsupported),
        TrackRef::YouTube(_) | TrackRef::SoundCloud(_) => {
            let already_on_disk = state
                .downloaded_refs
                .get(&track.track_ref)
                .is_some_and(|p| p.is_file());
            if already_on_disk {
                set_toast(state, ctx.toast_until, t.toast_already_downloaded);
                return;
            }
            state.downloaded_refs.remove(&track.track_ref);
            attach_stored_gain(ctx.library, &mut track, None);
            match ctx.downloader.enqueue(track.clone()) {
                EnqueueResult::AlreadyQueued => {
                    set_toast(state, ctx.toast_until, t.toast_already_queued_dl);
                }
                EnqueueResult::Enqueued => {
                    if state.pending_downloads.is_empty() {
                        state.download_batch_total = 0;
                        state.download_batch_done = 0;
                        state.download_batch_failed = 0;
                    }
                    state.pending_downloads.insert(track.track_ref.clone());
                    state.download_batch_total += 1;
                    set_toast(
                        state,
                        ctx.toast_until,
                        format!("{}: {}", t.toast_download_queued, track.title),
                    );
                }
            }
        }
    }
}

/// `b` on an album tracklist: save / unsave the album.
pub(super) fn toggle_album_saved(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
) {
    let t = i18n::text(state.language);
    let MainView::TrackList {
        kind: TrackListKind::Album(album),
        all_rows,
        ..
    } = &mut state.main_view
    else {
        return;
    };
    let new_saved = !album.saved;
    let tracks: Vec<TrackInfo> = all_rows.iter().map(|r| r.info.clone()).collect();
    let mut updated = album.clone();
    updated.saved = new_saved;
    let result = library
        .upsert_album(&updated, &tracks)
        .and_then(|()| library.set_album_saved(&updated.id, new_saved).map(|_| ()));
    match result {
        Ok(()) => {
            album.saved = new_saved;
            let prefix = if new_saved {
                t.toast_saved_album
            } else {
                t.toast_removed_album
            };
            let msg = format!("{prefix}: {}", updated.title);
            set_toast(state, toast_until, msg);
        }
        Err(err) => set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error)),
    }
}

/// `d` on a playlist in the Library pane: ask for confirmation first.
pub(super) fn request_delete_playlist(state: &mut AppState) {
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
pub(super) fn confirm_delete_playlist(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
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
            set_toast(
                state,
                toast_until,
                format!("{}: {name}", t.toast_playlist_deleted),
            );
        }
        Err(err) => set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error)),
    }
}

/// `d` on a playlist row in the Main pane: removes that entry using its stored
/// playlist position (never the visual index, which may differ once the view
/// is sorted or filtered).
pub(super) fn remove_selected_playlist_entry(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
) {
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
            if let Err(err) = refresh_playlist_view(library, state) {
                set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error));
                return;
            }
            let msg = format!(
                "{} ({}): {}",
                t.toast_removed_from_playlist, t.undo_suffix, info.title
            );
            state.push_undo(UndoAction::PlaylistRemoved {
                playlist_id: pid,
                position,
                track: Box::new(info),
            });
            set_toast(state, toast_until, msg);
        }
        Ok(false) => {}
        Err(err) => set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error)),
    }
}

pub(super) fn remove_selected_queue_item(state: &mut AppState, toast_until: &mut Option<Instant>) {
    let t = i18n::text(state.language);
    let index = state.queue_selected;
    if let Some((track, was_current)) = state.queue.remove_keep_playing(index) {
        state.queue_selected = index.min(state.queue.len().saturating_sub(1));
        let msg = format!(
            "{} ({}): {}",
            t.toast_removed_from_queue, t.undo_suffix, track.title
        );
        state.push_undo(UndoAction::QueueRemoved {
            index,
            track: Box::new(track),
            was_current,
        });
        set_toast(state, toast_until, msg);
    }
}

pub(super) fn clear_queue(state: &mut AppState, toast_until: &mut Option<Instant>) {
    let t = i18n::text(state.language);
    if state.queue.is_empty() {
        set_toast(state, toast_until, t.toast_queue_empty);
        return;
    }
    let cleared = Box::new(state.queue.clone());
    state.queue.clear_keep_playing();
    state.queue_selected = 0;
    state.push_undo(UndoAction::QueueCleared(cleared));
    set_toast(
        state,
        toast_until,
        format!("{} ({})", t.toast_queue_cleared, t.undo_suffix),
    );
}

/// `u`: takes back the last removal from the queue or from a playlist.
pub(super) fn undo_last(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
) {
    let t = i18n::text(state.language);
    let restored = match state.undo.pop() {
        None => {
            set_toast(state, toast_until, t.toast_nothing_to_undo);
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
        Some(UndoAction::QueueCleared(queue)) => {
            let count = queue.len();
            state.queue.restore_cleared(*queue);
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
                set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error));
                return;
            }
            reload_playlists(library, state);
            if state.current_playlist_id() == Some(playlist_id) {
                let _ = refresh_playlist_view(library, state);
            }
            track.title
        }
    };
    set_toast(
        state,
        toast_until,
        format!("{}: {restored}", t.toast_undone),
    );
}

/// `false` for Ctrl+letter, which is no text. AltGr is Ctrl+Alt on Windows.
fn types_text(key: KeyEvent) -> bool {
    !matches!(key.code, KeyCode::Char(_))
        || !key.modifiers.contains(KeyModifiers::CONTROL)
        || key.modifiers.contains(KeyModifiers::ALT)
}

fn handle_overlay_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let library = ctx.library;
    let toast_until = &mut *ctx.toast_until;
    if !types_text(key) {
        return;
    }
    let info_max_scroll = state.track_info_max_scroll.get();
    match &mut state.overlay {
        Overlay::None => {}
        Overlay::ConfirmDeletePlaylist { .. } => {
            handle_confirm_delete_key(key, state, library, toast_until);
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
                    run_search(state, library, ctx.worker, toast_until, q, selected_mode);
                }
            }
            _ => {}
        },
        Overlay::NewPlaylist { name, add_track } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Backspace => {
                name.pop();
            }
            KeyCode::Char(c) => name.push(c),
            KeyCode::Enter => {
                let clean = name.trim().to_string();
                let add_track = add_track.take();
                state.overlay = Overlay::None;
                if !clean.is_empty() {
                    create_playlist(state, library, toast_until, &clean, add_track.as_deref());
                }
            }
            _ => {}
        },
        Overlay::RenamePlaylist { id, name } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Backspace => {
                name.pop();
            }
            KeyCode::Char(c) => name.push(c),
            KeyCode::Enter => {
                let pid = *id;
                let clean = name.trim().to_string();
                state.overlay = Overlay::None;
                if !clean.is_empty() {
                    confirm_rename_playlist(state, library, toast_until, pid, &clean);
                }
            }
            _ => {}
        },
        Overlay::SaveQueueAsPlaylist { name } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Backspace => {
                name.pop();
            }
            KeyCode::Char(c) => name.push(c),
            KeyCode::Enter => {
                let clean = name.trim().to_string();
                state.overlay = Overlay::None;
                if !clean.is_empty() {
                    confirm_save_queue_as_playlist(state, library, toast_until, &clean);
                }
            }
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
        Overlay::ImportPlaylist { path } => match key.code {
            KeyCode::Esc => state.overlay = Overlay::None,
            KeyCode::Backspace => {
                path.pop();
            }
            KeyCode::Char(c) => path.push(c),
            KeyCode::Enter => {
                let raw = path.trim().to_string();
                state.overlay = Overlay::None;
                if !raw.is_empty() {
                    let expanded = if let Some(rest) = raw.strip_prefix("~/")
                        && let Some(home) = crate::paths::home_dir()
                    {
                        home.join(rest)
                    } else {
                        PathBuf::from(&raw)
                    };
                    let message = format!("{} {raw}…", t.busy_importing);
                    let activity = state.begin_activity(ActivityKind::Library, message);
                    ctx.worker.send_for(
                        activity,
                        Job::ImportPlaylist {
                            path: expanded,
                            default_source: ctx.config.default_source,
                        },
                    );
                }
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
            KeyCode::Char('n') => {
                state.overlay = Overlay::NewPlaylist {
                    name: String::new(),
                    add_track: Some(track.clone()),
                };
            }
            KeyCode::Enter if *selected >= state.playlists.len() => {
                state.overlay = Overlay::NewPlaylist {
                    name: String::new(),
                    add_track: Some(track.clone()),
                };
            }
            KeyCode::Char('k') | KeyCode::Up => {
                *selected = selected.saturating_sub(1);
            }
            KeyCode::Enter => {
                let chosen = state.playlists.get(*selected).cloned();
                let track = (**track).clone();
                let was_dup = chosen
                    .as_ref()
                    .is_some_and(|pl| existing_playlists.contains(&pl.id));
                state.overlay = Overlay::None;
                if let Some(pl) = chosen {
                    match library.add_track_to_playlist(pl.id, &track) {
                        Ok(()) => {
                            reload_playlists(library, state);
                            if state.current_playlist_id() == Some(pl.id) {
                                let _ = refresh_playlist_view(library, state);
                            }
                            let msg = if was_dup {
                                format!(
                                    "{} \"{}\" {}: {}",
                                    t.toast_added_to_playlist,
                                    pl.name,
                                    t.toast_added_duplicate_suffix,
                                    track.title
                                )
                            } else {
                                format!(
                                    "{} \"{}\": {}",
                                    t.toast_added_to_playlist, pl.name, track.title
                                )
                            };
                            set_toast(state, toast_until, msg);
                        }
                        Err(err) => {
                            set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error));
                        }
                    }
                }
            }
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

/// Creates a playlist, optionally with a first track in it.
pub(super) fn create_playlist(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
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
        (Err(err), _) => format!("{}: {err}", t.toast_db_error),
        (Ok(()), Some(track)) => {
            format!("{} \"{name}\": {}", t.toast_added_to_playlist, track.title)
        }
        (Ok(()), None) => format!("{}: {name}", t.toast_playlist_created),
    };
    set_toast(state, toast_until, msg);
}

pub(super) fn confirm_rename_playlist(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
    id: i64,
    new_name: &str,
) {
    let t = i18n::text(state.language);
    match library.rename_playlist(id, new_name) {
        Ok(true) => {
            reload_playlists(library, state);
            state.retitle_playlist(id, &playlist_title(new_name));
            set_toast(
                state,
                toast_until,
                format!("{}: {new_name}", t.toast_playlist_renamed),
            );
        }
        Ok(false) => {}
        Err(err) => set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error)),
    }
}

pub(super) fn confirm_save_queue_as_playlist(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
    name: &str,
) {
    let t = i18n::text(state.language);
    if state.queue.is_empty() {
        set_toast(state, toast_until, t.toast_queue_empty);
        return;
    }
    match library.create_playlist(name) {
        Ok(pid) => {
            let items: Vec<TrackInfo> = state.queue.items().to_vec();
            let count = items.len();
            for tr in &items {
                if let Err(err) = library.add_track_to_playlist(pid, tr) {
                    set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error));
                    return;
                }
            }
            reload_playlists(library, state);
            set_toast(
                state,
                toast_until,
                format!("{}: \"{name}\" ({})", t.toast_queue_saved, t.tracks(count)),
            );
        }
        Err(err) => set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error)),
    }
}

/// Keys inside the delete-playlist confirmation: `y`/`Enter` delete,
/// `n`/`Esc`/`q` cancel; anything else is ignored (the dialog stays open).
pub(super) fn handle_confirm_delete_key(
    key: KeyEvent,
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
) {
    let Overlay::ConfirmDeletePlaylist { id, name, .. } = &state.overlay else {
        return;
    };
    let (id, name) = (*id, name.clone());
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
            state.overlay = Overlay::None;
            confirm_delete_playlist(state, library, toast_until, id, &name);
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') | KeyCode::Esc => {
            state.overlay = Overlay::None;
            let t = i18n::text(state.language);
            set_toast(state, toast_until, t.toast_delete_cancelled);
        }
        _ => {}
    }
}

fn run_search(
    state: &mut AppState,
    library: &Library,
    worker: &Worker,
    toast_until: &mut Option<Instant>,
    q: String,
    mode: SearchMode,
) {
    let t = i18n::text(state.language);
    match mode {
        SearchMode::BestAll => {
            let local_tracks = library
                .list_local_tracks()
                .unwrap_or_default()
                .into_iter()
                .map(|tr| tr.info)
                .collect();
            let message = format!("{} \"{q}\"…", t.busy_searching_best);
            let activity = state.begin_activity(ActivityKind::Page, message);
            worker.send_for(
                activity,
                Job::SearchBest {
                    query: q,
                    local_tracks,
                },
            );
        }
        SearchMode::Library => {
            let found_tracks = library.search_tracks(&q, 100);
            let found_albums = library.search_albums(&q, 30).unwrap_or_default();
            match found_tracks {
                Ok(found) if found.is_empty() && !found_albums.is_empty() => {
                    let count = found_albums.len();
                    let summaries = found_albums
                        .into_iter()
                        .map(|info| AlbumSummary { info, tracks: None })
                        .collect();
                    state.show_albums(
                        format!("{}: {q}", t.library_search_prefix),
                        AlbumListKind::Results,
                        summaries,
                    );
                    state.pane = Pane::Main;
                    set_toast(
                        state,
                        toast_until,
                        format!("{}: {count}", t.toast_found_albums),
                    );
                }
                Ok(found) => {
                    let count = found.len();
                    state.show_tracks(
                        format!("{}: {q}", t.library_search_prefix),
                        TrackListKind::Results,
                        TrackRow::from_library_tracks(found),
                    );
                    state.pane = Pane::Main;
                    set_toast(
                        state,
                        toast_until,
                        format!("{}: {count}", t.toast_found_tracks_library),
                    );
                }
                Err(err) => set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error)),
            }
        }
        SearchMode::YouTubeMusicAlbums => {
            let message = format!("{} \"{q}\"…", t.busy_searching_albums);
            let activity = state.begin_activity(ActivityKind::Page, message);
            worker.send_for(activity, Job::SearchAlbums { query: q });
        }
        SearchMode::YouTubeMusicArtists => {
            let message = format!("{} \"{q}\"…", t.busy_searching_artists);
            let activity = state.begin_activity(ActivityKind::Page, message);
            worker.send_for(activity, Job::SearchArtists { query: q });
        }
        other => {
            let message = format!("{} \"{q}\"…", t.busy_searching);
            let activity = state.begin_activity(ActivityKind::Page, message);
            worker.send_for(
                activity,
                Job::SearchSongs {
                    query: q,
                    mode: other,
                },
            );
        }
    }
}

/// Opens a Library entry in the Main pane.
fn open_nav_item(state: &mut AppState, ctx: &mut KeyCtx<'_>, item: NavItem) {
    let t = i18n::text(state.language);
    let library = ctx.library;
    match item {
        NavItem::Favorites => {
            load_favorites_view(library, state);
            state.pane = Pane::Main;
        }
        NavItem::SavedAlbums => {
            load_saved_albums_view(library, state);
            state.pane = Pane::Main;
        }
        NavItem::Artists => {
            load_library_artists_view(library, state);
            state.pane = Pane::Main;
        }
        NavItem::LocalFiles => {
            load_local_files_view(library, state);
            state.pane = Pane::Main;
        }
        NavItem::RecentlyPlayed => {
            load_recently_played_view(library, state);
            state.pane = Pane::Main;
        }
        NavItem::MostPlayed => {
            load_most_played_view(library, state);
            state.pane = Pane::Main;
        }
        NavItem::Search => state.open_search(),
        NavItem::Playlist(pl) => match open_playlist_view(library, state, &pl) {
            Ok(()) => state.pane = Pane::Main,
            Err(err) => {
                set_toast(
                    state,
                    ctx.toast_until,
                    format!("{}: {err}", t.toast_db_error),
                );
            }
        },
    }
}

fn activate_selection(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let library = ctx.library;
    match state.pane {
        Pane::Library => {
            if let Some(item) = state.selected_nav().cloned() {
                open_nav_item(state, ctx, item);
            }
        }
        Pane::Main => match &state.main_view {
            MainView::TrackList { rows, .. } => {
                if rows.is_empty() {
                    return;
                }
                let start = state.main_selected.min(rows.len() - 1);
                let all = state.current_track_infos();
                if let Some(first) = state.replace_queue(all, start) {
                    start_track(library, ctx.worker, state, ctx.play_ctrl, first);
                }
            }
            MainView::AlbumList { albums, .. } => {
                let Some(chosen) = albums.get(state.main_selected).cloned() else {
                    return;
                };
                if let Some(tracks) = chosen.tracks {
                    state.enter_album(chosen.info, tracks);
                } else {
                    open_album(state, ctx, chosen.info);
                }
            }
            MainView::ArtistList { artists, .. } => {
                let Some(artist) = artists.get(state.main_selected).cloned() else {
                    return;
                };
                if artist.id.starts_with("local:") {
                    open_library_artist_view(library, state, artist);
                } else {
                    let message = format!("{} {}…", t.busy_opening_artist, artist.name);
                    let activity = state.begin_activity(ActivityKind::Page, message);
                    ctx.worker.send_for(
                        activity,
                        Job::FetchArtist {
                            browse_id: artist.id,
                        },
                    );
                }
            }
            MainView::Artist {
                page,
                entries,
                loading,
            } => {
                let Some(entry) = entries.get(state.main_selected).cloned() else {
                    return;
                };
                match entry {
                    ArtistEntry::Song(_) => {
                        // Queue every top song, starting from the highlighted one.
                        let songs = state.current_track_infos();
                        let start = entries[..state.main_selected]
                            .iter()
                            .filter(|e| matches!(e, ArtistEntry::Song(_)))
                            .count();
                        if let Some(first) = state.replace_queue(songs, start) {
                            start_track(library, ctx.worker, state, ctx.play_ctrl, first);
                        }
                    }
                    ArtistEntry::Album { info, .. } => open_album(state, ctx, info),
                    ArtistEntry::ShowAll(section) => {
                        if loading.is_some() {
                            return;
                        }
                        let more = match section {
                            ArtistSection::TopSongs => page.more_songs.clone(),
                            ArtistSection::Albums => page.more_albums.clone(),
                            ArtistSection::Singles => page.more_singles.clone(),
                        };
                        let Some(more) = more else {
                            return;
                        };
                        let job = Job::FetchArtistMore {
                            artist_id: page.artist.id.clone(),
                            artist_name: page.artist.name.clone(),
                            section,
                            more,
                        };
                        if let MainView::Artist { loading, .. } = &mut state.main_view {
                            *loading = Some(section);
                        }
                        let message = format!("{}…", t.busy_loading_more);
                        let activity = state.begin_activity(ActivityKind::Background, message);
                        ctx.worker.send_for(activity, job);
                    }
                }
            }
        },
        Pane::Queue => {
            state.abandon_play();
            if let Some(track) = state.queue.select(state.queue_selected).cloned() {
                start_track(library, ctx.worker, state, ctx.play_ctrl, track);
            }
        }
    }
}

/// Opens an album's tracklist: from memory or the library if known, else
/// fetched in the background (`JobResult::AlbumFetched`).
fn open_album(state: &mut AppState, ctx: &mut KeyCtx<'_>, info: AlbumInfo) {
    let t = i18n::text(state.language);
    if let Ok(Some((album, lib_tracks))) = ctx.library.get_album(&info.id)
        && !lib_tracks.is_empty()
    {
        let tracks: Vec<TrackInfo> = lib_tracks.into_iter().map(|tr| tr.info).collect();
        state.enter_album(album, tracks);
    } else {
        let message = format!("{} {}…", t.busy_opening_album, info.title);
        let activity = state.begin_activity(ActivityKind::Page, message);
        ctx.worker
            .send_for(activity, Job::FetchAlbum { browse_id: info.id });
    }
}

/// The album highlighted in an album list or on an artist page, with its
/// tracklist when already known in memory.
pub(super) fn highlighted_album(state: &AppState) -> Option<(AlbumInfo, Option<Vec<TrackInfo>>)> {
    if let Some(summary) = state.selected_album_summary() {
        return Some((summary.info.clone(), summary.tracks.clone()));
    }
    match state.selected_artist_entry() {
        Some(ArtistEntry::Album { info, .. }) => Some((info.clone(), None)),
        _ => None,
    }
}

/// Appends (or plays next) a whole album, in album order.
pub(super) fn enqueue_tracks(state: &mut AppState, tracks: Vec<TrackInfo>, play_next: bool) {
    if play_next {
        for track in tracks.into_iter().rev() {
            state.queue.push_next(track);
        }
    } else {
        for track in tracks {
            state.queue.push(track);
        }
    }
}

pub(super) fn album_queued_toast(
    state: &mut AppState,
    toast_until: &mut Option<Instant>,
    title: &str,
    count: usize,
    play_next: bool,
) {
    let t = i18n::text(state.language);
    let prefix = if play_next {
        t.toast_album_play_next
    } else {
        t.toast_album_queued
    };
    set_toast(
        state,
        toast_until,
        format!("{prefix}: {title} ({})", t.tracks(count)),
    );
}

/// `a` / `A` / `Z` on an album row: uses the known tracklist or fetches it first.
fn enqueue_album(
    state: &mut AppState,
    ctx: &mut KeyCtx<'_>,
    (info, tracks): (AlbumInfo, Option<Vec<TrackInfo>>),
    play_next: bool,
    shuffle_play: bool,
) {
    let t = i18n::text(state.language);
    let known = tracks.filter(|tr| !tr.is_empty()).or_else(|| {
        ctx.library
            .get_album(&info.id)
            .ok()
            .flatten()
            .map(|(_, lib)| lib.into_iter().map(|tr| tr.info).collect::<Vec<_>>())
            .filter(|tr| !tr.is_empty())
    });
    match known {
        Some(tracks) => {
            let count = tracks.len();
            if shuffle_play {
                if let Some(first) = state.replace_queue_shuffled(tracks) {
                    set_toast(
                        state,
                        ctx.toast_until,
                        format!("{}: {}", t.toast_shuffle_playing, info.title),
                    );
                    start_track(ctx.library, ctx.worker, state, ctx.play_ctrl, first);
                }
            } else {
                enqueue_tracks(state, tracks, play_next);
                album_queued_toast(state, ctx.toast_until, &info.title, count, play_next);
            }
        }
        None => {
            let message = format!("{} {}…", t.busy_opening_album, info.title);
            let kind = if shuffle_play {
                ActivityKind::Play
            } else {
                ActivityKind::Background
            };
            let activity = state.begin_activity(kind, message);
            ctx.worker.send_for(
                activity,
                Job::FetchAlbumForQueue {
                    album: info,
                    play_next,
                    shuffle_play,
                },
            );
        }
    }
}

/// `b` on an album row (album list or artist page): save / unsave it.
pub(super) fn toggle_highlighted_album_saved(
    state: &mut AppState,
    library: &Library,
    toast_until: &mut Option<Instant>,
) {
    let t = i18n::text(state.language);
    let Some((info, tracks)) = highlighted_album(state) else {
        return;
    };
    let stored = library.get_album(&info.id).ok().flatten();
    let currently_saved = stored.as_ref().map_or(info.saved, |(a, _)| a.saved);
    let new_saved = !currently_saved;
    let result = if stored.is_some() {
        library.set_album_saved(&info.id, new_saved).map(|_| ())
    } else {
        let mut album = info.clone();
        album.saved = new_saved;
        library.upsert_album(&album, tracks.as_deref().unwrap_or(&[]))
    };
    if let Err(err) = result {
        set_toast(state, toast_until, format!("{}: {err}", t.toast_db_error));
        return;
    }
    mark_album_saved(state, &info.id, new_saved);
    let prefix = if new_saved {
        t.toast_saved_album
    } else {
        t.toast_removed_album
    };
    set_toast(state, toast_until, format!("{prefix}: {}", info.title));
}

/// Updates the saved flag of an album everywhere it is shown; un-saving in
/// the Saved Albums list removes the row.
fn mark_album_saved(state: &mut AppState, album_id: &str, saved: bool) {
    match &mut state.main_view {
        MainView::AlbumList {
            kind,
            all_albums,
            albums,
            ..
        } => {
            if *kind == AlbumListKind::Saved && !saved {
                all_albums.retain(|a| a.info.id != album_id);
                albums.retain(|a| a.info.id != album_id);
                state.main_selected = state.main_selected.min(albums.len().saturating_sub(1));
            } else {
                for a in all_albums.iter_mut().filter(|a| a.info.id == album_id) {
                    a.info.saved = saved;
                }
                for a in albums.iter_mut().filter(|a| a.info.id == album_id) {
                    a.info.saved = saved;
                }
            }
        }
        MainView::Artist { page, entries, .. } => {
            for a in page
                .albums
                .iter_mut()
                .chain(page.singles.iter_mut())
                .filter(|a| a.id == album_id)
            {
                a.saved = saved;
            }
            for e in entries.iter_mut() {
                if let ArtistEntry::Album { info, .. } = e
                    && info.id == album_id
                {
                    info.saved = saved;
                }
            }
        }
        _ => {}
    }
}

/// The track `v` / `V` act on: highlighted row, else the playing track.
fn go_to_source(state: &AppState, ctx: &KeyCtx<'_>) -> Option<TrackInfo> {
    let status = ctx.engine.status();
    state.inspectable_track(status.track.as_ref()).cloned()
}

/// `v`: open the artist page of the highlighted (or playing) track.
fn go_to_artist(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let Some(name) = go_to_source(state, ctx)
        .and_then(|tr| tr.artist)
        .filter(|a| !a.trim().is_empty())
    else {
        set_toast(state, ctx.toast_until, t.toast_no_artist_info);
        return;
    };
    let message = format!("{} {name}…", t.busy_finding_artist);
    let activity = state.begin_activity(ActivityKind::Page, message);
    ctx.worker.send_for(activity, Job::GoToArtist { name });
}

/// `V`: open the album of the highlighted (or playing) track.
fn go_to_album(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let Some(track) = go_to_source(state, ctx) else {
        set_toast(state, ctx.toast_until, t.toast_no_album_info);
        return;
    };
    let Some(title) = track.album.clone().filter(|a| !a.trim().is_empty()) else {
        set_toast(state, ctx.toast_until, t.toast_no_album_info);
        return;
    };
    let message = format!("{} {title}…", t.busy_finding_album);
    let activity = state.begin_activity(ActivityKind::Page, message);
    ctx.worker.send_for(
        activity,
        Job::GoToAlbum {
            title,
            artist: track.artist,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SearchSource;
    use crossterm::event::KeyEventKind;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        }
    }

    fn yt(id: &str, title: &str) -> TrackInfo {
        TrackInfo::new(TrackRef::YouTube(id.into()), title)
    }

    fn setup() -> (AppState, Library) {
        let library = Library::open_in_memory().expect("library");
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        reload_playlists(&library, &mut state);
        (state, library)
    }

    fn select_playlist_nav(state: &mut AppState, id: i64) {
        state.pane = Pane::Library;
        state.nav_selected = state
            .nav_items
            .iter()
            .position(|n| matches!(n, NavItem::Playlist(p) if p.id == id))
            .expect("playlist in nav");
    }

    #[test]
    fn deleting_a_playlist_asks_for_confirmation_and_can_be_cancelled() {
        let (mut state, library) = setup();
        let id = library.create_playlist("Keep me").unwrap();
        reload_playlists(&library, &mut state);
        select_playlist_nav(&mut state, id);

        request_delete_playlist(&mut state);
        assert!(matches!(
            state.overlay,
            Overlay::ConfirmDeletePlaylist { id: pid, .. } if pid == id
        ));
        // Unrelated keys keep the dialog open and delete nothing.
        let mut toast = None;
        handle_confirm_delete_key(key(KeyCode::Char('x')), &mut state, &library, &mut toast);
        assert!(matches!(
            state.overlay,
            Overlay::ConfirmDeletePlaylist { .. }
        ));

        handle_confirm_delete_key(key(KeyCode::Esc), &mut state, &library, &mut toast);
        assert_eq!(state.overlay, Overlay::None);
        assert_eq!(library.list_playlists().unwrap().len(), 1);
    }

    #[test]
    fn confirmed_delete_removes_playlist_and_leaves_its_view() {
        let (mut state, library) = setup();
        let id = library.create_playlist("Bye").unwrap();
        library
            .add_track_to_playlist(id, &yt("aaaaaaaaaaa", "A"))
            .unwrap();
        reload_playlists(&library, &mut state);
        let pl = state.playlists[0].clone();
        open_playlist_view(&library, &mut state, &pl).unwrap();
        select_playlist_nav(&mut state, id);

        request_delete_playlist(&mut state);
        let mut toast = None;
        handle_confirm_delete_key(key(KeyCode::Char('y')), &mut state, &library, &mut toast);

        assert_eq!(state.overlay, Overlay::None);
        assert!(library.list_playlists().unwrap().is_empty());
        assert!(state.playlists.is_empty());
        assert_eq!(state.track_list_kind(), Some(&TrackListKind::Favorites));
    }

    #[test]
    fn remove_uses_stored_position_not_visual_index() {
        let (mut state, library) = setup();
        let id = library.create_playlist("Mix").unwrap();
        for (vid, title) in [
            ("aaaaaaaaaaa", "A"),
            ("bbbbbbbbbbb", "B"),
            ("ccccccccccc", "C"),
        ] {
            library.add_track_to_playlist(id, &yt(vid, title)).unwrap();
        }
        reload_playlists(&library, &mut state);
        let pl = state.playlists[0].clone();
        open_playlist_view(&library, &mut state, &pl).unwrap();

        // Simulate an in-memory sort that reverses the rows: C, B, A.
        if let MainView::TrackList { rows, .. } = &mut state.main_view {
            rows.reverse();
        }
        state.pane = Pane::Main;
        state.main_selected = 0; // visually "C", stored at position 2
        let mut toast = None;
        remove_selected_playlist_entry(&mut state, &library, &mut toast);

        let left: Vec<String> = library
            .list_playlist_tracks(id)
            .unwrap()
            .into_iter()
            .map(|t| t.info.title)
            .collect();
        assert_eq!(left, ["A", "B"]);
    }

    #[test]
    fn unfavoriting_in_search_results_does_not_switch_to_favorites() {
        let (mut state, library) = setup();
        let track = yt("aaaaaaaaaaa", "Song");
        library.toggle_favorite(&track).unwrap();
        state.show_tracks(
            "Results",
            TrackListKind::Results,
            vec![TrackRow::new(track.clone())],
        );
        state.pane = Pane::Main;
        state.nav_selected = 0; // Favorites highlighted in the nav pane
        let mut toast = None;
        toggle_favorite_selected(&mut state, &library, &mut toast);

        assert_eq!(state.track_list_kind(), Some(&TrackListKind::Results));
        assert!(!state.is_favorite(&track.track_ref));
    }

    #[test]
    fn unfavoriting_inside_favorites_refreshes_in_place() {
        let (mut state, library) = setup();
        for (vid, title) in [("aaaaaaaaaaa", "A"), ("bbbbbbbbbbb", "B")] {
            library.toggle_favorite(&yt(vid, title)).unwrap();
        }
        load_favorites_view(&library, &mut state);
        state.pane = Pane::Main;
        let mut toast = None;
        toggle_favorite_selected(&mut state, &library, &mut toast);
        assert_eq!(state.main_len(), 1);
        assert_eq!(state.track_list_kind(), Some(&TrackListKind::Favorites));
    }

    #[test]
    fn saving_an_album_updates_view_and_library() {
        let (mut state, library) = setup();
        let album = AlbumInfo {
            id: "ytm:MPREb_test".into(),
            title: "White Pony".into(),
            artist: Some("Deftones".into()),
            year: Some(2000),
            cover: None,
            saved: false,
        };
        state.enter_album(album.clone(), vec![yt("hzRltUL5M3k", "Change")]);
        let mut toast = None;
        toggle_album_saved(&mut state, &library, &mut toast);

        assert!(matches!(
            state.track_list_kind(),
            Some(TrackListKind::Album(a)) if a.saved
        ));
        assert!(
            library
                .list_saved_albums()
                .unwrap()
                .iter()
                .any(|a| a.id == album.id)
        );
    }

    #[test]
    fn enqueue_album_preserves_order_for_append_and_play_next() {
        let (mut state, _library) = setup();
        state.queue.push(yt("ccccccccccc", "Current"));
        state.queue.push(yt("ddddddddddd", "Later"));
        state.queue.select(0);
        let album = vec![yt("aaaaaaaaaaa", "One"), yt("bbbbbbbbbbb", "Two")];

        enqueue_tracks(&mut state, album.clone(), true);
        let titles: Vec<&str> = state
            .queue
            .items()
            .iter()
            .map(|t| t.title.as_str())
            .collect();
        assert_eq!(titles, ["Current", "One", "Two", "Later"]);

        enqueue_tracks(&mut state, album, false);
        let titles: Vec<&str> = state
            .queue
            .items()
            .iter()
            .map(|t| t.title.as_str())
            .collect();
        assert_eq!(titles, ["Current", "One", "Two", "Later", "One", "Two"]);
    }

    fn album_info(id: &str, saved: bool) -> AlbumInfo {
        AlbumInfo {
            id: id.into(),
            title: format!("Album {id}"),
            artist: Some("Artist".into()),
            year: None,
            cover: None,
            saved,
        }
    }

    #[test]
    fn b_on_album_list_saves_without_wiping_known_tracklist() {
        use super::super::state::{AlbumListKind, AlbumSummary};
        let (mut state, library) = setup();
        // Album already cached in the library with its tracks, not saved.
        let cached = album_info("ytm:MPREb_x", false);
        library
            .upsert_album(
                &cached,
                &[yt("aaaaaaaaaaa", "One"), yt("bbbbbbbbbbb", "Two")],
            )
            .unwrap();
        state.show_albums(
            "Albums — x",
            AlbumListKind::Results,
            vec![AlbumSummary {
                info: cached.clone(),
                tracks: None,
            }],
        );
        state.pane = Pane::Main;
        let mut toast = None;
        toggle_highlighted_album_saved(&mut state, &library, &mut toast);

        let (stored, tracks) = library.get_album(&cached.id).unwrap().unwrap();
        assert!(stored.saved);
        assert_eq!(
            tracks.len(),
            2,
            "saving from the list keeps the cached tracklist"
        );
        assert!(state.selected_album_summary().unwrap().info.saved);
    }

    #[test]
    fn unsaving_in_saved_albums_removes_the_row() {
        let (mut state, library) = setup();
        library
            .upsert_album(&album_info("ytm:A", true), &[])
            .unwrap();
        library
            .upsert_album(&album_info("ytm:B", true), &[])
            .unwrap();
        load_saved_albums_view(&library, &mut state);
        state.pane = Pane::Main;
        let mut toast = None;
        toggle_highlighted_album_saved(&mut state, &library, &mut toast);
        assert_eq!(state.main_len(), 1);
        assert_eq!(library.list_saved_albums().unwrap().len(), 1);
    }

    #[test]
    fn b_on_artist_page_album_saves_new_album() {
        use crate::catalog::{ArtistPage, ArtistSummary};
        let (mut state, library) = setup();
        let page = ArtistPage {
            artist: ArtistSummary {
                id: "ytm:UC1".into(),
                name: "Artist".into(),
                subtitle: None,
                cover: None,
            },
            top_songs: Vec::new(),
            albums: vec![album_info("ytm:MPREb_new", false)],
            singles: Vec::new(),
            more_songs: None,
            more_albums: None,
            more_singles: None,
        };
        state.push_view(MainView::artist(page));
        state.pane = Pane::Main;
        assert!(highlighted_album(&state).is_some());
        let mut toast = None;
        toggle_highlighted_album_saved(&mut state, &library, &mut toast);
        assert!(
            library
                .list_saved_albums()
                .unwrap()
                .iter()
                .any(|a| a.id == "ytm:MPREb_new")
        );
        assert!(matches!(
            state.selected_artist_entry(),
            Some(ArtistEntry::Album { info, .. }) if info.saved
        ));
    }

    #[test]
    fn rename_reorder_and_save_queue_as_playlist() {
        let (mut state, library) = setup();
        let pid = library.create_playlist("Old").unwrap();
        for (vid, title) in [("aaaaaaaaaaa", "B"), ("bbbbbbbbbbb", "A")] {
            library.add_track_to_playlist(pid, &yt(vid, title)).unwrap();
        }
        reload_playlists(&library, &mut state);
        let pl = state.playlists[0].clone();
        open_playlist_view(&library, &mut state, &pl).unwrap();
        state.pane = Pane::Main;

        // Rename updates both DB and visible title.
        let mut toast = None;
        confirm_rename_playlist(&mut state, &library, &mut toast, pid, "Renamed");
        assert_eq!(library.list_playlists().unwrap()[0].name, "Renamed");
        if let MainView::TrackList { title, .. } = &state.main_view {
            assert_eq!(title, "☰ Renamed");
        } else {
            panic!("expected playlist view");
        }

        // Reorder works in natural order.
        state.main_selected = 0;
        reorder_playlist_entry(&mut state, &library, &mut toast, 1);
        assert_eq!(state.main_selected, 1);
        let stored_titles: Vec<String> = library
            .list_playlist_tracks(pid)
            .unwrap()
            .into_iter()
            .map(|t| t.info.title)
            .collect();
        assert_eq!(stored_titles, ["A", "B"]);

        // Reorder is blocked when sorted.
        state.cycle_sort();
        reorder_playlist_entry(&mut state, &library, &mut toast, -1);
        assert!(
            state
                .toast
                .as_deref()
                .is_some_and(|m| m.contains("default sort"))
        );

        // Save queue as playlist persists all queued items.
        state.queue.push(yt("ccccccccccc", "Queued 1"));
        state.queue.push(yt("ddddddddddd", "Queued 2"));
        confirm_save_queue_as_playlist(&mut state, &library, &mut toast, "From Queue");
        let playlists = library.list_playlists().unwrap();
        let created = playlists
            .iter()
            .find(|p| p.name == "From Queue")
            .expect("saved queue playlist");
        assert_eq!(created.track_count, 2);
    }

    #[test]
    fn queue_removals_and_clear_can_be_undone() {
        let (mut state, library) = setup();
        let mut toast = None;
        state.replace_queue(vec![yt("a", "A"), yt("b", "B"), yt("c", "C")], 0);

        remove_selected_queue_item(&mut state, &mut toast);
        assert_eq!(state.queue.peek_next().unwrap().title, "B");
        clear_queue(&mut state, &mut toast);
        assert!(state.queue.is_empty());

        undo_last(&mut state, &library, &mut toast);
        assert_eq!(state.queue.len(), 2);
        undo_last(&mut state, &library, &mut toast);
        assert_eq!(state.queue.len(), 3);
        assert_eq!(state.queue.current().unwrap().title, "A");
        undo_last(&mut state, &library, &mut toast);
        assert_eq!(state.toast.as_deref(), Some("Nothing to undo"));

        // A new queue makes older queue removals meaningless.
        clear_queue(&mut state, &mut toast);
        state.replace_queue(vec![yt("x", "X")], 0);
        assert!(state.undo.is_empty());
    }

    #[test]
    fn removed_playlist_entry_returns_to_its_place() {
        let (mut state, library) = setup();
        let mut toast = None;
        let id = library.create_playlist("Mix").unwrap();
        for tr in [yt("a", "A"), yt("b", "B"), yt("c", "C")] {
            library.add_track_to_playlist(id, &tr).unwrap();
        }
        reload_playlists(&library, &mut state);
        let playlist = state.playlists[0].clone();
        open_playlist_view(&library, &mut state, &playlist).unwrap();
        state.pane = Pane::Main;
        state.main_selected = 1;

        remove_selected_playlist_entry(&mut state, &library, &mut toast);
        assert_eq!(state.main_len(), 2);
        undo_last(&mut state, &library, &mut toast);
        let titles: Vec<String> = state
            .current_track_infos()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, ["A", "B", "C"]);
    }

    #[test]
    fn new_playlist_can_start_with_a_track() {
        let (mut state, library) = setup();
        let mut toast = None;
        create_playlist(
            &mut state,
            &library,
            &mut toast,
            "Fresh",
            Some(&yt("a", "A")),
        );
        assert_eq!(state.playlists.len(), 1);
        assert_eq!(state.playlists[0].track_count, 1);
        assert_eq!(state.toast.as_deref(), Some("Added to \"Fresh\": A"));
    }

    #[test]
    fn saving_a_filtered_album_keeps_all_its_tracks() {
        let (mut state, library) = setup();
        let album = AlbumInfo {
            id: "ytm:album".into(),
            title: "Album".into(),
            artist: None,
            year: None,
            cover: None,
            saved: false,
        };
        let tracks = vec![yt("aaaaaaaaaaa", "One"), yt("bbbbbbbbbbb", "Two")];
        state.enter_album(album.clone(), tracks);
        state.view_filter = "two".into();
        state.apply_view_transform();
        assert_eq!(state.main_len(), 1);

        toggle_album_saved(&mut state, &library, &mut None);

        let (_, stored) = library.get_album(&album.id).unwrap().expect("album");
        assert_eq!(stored.len(), 2);
    }

    #[test]
    fn going_back_after_an_undo_shows_the_playlist_as_stored() {
        let (mut state, library) = setup();
        let id = library.create_playlist("Mix").unwrap();
        for (vid, title) in [
            ("aaaaaaaaaaa", "A"),
            ("bbbbbbbbbbb", "B"),
            ("ccccccccccc", "C"),
        ] {
            library.add_track_to_playlist(id, &yt(vid, title)).unwrap();
        }
        reload_playlists(&library, &mut state);
        let pl = state.playlists[0].clone();
        open_playlist_view(&library, &mut state, &pl).unwrap();
        state.pane = Pane::Main;

        remove_selected_playlist_entry(&mut state, &library, &mut None);
        state.push_view(MainView::track_list(
            "Album",
            TrackListKind::Results,
            Vec::new(),
        ));
        undo_last(&mut state, &library, &mut None);
        go_back(&library, &mut state);
        assert_eq!(
            state.selected_row().unwrap().info.title,
            "B",
            "same row as before"
        );
        remove_selected_playlist_entry(&mut state, &library, &mut None);

        let left: Vec<String> = library
            .list_playlist_tracks(id)
            .unwrap()
            .into_iter()
            .map(|t| t.info.title)
            .collect();
        assert_eq!(left, ["A", "C"]);
    }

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
