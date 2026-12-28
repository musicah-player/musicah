//! Actions on albums.

use crate::i18n;
use crate::library::{AlbumInfo, Library};
use crate::tui::state::{
    ActivityKind, AlbumListKind, AppState, ArtistEntry, MainView, TrackListKind,
};
use crate::tui::worker::Job;
use crate::types::TrackInfo;

use super::KeyCtx;

/// Opens an album's tracklist: from memory or the library if known, else
/// fetched in the background (`JobResult::AlbumFetched`).
pub(super) fn open_album(state: &mut AppState, ctx: &mut KeyCtx<'_>, info: AlbumInfo) {
    let t = i18n::text(state.language);
    if let Ok(Some((album, lib_tracks))) = ctx.library.get_album(&info.id)
        && !lib_tracks.is_empty()
    {
        let tracks: Vec<TrackInfo> = lib_tracks.into_iter().map(|tr| tr.info).collect();
        state.enter_album(album, tracks);
    } else {
        let message = format!("{} {}…", t.busy_opening_album, info.title);
        let job = Job::FetchAlbum { browse_id: info.id };
        ctx.start_job(state, ActivityKind::Page, message, job);
    }
}

/// Appends (or plays next) a whole album, in album order.
pub(in crate::tui) fn enqueue_tracks(
    state: &mut AppState,
    tracks: Vec<TrackInfo>,
    play_next: bool,
) {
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

pub(in crate::tui) fn album_queued_toast(
    state: &mut AppState,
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
    state.set_toast(format!("{prefix}: {title} ({})", t.tracks(count)));
}

/// `a` / `A` / `Z` on an album row: uses the known tracklist or fetches it first.
pub(in crate::tui) fn enqueue_album(
    state: &mut AppState,
    ctx: &mut KeyCtx<'_>,
    info: AlbumInfo,
    play_next: bool,
    shuffle_play: bool,
) {
    let t = i18n::text(state.language);
    let known = ctx
        .library
        .get_album(&info.id)
        .ok()
        .flatten()
        .map(|(_, tracks)| {
            tracks
                .into_iter()
                .map(|track| track.info)
                .collect::<Vec<_>>()
        })
        .filter(|tracks| !tracks.is_empty());
    match known {
        Some(tracks) => {
            let count = tracks.len();
            if shuffle_play {
                if let Some(first) = state.replace_queue_shuffled(tracks) {
                    state.set_toast(format!("{}: {}", t.toast_shuffle_playing, info.title));
                    ctx.start_track(state, first);
                }
            } else {
                enqueue_tracks(state, tracks, play_next);
                album_queued_toast(state, &info.title, count, play_next);
            }
        }
        None => {
            let message = format!("{} {}…", t.busy_opening_album, info.title);
            let kind = if shuffle_play {
                ActivityKind::Play
            } else {
                ActivityKind::Background
            };
            let job = Job::FetchAlbumForQueue {
                album: info,
                play_next,
                shuffle_play,
            };
            ctx.start_job(state, kind, message, job);
        }
    }
}

/// `b`: saves the highlighted album, or the one that is open; or removes it.
pub(in crate::tui) fn toggle_saved(state: &mut AppState, library: &Library) {
    let t = i18n::text(state.language);
    let (mut album, tracks) = match (state.highlighted_album(), &state.main_view) {
        (Some(album), _) => (album.clone(), Vec::new()),
        (
            None,
            MainView::TrackList {
                kind: TrackListKind::Album(album),
                all_rows,
                ..
            },
        ) => {
            let tracks = all_rows.iter().map(|row| row.info.clone()).collect();
            (album.clone(), tracks)
        }
        _ => return,
    };
    let stored = library.get_album(&album.id).ok().flatten();
    album.saved = !stored
        .as_ref()
        .map_or(album.saved, |(stored, _)| stored.saved);
    let result = match stored {
        Some(_) => library.set_album_saved(&album.id, album.saved).map(drop),
        None => library.upsert_album(&album, &tracks),
    };
    if let Err(err) = result {
        return state.show_db_error(&err);
    }
    mark_album_saved(state, &album.id, album.saved);
    let prefix = if album.saved {
        t.toast_saved_album
    } else {
        t.toast_removed_album
    };
    state.set_toast(format!("{prefix}: {}", album.title));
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
                all_albums.retain(|a| a.id != album_id);
                albums.retain(|a| a.id != album_id);
                state.main_selected = state.main_selected.min(albums.len().saturating_sub(1));
            } else {
                for album in all_albums.iter_mut().chain(albums) {
                    if album.id == album_id {
                        album.saved = saved;
                    }
                }
            }
        }
        MainView::TrackList {
            kind: TrackListKind::Album(album),
            ..
        } if album.id == album_id => album.saved = saved,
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
