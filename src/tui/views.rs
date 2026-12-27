//! Loading and refreshing main views from the persistent library.
//!
//! "Load" functions open a section as a *root* view (clearing the drill-down
//! history); "refresh" functions reload the view currently on screen in place,
//! keeping history and a clamped selection.

use crate::catalog::{ArtistPage, ArtistSummary};
use crate::i18n;
use crate::library::{Library, PlaylistSummary};

use super::state::{
    AlbumListKind, AlbumSummary, AppState, ArtistListKind, MainView, TrackListKind, TrackRow,
};

pub(super) fn refresh_library_views(library: &Library, state: &mut AppState) {
    reload_playlists(library, state);
    reload_downloaded_refs(library, state);
    load_favorites_view(library, state);
}

pub(super) fn reload_downloaded_refs(library: &Library, state: &mut AppState) {
    if let Ok(refs) = library.downloaded_refs() {
        state.downloaded_refs = refs;
    }
}

pub(super) fn reload_playlists(library: &Library, state: &mut AppState) {
    if let Ok(playlists) = library.list_playlists() {
        state.set_playlists(playlists);
    }
}

pub(super) fn load_favorites_view(library: &Library, state: &mut AppState) {
    if let Some(rows) = favorite_rows(library, state) {
        let t = i18n::text(state.language);
        state.show_tracks(t.nav_favorites, TrackListKind::Favorites, rows);
    }
}

/// Reloads Favorites in place (e.g. after un-favoriting a row) if it is the
/// current view; always refreshes the favorites cache.
pub(super) fn refresh_favorites_view(library: &Library, state: &mut AppState) {
    let Some(rows) = favorite_rows(library, state) else {
        return;
    };
    if let MainView::TrackList {
        title,
        kind: TrackListKind::Favorites,
        ..
    } = &state.main_view
    {
        let title = title.clone();
        state.refresh_view(MainView::track_list(
            title,
            TrackListKind::Favorites,
            rows,
        ));
    }
}

fn favorite_rows(library: &Library, state: &mut AppState) -> Option<Vec<TrackRow>> {
    let favs = library.list_favorites().ok()?;
    state.set_favorites_cache(&favs);
    Some(TrackRow::from_library_tracks(favs))
}

pub(super) fn load_saved_albums_view(library: &Library, state: &mut AppState) {
    let t = i18n::text(state.language);
    if let Ok(albums) = library.list_saved_albums() {
        let summaries = albums
            .into_iter()
            .map(|info| AlbumSummary { info, tracks: None })
            .collect();
        state.show_albums(t.nav_saved_albums, AlbumListKind::Saved, summaries);
    }
}

pub(super) fn load_library_artists_view(library: &Library, state: &mut AppState) {
    let t = i18n::text(state.language);
    if let Ok(artists) = library.list_library_artists() {
        let summaries = artists
            .into_iter()
            .map(|a| {
                let subtitle = match (a.album_count, a.track_count) {
                    (0, tc) => Some(t.tracks(tc)),
                    (ac, 0) => Some(t.albums(ac)),
                    (ac, tc) => Some(format!("{} · {}", t.albums(ac), t.tracks(tc))),
                };
                ArtistSummary {
                    id: format!("local:{}", a.name),
                    name: a.name,
                    subtitle,
                    cover: a.cover,
                }
            })
            .collect();
        state.show_artists(t.nav_artists, ArtistListKind::Library, summaries);
    }
}

/// Opens a local/library artist page showing all saved/local tracks and saved
/// albums for `artist` without hitting the network.
pub(super) fn open_library_artist_view(
    library: &Library,
    state: &mut AppState,
    artist: ArtistSummary,
) {
    let top_songs = library
        .list_tracks_by_artist(&artist.name)
        .unwrap_or_default()
        .into_iter()
        .map(|tr| tr.info)
        .collect();
    let albums = library
        .list_albums_by_artist(&artist.name)
        .unwrap_or_default();
    let page = ArtistPage {
        artist,
        top_songs,
        albums,
        singles: Vec::new(),
        more_songs: None,
        more_albums: None,
        more_singles: None,
    };
    state.push_view(MainView::artist(page));
}

pub(super) fn load_recently_played_view(library: &Library, state: &mut AppState) {
    let t = i18n::text(state.language);
    if let Ok(tracks) = library.list_recently_played(100) {
        state.show_tracks(
            t.nav_recently_played,
            TrackListKind::RecentlyPlayed,
            TrackRow::from_library_tracks(tracks),
        );
    }
}

pub(super) fn load_most_played_view(library: &Library, state: &mut AppState) {
    let t = i18n::text(state.language);
    if let Ok(tracks) = library.list_most_played(100) {
        state.show_tracks(
            t.nav_most_played,
            TrackListKind::MostPlayed,
            TrackRow::from_library_tracks(tracks),
        );
    }
}

pub(super) fn load_local_files_view(library: &Library, state: &mut AppState) {
    let t = i18n::text(state.language);
    if let Ok(tracks) = library.list_local_tracks() {
        state.show_tracks(
            t.nav_local_files,
            TrackListKind::LocalFiles,
            TrackRow::from_library_tracks(tracks),
        );
    }
}

pub(super) fn is_local_files_view(state: &AppState) -> bool {
    matches!(state.track_list_kind(), Some(TrackListKind::LocalFiles))
}

/// Reloads Local Files in place (e.g. after a download completes).
pub(super) fn refresh_local_files_view(library: &Library, state: &mut AppState) {
    if !is_local_files_view(state) {
        return;
    }
    let t = i18n::text(state.language);
    if let Ok(tracks) = library.list_local_tracks() {
        state.refresh_view(MainView::track_list(
            t.nav_local_files,
            TrackListKind::LocalFiles,
            TrackRow::from_library_tracks(tracks),
        ));
    }
}

pub(super) fn playlist_title(name: &str) -> String {
    format!("☰ {name}")
}

fn playlist_rows(library: &Library, playlist_id: i64) -> crate::Result<Vec<TrackRow>> {
    Ok(library
        .list_playlist_entries(playlist_id)?
        .into_iter()
        .map(|(position, track)| TrackRow::playlist_entry(position, track))
        .collect())
}

/// Opens a playlist as a root view.
pub(super) fn open_playlist_view(
    library: &Library,
    state: &mut AppState,
    playlist: &PlaylistSummary,
) -> crate::Result<()> {
    let rows = playlist_rows(library, playlist.id)?;
    state.show_tracks(
        playlist_title(&playlist.name),
        TrackListKind::Playlist { id: playlist.id },
        rows,
    );
    Ok(())
}

/// Reloads the playlist currently on screen in place.
pub(super) fn refresh_playlist_view(library: &Library, state: &mut AppState) -> crate::Result<()> {
    let MainView::TrackList {
        title,
        kind: TrackListKind::Playlist { id },
        ..
    } = &state.main_view
    else {
        return Ok(());
    };
    let (title, id) = (title.clone(), *id);
    let rows = playlist_rows(library, id)?;
    state.refresh_view(MainView::track_list(
        title,
        TrackListKind::Playlist { id },
        rows,
    ));
    Ok(())
}

/// True if the playlist is on screen or anywhere in the drill-down history.
pub(super) fn playlist_is_visible(state: &AppState, playlist_id: i64) -> bool {
    let is_it = |view: &MainView| {
        matches!(
            view,
            MainView::TrackList {
                kind: TrackListKind::Playlist { id },
                ..
            } if *id == playlist_id
        )
    };
    is_it(&state.main_view) || state.nav_stack.iter().any(|s| is_it(&s.view))
}
