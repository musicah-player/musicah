//! Actions on albums.

use crate::i18n;
use crate::library::{AlbumInfo, Library};
use crate::tui::playback::start_track;
use crate::tui::state::{
    ActivityKind, AlbumListKind, AppState, ArtistEntry, MainView, TrackListKind,
};
use crate::tui::worker::Job;
use crate::types::TrackInfo;

use super::KeyCtx;

/// `b` on an album tracklist: save / unsave the album.
pub(in crate::tui) fn toggle_album_saved(state: &mut AppState, library: &Library) {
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
            state.set_toast(msg);
        }
        Err(err) => state.set_toast(format!("{}: {err}", t.toast_db_error)),
    }
}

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
        let activity = state.begin_activity(ActivityKind::Page, message);
        ctx.worker
            .send_for(activity, Job::FetchAlbum { browse_id: info.id });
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
                    state.set_toast(format!("{}: {}", t.toast_shuffle_playing, info.title));
                    start_track(ctx.library, ctx.worker, state, ctx.play_ctrl, first);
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
pub(in crate::tui) fn toggle_highlighted_album_saved(state: &mut AppState, library: &Library) {
    let t = i18n::text(state.language);
    let Some((info, tracks)) = state.highlighted_album() else {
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
        state.set_toast(format!("{}: {err}", t.toast_db_error));
        return;
    }
    mark_album_saved(state, &info.id, new_saved);
    let prefix = if new_saved {
        t.toast_saved_album
    } else {
        t.toast_removed_album
    };
    state.set_toast(format!("{prefix}: {}", info.title));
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

/// Saves the highlighted album, or the one that is open; or removes it.
pub(in crate::tui) fn toggle_saved(state: &mut AppState, library: &Library) {
    if state.highlighted_album().is_some() {
        toggle_highlighted_album_saved(state, library);
    } else {
        toggle_album_saved(state, library);
    }
}
