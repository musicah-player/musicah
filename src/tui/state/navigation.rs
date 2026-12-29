//! Moving between views, and keeping them up to date.

use std::iter;

use crate::catalog::{ArtistPage, ArtistSummary};
use crate::i18n;
use crate::library::AlbumInfo;
use crate::types::{TrackInfo, TrackRef};

use super::view::{
    AlbumListKind, ArtistListKind, ArtistSection, MainView, TrackListKind, TrackRow, ViewSnapshot,
};
use super::{AppState, NavItem, Pane};

/// Upper bound on drill-down depth; the oldest entries are dropped beyond it.
pub const MAX_NAV_DEPTH: usize = 32;

impl AppState {
    /// Shows a root view: clears the drill-down history and active filter,
    /// then applies any persisted sort and offline filter, landing on row 0.
    pub fn set_root_view(&mut self, view: MainView) {
        self.abandon_page();
        self.nav_stack.clear();
        self.view_filter.clear();
        self.main_view = view;
        if let Some(index) = self.nav_index_of_view() {
            self.nav_selected = index;
        }
        self.apply_view_transform_with(None);
        self.main_selected = 0;
    }

    /// The Library entry the current main view belongs to, so the sidebar
    /// always tells where the user is.
    fn nav_index_of_view(&self) -> Option<usize> {
        let target = match &self.main_view {
            MainView::TrackList { kind, .. } => match kind {
                TrackListKind::Favorites => NavItem::Favorites,
                TrackListKind::LocalFiles => NavItem::LocalFiles,
                TrackListKind::RecentlyPlayed => NavItem::RecentlyPlayed,
                TrackListKind::MostPlayed => NavItem::MostPlayed,
                TrackListKind::Playlist { id } => {
                    return self
                        .nav_items
                        .iter()
                        .position(|item| matches!(item, NavItem::Playlist(p) if p.id == *id));
                }
                TrackListKind::Album(_) | TrackListKind::Results => NavItem::Search,
            },
            MainView::AlbumList {
                kind: AlbumListKind::Saved,
                ..
            } => NavItem::SavedAlbums,
            MainView::ArtistList {
                kind: ArtistListKind::Library,
                ..
            } => NavItem::Artists,
            MainView::AlbumList { .. } | MainView::ArtistList { .. } | MainView::Artist { .. } => {
                NavItem::Search
            }
        };
        self.nav_items.iter().position(|item| *item == target)
    }

    /// Drills into `view`, remembering the current view, selection and filter.
    pub fn push_view(&mut self, view: MainView) {
        self.abandon_page();
        let previous = std::mem::replace(&mut self.main_view, view);
        let prev_filter = std::mem::take(&mut self.view_filter);
        self.nav_stack.push(ViewSnapshot {
            view: previous,
            selected: self.main_selected,
            filter: prev_filter,
        });
        if self.nav_stack.len() > MAX_NAV_DEPTH {
            let excess = self.nav_stack.len() - MAX_NAV_DEPTH;
            self.nav_stack.drain(..excess);
        }
        self.apply_view_transform_with(None);
        self.main_selected = 0;
    }

    /// Returns to the previous view on the stack. `false` if already at root.
    pub fn pop_view(&mut self) -> bool {
        let Some(snapshot) = self.nav_stack.pop() else {
            return false;
        };
        self.abandon_page();
        self.main_view = snapshot.view;
        self.view_filter = snapshot.filter;
        self.apply_view_transform_with(None);
        self.main_selected = snapshot.selected.min(self.main_len().saturating_sub(1));
        true
    }

    /// Replaces the current view with fresh contents of the same view (e.g.
    /// after removing a row), keeping history, active filter/sort and
    /// anchoring on the previously visible row (falling back to a clamped
    /// visual index if that row was removed).
    pub fn refresh_view(&mut self, view: MainView) {
        let anchor = self.current_anchor();
        self.main_view = view;
        self.apply_view_transform_with(anchor);
    }

    /// Selects the row of `track_ref` closest to the current selection, if any.
    pub fn select_nearest(&mut self, track_ref: &TrackRef) {
        let MainView::TrackList { rows, .. } = &self.main_view else {
            return;
        };
        let selected = self.main_selected;
        if let Some((index, _)) = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.info.track_ref == *track_ref)
            .min_by_key(|(index, _)| index.abs_diff(selected))
        {
            self.main_selected = index;
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.nav_stack.is_empty()
    }

