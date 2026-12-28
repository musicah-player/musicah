//! What the background work brings back.

use std::time::Instant;

use crate::catalog::{AlbumWithTracks, ArtistPage, ArtistSummary};
use crate::engine::Command;
use crate::library::{AlbumInfo, Library};
use crate::logging;
use crate::track_details::TrackDetails;
use crate::tui::actions;
use crate::tui::library_views::{
    self, refresh_local_files_view, reload_downloaded_refs, reload_playlists,
};
use crate::tui::state::{
    ActivityKind, AlbumListKind, AlbumSummary, ArtistListKind, ArtistSection, MainView, Overlay,
    Pane, SearchMode, TrackListKind, TrackRow,
};
use crate::tui::worker::{ArtistMore, JobResult, NotFoundKind, Reply};
use crate::types::{MediaRequest, TrackInfo, TrackRef};

use super::App;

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
            JobResult::Refreshed(Ok(())) => self.state.set_toast(t.toast_stream_refreshed),
            JobResult::Refreshed(Err(err)) => {
                self.state
                    .set_toast(format!("{}: {err}", t.toast_refresh_failed));
            }
            JobResult::SongsFound {
                mode,
                query,
                tracks,
            } => self.show_songs(mode, &query, tracks),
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
            JobResult::Error(message) => {
                logging::warn("worker", &message);
                self.state.set_toast(message);
            }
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
        let title = format!("{} — {query}", mode.label(self.state.language));
        self.state
            .show_tracks(title, TrackListKind::Results, TrackRow::from_infos(tracks));
        self.state.pane = Pane::Main;
        self.state
            .set_toast(format!("{}: {count}", t.toast_found_tracks));
    }

    fn show_albums(&mut self, query: &str, albums: Vec<AlbumInfo>) {
        let t = self.text();
        let count = albums.len();
        let summaries: Vec<AlbumSummary> = albums
            .into_iter()
            .map(|mut info| {
                if let Ok(Some((stored, _))) = self.library.get_album(&info.id) {
                    info.saved = stored.saved;
                }
                AlbumSummary { info, tracks: None }
            })
            .collect();
        let title = format!(
            "{} — {query}",
            SearchMode::YouTubeMusicAlbums.label(self.state.language)
        );
        self.state
            .show_albums(title, AlbumListKind::Results, summaries);
        self.state.pane = Pane::Main;
        self.state
            .set_toast(format!("{}: {count}", t.toast_found_albums));
    }

    fn show_artists(&mut self, query: &str, artists: Vec<ArtistSummary>) {
        let t = self.text();
        let count = artists.len();
        let title = format!(
            "{} — {query}",
            SearchMode::YouTubeMusicArtists.label(self.state.language)
        );
        self.state
            .show_artists(title, ArtistListKind::Results, artists);
        self.state.pane = Pane::Main;
        self.state
            .set_toast(format!("{}: {count}", t.toast_found_artists));
    }

    fn open_album(&mut self, full: AlbumWithTracks) {
        let saved = self
            .library
            .get_album(&full.album.id)
            .ok()
            .flatten()
            .is_some_and(|(a, _)| a.saved);
        let mut album = full.album;
        album.saved = saved;
        let _ = self.library.upsert_album(&album, &full.tracks);
        self.state.enter_album(album, full.tracks);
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
        more: Result<ArtistMore, String>,
    ) {
        let more = match more {
            Ok(ArtistMore::Albums(mut albums)) => {
                mark_saved_albums(&self.library, &mut albums);
                ArtistMore::Albums(albums)
            }
            Ok(songs) => songs,
            Err(msg) => {
                // Give the "Show all" row back.
                self.state.update_artist_page(artist_id, section, |_| {});
                logging::warn("worker", &msg);
                self.state.set_toast(msg);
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

    fn queue_album(&mut self, full: AlbumWithTracks, play_next: bool, shuffle_play: bool) {
        let t = self.text();
        let mut album = full.album;
        album.saved = self
            .library
            .get_album(&album.id)
            .ok()
            .flatten()
            .is_some_and(|(a, _)| a.saved)
            || album.saved;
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

/// Marks albums already saved in the library (artist pages do not know it).
fn mark_saved_albums(library: &Library, albums: &mut [AlbumInfo]) {
    for album in albums {
        if let Ok(Some((stored, _))) = library.get_album(&album.id) {
            album.saved = stored.saved;
        }
    }
}
