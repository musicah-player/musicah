//! Actions on the selected track.

use crate::i18n;
use crate::library::{AlbumInfo, Library};
use crate::tui::library_views::refresh_current_view;
use crate::tui::playback::attach_stored_gain;
use crate::tui::state::{ActivityKind, AppState, TrackListKind};
use crate::tui::worker::Job;
use crate::types::{TrackInfo, TrackRef};

use super::KeyCtx;

pub(in crate::tui) fn toggle_favorite_selected(state: &mut AppState, library: &Library) {
    let t = i18n::text(state.language);
    let Some(track) = state.selected_track().cloned() else {
        return;
    };
    match library.toggle_favorite(&track) {
        Ok(true) => {
            state.favorite_refs.insert(track.track_ref.clone());
            state.set_toast(format!("{}: {}", t.toast_saved_favorite, track.title));
        }
        Ok(false) => {
            state.favorite_refs.remove(&track.track_ref);
            state.set_toast(format!("{}: {}", t.toast_removed_favorite, track.title));
            if state.track_list_kind() == Some(&TrackListKind::Favorites) {
                let _ = refresh_current_view(library, state);
            }
        }
        Err(err) => state.show_db_error(&err),
    }
}

pub(in crate::tui) fn download_selected(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let Some(mut track) = state.selected_track().cloned() else {
        return;
    };
    match &track.track_ref {
        TrackRef::Local(_) => state.set_toast(t.toast_already_local),
        TrackRef::Http(_) => state.set_toast(t.toast_download_unsupported),
        TrackRef::YouTube(_) | TrackRef::SoundCloud(_) => {
            if state.is_downloading(&track.track_ref) {
                state.set_toast(t.toast_already_queued_dl);
                return;
            }
            let already_on_disk = state
                .downloaded_refs
                .get(&track.track_ref)
                .is_some_and(|p| p.is_file());
            if already_on_disk {
                state.set_toast(t.toast_already_downloaded);
                return;
            }
            state.downloaded_refs.remove(&track.track_ref);
            attach_stored_gain(ctx.library, &mut track, None);
            if state.pending_downloads.is_empty() {
                state.download_batch_total = 0;
                state.download_batch_done = 0;
                state.download_batch_failed = 0;
            }
            state.pending_downloads.insert(track.track_ref.clone());
            state.download_batch_total += 1;
            state.set_toast(format!("{}: {}", t.toast_download_queued, track.title));
            ctx.downloader.enqueue(track);
        }
    }
}

/// The track `v` / `V` act on: highlighted row, else the playing track.
fn go_to_source(state: &AppState, ctx: &KeyCtx<'_>) -> Option<TrackInfo> {
    let status = ctx.engine.status();
    state.inspectable_track(status.track.as_ref()).cloned()
}

/// `v`: open the artist page of the highlighted (or playing) track.
pub(in crate::tui) fn go_to_artist(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let Some(name) = go_to_source(state, ctx)
        .and_then(|tr| tr.artist)
        .filter(|a| !a.trim().is_empty())
    else {
        state.set_toast(t.toast_no_artist_info);
        return;
    };
    let message = format!("{} {name}…", t.busy_finding_artist);
    ctx.start_job(state, ActivityKind::Page, message, Job::GoToArtist { name });
}

/// `V`: open the album of the highlighted (or playing) track.
pub(in crate::tui) fn go_to_album(state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    let t = i18n::text(state.language);
    let Some(track) = go_to_source(state, ctx) else {
        state.set_toast(t.toast_no_album_info);
        return;
    };
    let Some(title) = track.album.clone().filter(|a| !a.trim().is_empty()) else {
        state.set_toast(t.toast_no_album_info);
        return;
    };
    let on_disk = ctx.library.list_local_album(&track).unwrap_or_default();
    // A single file is more likely a song on its own.
    if on_disk.len() > 1 {
        let tracks = on_disk.into_iter().map(|track| track.info).collect();
        state.enter_album(local_album(ctx.library, &track, title), tracks);
        return;
    }
    let message = format!("{} {title}…", t.busy_finding_album);
    let job = Job::GoToAlbum {
        title,
        artist: track.artist,
    };
    ctx.start_job(state, ActivityKind::Page, message, job);
}

fn local_album(library: &Library, track: &TrackInfo, title: String) -> AlbumInfo {
    let artist = track.artist.clone();
    let id = format!("local:{}::{title}", artist.as_deref().unwrap_or_default());
    let known = library.get_album(&id).ok().flatten();
    AlbumInfo {
        id,
        title,
        artist,
        year: None,
        cover: track.cover.clone(),
        saved: known.is_some_and(|(album, _)| album.saved),
    }
}
