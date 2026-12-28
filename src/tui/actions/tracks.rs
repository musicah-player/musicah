//! Actions on the selected track.

use crate::i18n;
use crate::library::Library;
use crate::tui::download_pool::EnqueueResult;
use crate::tui::library_views::refresh_favorites_view;
use crate::tui::playback::attach_stored_gain;
use crate::tui::state::{ActivityKind, AppState};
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
            refresh_favorites_view(library, state);
        }
        Err(err) => state.set_toast(format!("{}: {err}", t.toast_db_error)),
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
            match ctx.downloader.enqueue(track.clone()) {
                EnqueueResult::AlreadyQueued => {
                    state.set_toast(t.toast_already_queued_dl);
                }
                EnqueueResult::Enqueued => {
                    if state.pending_downloads.is_empty() {
                        state.download_batch_total = 0;
                        state.download_batch_done = 0;
                        state.download_batch_failed = 0;
                    }
                    state.pending_downloads.insert(track.track_ref.clone());
                    state.download_batch_total += 1;
                    state.set_toast(format!("{}: {}", t.toast_download_queued, track.title));
                }
            }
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
    let activity = state.begin_activity(ActivityKind::Page, message);
    ctx.worker.send_for(activity, Job::GoToArtist { name });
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