    pub fn show_tracks(
        &mut self,
        title: impl Into<String>,
        kind: TrackListKind,
        rows: Vec<TrackRow>,
    ) {
        if kind == TrackListKind::Results {
            // Every search starts in relevance order.
            self.view_sorts.remove(kind.sort_bucket());
        }
        self.set_root_view(MainView::track_list(title, kind, rows));
    }

    /// Adds the late results of the awaited search at the end of its list, also
    /// if the user opened something from there in the meantime.
    pub fn extend_results(&mut self, number: u64, more: Vec<TrackRow>) {
        let awaited = self
            .awaiting_soundcloud
            .take_if(|(awaited, _)| *awaited == number);
        let Some((_, title)) = awaited else {
            return;
        };
        let extend = |view: &mut MainView| match view {
            MainView::TrackList {
                title: shown,
                kind: TrackListKind::Results,
                all_rows,
                ..
            } if *shown == title => {
                all_rows.extend(more.iter().cloned());
                true
            }
            _ => false,
        };
        for snapshot in &mut self.nav_stack {
            extend(&mut snapshot.view);
        }
        if extend(&mut self.main_view) {
            self.apply_view_transform();
        }
    }

    pub fn show_albums(
        &mut self,
        title: impl Into<String>,
        kind: AlbumListKind,
        albums: Vec<AlbumInfo>,
    ) {
        if kind == AlbumListKind::Results {
            self.view_sorts.remove(kind.sort_bucket());
        }
        self.set_root_view(MainView::album_list(title, kind, albums));
    }

    pub fn show_artists(
        &mut self,
        title: impl Into<String>,
        kind: ArtistListKind,
        artists: Vec<ArtistSummary>,
    ) {
        self.set_root_view(MainView::artist_list(title, kind, artists));
    }

    /// Opens an album's tracklist on top of the current view (`Backspace`
    /// returns to it).
    pub fn enter_album(&mut self, album: AlbumInfo, tracks: Vec<TrackInfo>) {
        let heading = match &album.artist {
            Some(artist) => format!("Album · {} — {artist}", album.title),
            None => format!("Album · {}", album.title),
        };
        self.push_view(MainView::track_list(
            heading,
            TrackListKind::Album(album),
            TrackRow::from_infos(tracks),
        ));
        self.pane = Pane::Main;
    }

    /// Completes the "Show all" of an artist page, on screen or in the
    /// history. On screen, the selection stays on the first new row.
    pub fn update_artist_page(
        &mut self,
        artist_id: &str,
        section: ArtistSection,
        update: impl FnOnce(&mut ArtistPage),
    ) {
        let page = self.views_mut().find_map(|view| match view {
            MainView::Artist { page, loading, .. }
                if page.artist.id == artist_id && *loading == Some(section) =>
            {
                *loading = None;
                Some(page)
            }
            _ => None,
        });
        if let Some(page) = page {
            update(page);
            self.apply_view_transform_with(None);
        }
    }

    /// The view on screen, then the history from the latest.
    fn views_mut(&mut self) -> impl Iterator<Item = &mut MainView> {
        let history = self.nav_stack.iter_mut().rev();
        iter::once(&mut self.main_view).chain(history.map(|snapshot| &mut snapshot.view))
    }

    /// Re-labels standard section titles (Favorites, Local Files, Saved
    /// Albums, Artists, Recent, Top Played) after a language switch, including
    /// views on the stack.
    pub fn retitle_standard_views(&mut self) {
        let t = i18n::text(self.language);
        for view in self.views_mut() {
            let (title, name) = match view {
                MainView::TrackList { title, kind, .. } => match kind {
                    TrackListKind::Favorites => (title, t.nav_favorites),
                    TrackListKind::LocalFiles => (title, t.nav_local_files),
                    TrackListKind::RecentlyPlayed => (title, t.nav_recently_played),
                    TrackListKind::MostPlayed => (title, t.nav_most_played),
                    _ => continue,
                },
                MainView::AlbumList {
                    title,
                    kind: AlbumListKind::Saved,
                    ..
                } => (title, t.nav_saved_albums),
                MainView::ArtistList {
                    title,
                    kind: ArtistListKind::Library,
                    ..
                } => (title, t.nav_artists),
                _ => continue,
            };
            *title = name.to_string();
        }
    }

    /// Updates any visible or stacked view title for a renamed playlist.
    pub fn retitle_playlist(&mut self, playlist_id: i64, new_title: &str) {
        for view in self.views_mut() {
            if let MainView::TrackList {
                title,
                kind: TrackListKind::Playlist { id },
                ..
            } = view
                && *id == playlist_id
            {
                *title = new_title.to_string();
            }
        }
    }
}
