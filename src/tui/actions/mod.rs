//! What the user can do, whatever key asks for it.
//!
//! Actions that only need the state and the library take just those, so that
//! they can be tested without a terminal, an engine or other threads.

mod albums;
mod list;
mod playlists;
mod queue;
mod settings;
mod tracks;

pub(super) use albums::{album_queued_toast, enqueue_tracks, toggle_saved};
pub(super) use list::{change_sort, go_back_or_clear_filter, open_filter, toggle_offline_only};
pub(super) use playlists::{
    add_to_playlist, close_import_report, confirm_delete_playlist, confirm_rename_playlist,
    confirm_save_queue_as_playlist, create_playlist, import_chosen_songs, import_playlist,
    open_playlist_picker, remove_selected_playlist_entry, reorder_playlist_entry,
    request_delete_playlist, request_rename_playlist,
};
pub(super) use queue::{
    clear_queue, enqueue_selected, move_queue_item, remove_selected_queue_item, request_save_queue,
    shuffle_play_selection, undo_last,
};
pub(super) use settings::{assign_key, change_setting, list_audio_outputs, reset_key, save_folder};
pub(super) use tracks::{download_selected, go_to_album, go_to_artist, toggle_favorite_selected};

use std::path::Path;

use crate::config::Config;
use crate::covers::{CoverLoader, CoverSlot};
use crate::engine::Engine;
use crate::i18n::{self, Language};
use crate::library::Library;
use crate::tui::download_pool::Downloader;
use crate::tui::library_views::{
    load_favorites_view, load_library_artists_view, load_local_files_view, load_most_played_view,
    load_recently_played_view, load_saved_albums_view, open_library_artist_view,
    open_playlist_view,
};
use crate::tui::play_control::PlayControl;
use crate::tui::state::{
    ActivityKind, AlbumListKind, AppState, ArtistEntry, ArtistSection, MainView, NavItem, Pane,
    SearchMode, TrackListKind, TrackRow,
};
use crate::tui::ui::CoverProtocols;
use crate::tui::worker::{Job, Worker};

use albums::open_album;

/// Everything a key press may need besides the [`AppState`] itself.
pub(in crate::tui) struct KeyCtx<'a> {
    pub engine: &'a Engine,
    pub library: &'a Library,
    pub worker: &'a Worker,
    pub downloader: &'a Downloader,
    pub covers: &'a CoverLoader,
    pub cover_protocols: &'a mut CoverProtocols,
    pub config: &'a Config,
    pub config_path: &'a Path,
    pub play_ctrl: &'a mut PlayControl,
    pub session_language_override: &'a mut Option<Language>,
}

impl KeyCtx<'_> {
    /// Sends a job to the background, announced by `message` until it is done.
    fn start_job(&self, state: &mut AppState, kind: ActivityKind, message: String, job: Job) {
        let activity = state.begin_activity(kind, message);
        self.worker.send_for(activity, job);
    }
}

pub(super) fn switch_language(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let next_lang = state.language.toggle();
    state.language = next_lang;
    *ctx.session_language_override = Some(next_lang);
    state.retitle_standard_views();
    let nt = i18n::text(next_lang);
    state.set_toast(format!(
        "{}: {}",
        nt.toast_language_changed,
        next_lang.native_name()
    ));
}

