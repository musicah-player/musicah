//! Keys while a window is open.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent};

use crate::i18n;
use crate::library::Library;
use crate::tui::library_views::{refresh_playlist_view, reload_playlists};
use crate::tui::state::{ActivityKind, AppState, Overlay};
use crate::tui::worker::Job;

use super::types_text;
use crate::tui::actions::{
    KeyCtx, confirm_delete_playlist, confirm_rename_playlist, confirm_save_queue_as_playlist,
    create_playlist, run_search,
};

pub(super) fn handle_overlay_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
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
                    run_search(state, library, ctx.worker, q, selected_mode);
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
                    create_playlist(state, library, &clean, add_track.as_deref());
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
                    confirm_rename_playlist(state, library, pid, &clean);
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
                    confirm_save_queue_as_playlist(state, library, &clean);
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
                            state.set_toast(msg);
                        }
                        Err(err) => {
                            state.set_toast(format!("{}: {err}", t.toast_db_error));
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
