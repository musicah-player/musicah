//! What the user can do, whatever key asks for it.
//!
//! Actions that only need the state and the library take just those, so that
//! they can be tested without a terminal, an engine or other threads.

mod albums;
mod list;
mod playlists;
mod queue;
mod tracks;

pub(super) use albums::{album_queued_toast, enqueue_tracks, toggle_saved};
pub(super) use list::{change_sort, go_back_or_clear_filter, open_filter, toggle_offline_only};
pub(super) use playlists::{
    confirm_delete_playlist, confirm_rename_playlist, confirm_save_queue_as_playlist,
    create_playlist, open_playlist_picker, remove_selected_playlist_entry, reorder_playlist_entry,
    request_delete_playlist, request_rename_playlist,
};
pub(super) use queue::{
    clear_queue, enqueue_selected, move_queue_item, remove_selected_queue_item, request_save_queue,
    shuffle_play_selection, undo_last,
};
pub(super) use tracks::{download_selected, go_to_album, go_to_artist, toggle_favorite_selected};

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
use crate::tui::playback::start_track;
use crate::tui::state::{
    ActivityKind, AlbumListKind, AlbumSummary, AppState, ArtistEntry, ArtistSection, MainView,
    NavItem, Pane, SearchMode, TrackListKind, TrackRow,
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
    pub play_ctrl: &'a mut PlayControl,
    pub session_language_override: &'a mut Option<Language>,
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

pub(super) fn run_search(
    state: &mut AppState,
    library: &Library,
    worker: &Worker,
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
                    state.set_toast(format!("{}: {count}", t.toast_found_albums));
                }
                Ok(found) => {
                    let count = found.len();
                    state.show_tracks(
                        format!("{}: {q}", t.library_search_prefix),
                        TrackListKind::Results,
                        TrackRow::from_library_tracks(found),
                    );
                    state.pane = Pane::Main;
                    state.set_toast(format!("{}: {count}", t.toast_found_tracks_library));
                }
                Err(err) => state.set_toast(format!("{}: {err}", t.toast_db_error)),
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
pub(super) fn open_nav_item(state: &mut AppState, ctx: &mut KeyCtx<'_>, item: NavItem) {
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
                state.set_toast(format!("{}: {err}", t.toast_db_error));
            }
        },
    }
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

/// Looks for new, changed and deleted files in the music folder.
pub(in crate::tui) fn scan_music(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let dir = ctx.config.music_dir.clone();
    let message = format!("{} {}…", t.busy_scanning, dir.display());
    let activity = state.begin_activity(ActivityKind::Library, message);
    ctx.worker.send_for(activity, Job::ScanLocal { dir });
}

#[cfg(test)]
mod tests;
