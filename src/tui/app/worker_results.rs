//! What the background work brings back.

use std::collections::HashSet;
use std::slice;
use std::time::Instant;

use crate::Error;
use crate::catalog::{AlbumWithTracks, ArtistPage, ArtistSummary};
use crate::engine::Command;
use crate::i18n::Text;
use crate::library::{AlbumInfo, Library};
use crate::logging;
use crate::track_details::TrackDetails;
use crate::tui::actions;
use crate::tui::library_views::{
    self, refresh_local_files_view, reload_downloaded_refs, reload_playlists,
};
use crate::tui::playback::{failure_message, limited_message};
use crate::tui::state::{
    ActivityKind, AlbumListKind, ArtistListKind, ArtistSection, MainView, Overlay, Pane,
    SearchMode, TrackListKind, TrackRow,
};
use crate::tui::worker::{ArtistMore, Failure, JobResult, NotFoundKind, Reply};
use crate::types::{MediaRequest, TrackInfo, TrackRef};

use super::App;

fn results_title(mode: SearchMode, query: &str, t: &Text) -> String {
    format!("{} — {query}", mode.label(t))
}

impl App {
    pub(super) fn on_reply(&mut self, Reply { activity, result }: Reply) {
        let finished = self.state.finish_activity(activity);
        if result.is_wanted_only_by_user() && finished.is_none() {
            return;
        }
        // For library changes: whether to show them right away.
        let awaited = finished == Some(ActivityKind::Library);
        let t = self.text();
        match result {
            JobResult::Resolved {
                generation,
                request,
            } => self.on_resolved(generation, request),
            JobResult::ResolveError { generation, error } => {
                if let Some((track_ref, outcome)) =
                    self.play_ctrl
                        .on_resolve_error(generation, error, Instant::now())
                {
                    self.worker.invalidate_cache(&track_ref);
                    self.on_play_failure(outcome);
                }
            }
            JobResult::PreResolved { request } => self.on_preresolved(request),
            JobResult::Refreshed(Ok(())) => {
                if self.mid_refreshes > 1 {
                    self.state.set_toast(t.toast_stream_refreshed);
                }
            }
            JobResult::Refreshed(Err(err)) => {
                let source = self.active_ref.as_ref().map(TrackRef::kind);
                if let Some(source) = source {
                    self.pause_guesses(source, &err);
                }
                let message = match (&err, source) {
                    (Error::Limited(_), Some(source)) => limited_message(source, t),
                    _ => format!("{}: {err}", t.toast_refresh_failed),
                };
                self.state.set_toast(message);
            }
            JobResult::LookAheadFailed { source, error } => self.pause_guesses(source, &error),
            JobResult::SongsFound {
                mode,
                query,
                tracks,
            } => self.show_songs(mode, &query, tracks),
            JobResult::SoundCloudFound { number, tracks } => {
                self.state
                    .extend_results(number, TrackRow::from_infos(tracks));
            }
            JobResult::AlbumListFound { query, albums } => self.show_albums(&query, albums),
            JobResult::ArtistListFound { query, artists } => self.show_artists(&query, artists),
            JobResult::AlbumFetched(full) => self.open_album(full),
            JobResult::ArtistFetched(page) => self.open_artist(*page),
            JobResult::ArtistMoreFetched {
                artist_id,
                section,
                more,
            } => self.extend_artist(&artist_id, section, more),
            JobResult::AlbumForQueue {
                full,
                play_next,
                shuffle_play,
            } => self.queue_album(full, play_next, shuffle_play),
            JobResult::NotFound(NotFoundKind::Artist) => {
                self.state.set_toast(t.toast_artist_not_found);
            }
            JobResult::NotFound(NotFoundKind::Album) => {
                self.state.set_toast(t.toast_album_not_found);
            }
            JobResult::TrackDetailsFetched { track_ref, details } => {
                self.show_track_details(&track_ref, details);
            }
            JobResult::LocalScanned { tracks, errors } => self.on_scanned(tracks, errors, awaited),
            JobResult::PlaylistImported {
                id,
                name,
                tracks,
                skipped,
            } => {
                reload_playlists(&self.library, &mut self.state);
                let playlist = self.state.playlists.iter().find(|p| p.id == id).cloned();
                if awaited && let Some(playlist) = playlist {
                    let _ = library_views::open_playlist_view(
                        &self.library,
                        &mut self.state,
                        &playlist,
                    );
                    self.state.pane = Pane::Main;
                }
                let msg = format!(
                    "{} \"{name}\": {} ({skipped} {})",
                    t.toast_imported,
                    t.tracks(tracks),
                    t.toast_imported_skipped
                );
                self.state.set_toast(msg);
            }
            JobResult::SongFound {
                playlist_id,
                position,
                answer,
            } => self.on_song_found(playlist_id, position, answer),
            JobResult::Failed(what, error) => self.report_failure(what, &error),
        }
    }