/// Track info modal (metrics, enlarged cover, credits).
pub(super) fn open_track_info(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let status = ctx.engine.status();
    let Some(mut track) = state.inspectable_track(status.track.as_ref()).cloned() else {
        state.set_toast(t.toast_no_track_selected);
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

pub(super) fn open_search(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    state.open_search();
    ctx.worker.send(Job::Connect);
}

pub(super) fn run_search(
    state: &mut AppState,
    ctx: &mut KeyCtx<'_>,
    query: String,
    mode: SearchMode,
) {
    let t = i18n::text(state.language);
    let (busy, job) = match mode {
        SearchMode::Library => return search_library(state, ctx.library, &query),
        SearchMode::BestAll => {
            let local_tracks = ctx.library.list_local_tracks().unwrap_or_default();
            let job = Job::SearchBest {
                query: query.clone(),
                local_tracks: local_tracks.into_iter().map(|track| track.info).collect(),
            };
            (t.busy_searching_best, job)
        }
        SearchMode::YouTubeMusicAlbums => (
            t.busy_searching_albums,
            Job::SearchAlbums {
                query: query.clone(),
            },
        ),
        SearchMode::YouTubeMusicArtists => (
            t.busy_searching_artists,
            Job::SearchArtists {
                query: query.clone(),
            },
        ),
        mode => (
            t.busy_searching,
            Job::SearchSongs {
                query: query.clone(),
                mode,
            },
        ),
    };
    let message = format!("{busy} \"{query}\"…");
    ctx.start_job(state, ActivityKind::Page, message, job);
}

fn search_library(state: &mut AppState, library: &Library, query: &str) {
    let t = i18n::text(state.language);
    let title = format!("{}: {query}", t.library_search_prefix);
    let tracks = match library.search_tracks(query, 100) {
        Ok(tracks) => tracks,
        Err(err) => return state.show_db_error(&err),
    };
    let albums = library.search_albums(query, 30).unwrap_or_default();
    if tracks.is_empty() && !albums.is_empty() {
        let count = albums.len();
        state.show_albums(title, AlbumListKind::Results, albums);
        state.set_toast(format!("{}: {count}", t.toast_found_albums));
    } else {
        let count = tracks.len();
        let rows = TrackRow::from_library_tracks(tracks);
        state.show_tracks(title, TrackListKind::Results, rows);
        state.set_toast(format!("{}: {count}", t.toast_found_tracks_library));
    }
    state.pane = Pane::Main;
}

/// Opens a Library entry in the Main pane.
pub(super) fn open_nav_item(state: &mut AppState, ctx: &mut KeyCtx<'_>, item: NavItem) {
    let library = ctx.library;
    match item {
        NavItem::Favorites => load_favorites_view(library, state),
        NavItem::SavedAlbums => load_saved_albums_view(library, state),
        NavItem::Artists => load_library_artists_view(library, state),
        NavItem::LocalFiles => load_local_files_view(library, state),
        NavItem::RecentlyPlayed => load_recently_played_view(library, state),
        NavItem::MostPlayed => load_most_played_view(library, state),
        NavItem::Search => return open_search(state, ctx),
        NavItem::Playlist(playlist) => {
            if let Err(err) = open_playlist_view(library, state, &playlist) {
                return state.show_db_error(&err);
            }
        }
    }
    state.pane = Pane::Main;
}

pub(super) fn activate_selection(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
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
                    state.let_queue_follow(state.whole_playlist_shown());
                    ctx.start_track(state, first);
                }
            }
            MainView::AlbumList { albums, .. } => {
                let Some(chosen) = albums.get(state.main_selected).cloned() else {
                    return;
                };
                open_album(state, ctx, chosen);
            }
            MainView::ArtistList { artists, .. } => {
                let Some(artist) = artists.get(state.main_selected).cloned() else {
                    return;
                };
                if artist.id.starts_with("local:") {
                    open_library_artist_view(library, state, artist);
                } else {
                    let message = format!("{} {}…", t.busy_opening_artist, artist.name);
                    let job = Job::FetchArtist {
                        browse_id: artist.id,
                    };
                    ctx.start_job(state, ActivityKind::Page, message, job);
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
                            ctx.start_track(state, first);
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
                        ctx.start_job(state, ActivityKind::Background, message, job);
                    }
                }
            }
        },
        Pane::Queue => {
            state.abandon_play();
            if let Some(track) = state.queue.select(state.queue_selected).cloned() {
                ctx.start_track(state, track);
            }
        }
    }
}

/// Looks for new, changed and deleted files in the music folder.
pub(in crate::tui) fn scan_music(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let dir = ctx.config.music_dir.clone();
    let message = format!("{} {}…", t.busy_scanning, dir.display());
    ctx.start_job(
        state,
        ActivityKind::Library,
        message,
        Job::ScanLocal { dir },
    );
}

#[cfg(test)]
mod tests;