    fn on_resolved(&mut self, generation: u64, request: Box<MediaRequest>) {
        if self.play_ctrl.on_resolved(generation) {
            self.active_ref = Some(request.info.track_ref.clone());
            // A resumed track stays silent until it is at its position.
            self.engine.send(Command::Load {
                id: generation,
                request,
                paused: self.play_ctrl.start_at.is_some(),
            });
        }
    }

    fn on_preresolved(&mut self, request: Box<MediaRequest>) {
        // Only if it is still the next track in the queue.
        let still_next = self
            .state
            .queue
            .peek_next()
            .is_some_and(|tr| tr.track_ref == request.info.track_ref);
        if still_next && self.preload_for.as_ref() == Some(&request.info.track_ref) {
            self.engine.send(Command::Preload(request));
        }
    }

    fn show_songs(&mut self, mode: SearchMode, query: &str, tracks: Vec<TrackInfo>) {
        let t = self.text();
        let count = tracks.len();
        let title = results_title(mode, query, t);
        let from_soundcloud =
            |track: &TrackInfo| matches!(track.track_ref, TrackRef::SoundCloud(_));
        if mode == SearchMode::BestAll && count > 0 && !tracks.iter().any(from_soundcloud) {
            let number = self
                .worker
                .search_soundcloud_too(query.to_owned(), tracks.clone());
            self.state.awaiting_soundcloud = Some((number, title.clone()));
        }
        self.state
            .show_tracks(title, TrackListKind::Results, TrackRow::from_infos(tracks));
        self.state.pane = Pane::Main;
        self.state
            .set_toast(format!("{}: {count}", t.toast_found_tracks));
    }

    fn show_albums(&mut self, query: &str, mut albums: Vec<AlbumInfo>) {
        let t = self.text();
        let count = albums.len();
        mark_saved_albums(&self.library, &mut albums);
        let title = results_title(SearchMode::YouTubeMusicAlbums, query, t);
        self.state
            .show_albums(title, AlbumListKind::Results, albums);
        self.state.pane = Pane::Main;
        self.state
            .set_toast(format!("{}: {count}", t.toast_found_albums));
    }

    fn show_artists(&mut self, query: &str, artists: Vec<ArtistSummary>) {
        let t = self.text();
        let count = artists.len();
        let title = results_title(SearchMode::YouTubeMusicArtists, query, t);
        self.state
            .show_artists(title, ArtistListKind::Results, artists);
        self.state.pane = Pane::Main;
        self.state
            .set_toast(format!("{}: {count}", t.toast_found_artists));
    }

    fn open_album(&mut self, mut full: AlbumWithTracks) {
        mark_saved_albums(&self.library, slice::from_mut(&mut full.album));
        let _ = self.library.upsert_album(&full.album, &full.tracks);
        self.state.enter_album(full.album, full.tracks);
    }

    fn open_artist(&mut self, mut page: ArtistPage) {
        mark_saved_albums(&self.library, &mut page.albums);
        mark_saved_albums(&self.library, &mut page.singles);
        self.state.push_view(MainView::artist(page));
        self.state.pane = Pane::Main;
    }

    /// Puts the whole list in the place of a "Show all" row.
    fn extend_artist(
        &mut self,
        artist_id: &str,
        section: ArtistSection,
        more: crate::Result<ArtistMore>,
    ) {
        let more = match more {
            Ok(ArtistMore::Albums(mut albums)) => {
                mark_saved_albums(&self.library, &mut albums);
                ArtistMore::Albums(albums)
            }
            Ok(songs) => songs,
            Err(error) => {
                // Give the "Show all" row back.
                self.state.update_artist_page(artist_id, section, |_| {});
                self.report_failure(Failure::Artist, &error);
                return;
            }
        };
        self.state
            .update_artist_page(artist_id, section, |page| match (section, more) {
                (ArtistSection::TopSongs, ArtistMore::Songs(songs)) => {
                    if !songs.is_empty() {
                        page.top_songs = songs;
                    }
                    page.more_songs = None;
                }
                (ArtistSection::Albums, ArtistMore::Albums(albums)) => {
                    if !albums.is_empty() {
                        page.albums = albums;
                    }
                    page.more_albums = None;
                }
                (ArtistSection::Singles, ArtistMore::Albums(albums)) => {
                    if !albums.is_empty() {
                        page.singles = albums;
                    }
                    page.more_singles = None;
                }
                _ => {}
            });
    }

    fn report_failure(&mut self, what: Failure, error: &Error) {
        logging::warn("worker", &format!("{what:?} failed: {error}"));
        self.state
            .set_toast(failure_message(what, error, self.text()));
    }

    fn queue_album(&mut self, full: AlbumWithTracks, play_next: bool, shuffle_play: bool) {
        let t = self.text();
        let album = full.album;
        let _ = self.library.upsert_album(&album, &full.tracks);
        let count = full.tracks.len();
        if shuffle_play {
            if let Some(first) = self.state.replace_queue_shuffled(full.tracks) {
                self.state
                    .set_toast(format!("{}: {}", t.toast_shuffle_playing, album.title));
                self.start_track(first);
            }
        } else {
            actions::enqueue_tracks(&mut self.state, full.tracks, play_next);
            actions::album_queued_toast(&mut self.state, &album.title, count, play_next);
        }
    }

    fn show_track_details(&mut self, track_ref: &TrackRef, fetched: Result<TrackDetails, String>) {
        if let Overlay::TrackInfo {
            track,
            details,
            loading,
            error,
            ..
        } = &mut self.state.overlay
            && track.track_ref == *track_ref
        {
            *loading = false;
            match fetched {
                Ok(d) => *details = Some(Box::new(d)),
                Err(err) => *error = Some(err),
            }
        }
    }

    fn on_scanned(&mut self, tracks: usize, errors: usize, awaited: bool) {
        let t = self.text();
        reload_downloaded_refs(&self.library, &mut self.state);
        if awaited {
            library_views::load_local_files_view(&self.library, &mut self.state);
        } else {
            refresh_local_files_view(&self.library, &mut self.state);
        }
        let mut msg = format!("{}: {tracks}", t.toast_scan_done);
        if errors > 0 {
            msg.push_str(&format!(" ({errors} {})", t.errors_word));
        }
        self.state.set_toast(msg);
    }
}

/// Marks the albums saved in the library: the online pages do not know it.
fn mark_saved_albums(library: &Library, albums: &mut [AlbumInfo]) {
    let saved = library.list_saved_albums().unwrap_or_default();
    let saved: HashSet<String> = saved.into_iter().map(|album| album.id).collect();
    for album in albums {
        album.saved = saved.contains(&album.id);
    }
}
