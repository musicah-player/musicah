//! Sorting and filtering the current list.

use crate::library::AlbumInfo;
use crate::tui::sort::{SortDir, SortKey, SortSpec};
use crate::types::TrackRef;

use super::AppState;
use super::view::{ArtistEntry, MainView, TrackRow, artist_entries};

impl AppState {
    /// Active sort specification for the current view (if sortable).
    pub fn current_sort(&self) -> Option<SortSpec> {
        let bucket = self.main_view.sort_bucket()?;
        Some(self.view_sorts.get(bucket).copied().unwrap_or_default())
    }

    /// Cycles the sort key for the current view, applying its sensible default
    /// direction, and re-sorts the view in place.
    pub fn cycle_sort(&mut self) -> Option<SortSpec> {
        let bucket = self.main_view.sort_bucket()?;
        let current = self.current_sort()?.key;
        let next_key = match self.main_view {
            MainView::AlbumList { .. } => current.next_for_albums(),
            _ => current.next_for_tracks(),
        };
        let spec = SortSpec {
            key: next_key,
            dir: next_key.default_dir(),
        };
        if spec.key == SortKey::Default {
            self.view_sorts.remove(bucket);
        } else {
            self.view_sorts.insert(bucket.to_string(), spec);
        }
        self.apply_view_transform();
        Some(spec)
    }

    /// Toggles ascending/descending sort direction on the current view.
    /// If the view is currently on `Default`, switches to `Title Desc`.
    pub fn invert_sort(&mut self) -> Option<SortSpec> {
        let bucket = self.main_view.sort_bucket()?;
        let cur = self.current_sort()?;
        let spec = if cur.key == SortKey::Default {
            SortSpec {
                key: SortKey::Title,
                dir: SortDir::Desc,
            }
        } else {
            SortSpec {
                key: cur.key,
                dir: cur.dir.toggle(),
            }
        };
        self.view_sorts.insert(bucket.to_string(), spec);
        self.apply_view_transform();
        Some(spec)
    }

    /// Updates the live view filter and re-filters the current view.
    pub fn set_view_filter(&mut self, query: String) {
        self.view_filter = query;
        self.apply_view_transform();
    }

    /// Clears the live view filter. Returns `true` if one was active.
    pub fn clear_view_filter(&mut self) -> bool {
        if self.view_filter.is_empty() {
            return false;
        }
        self.view_filter.clear();
        self.apply_view_transform();
        true
    }

    /// Toggles the offline-only filter (`F`) and refreshes visible rows.
    pub fn toggle_offline_only(&mut self) -> bool {
        self.offline_only = !self.offline_only;
        self.apply_view_transform();
        self.offline_only
    }

    /// Whether the current view can be limited to downloaded tracks.
    pub fn supports_offline_filter(&self) -> bool {
        matches!(
            self.main_view,
            MainView::TrackList { .. } | MainView::Artist { .. }
        )
    }

    /// True when a playlist view is showing its unmodified SQL order (required
    /// before manual `J`/`K` reordering).
    pub fn is_natural_playlist_order(&self) -> bool {
        self.view_filter.is_empty()
            && !self.offline_only
            && self.current_playlist_id().is_some()
            && self
                .current_sort()
                .is_some_and(|sort| sort.key == SortKey::Default)
    }

    pub(super) fn current_anchor(&self) -> Option<ViewAnchor> {
        match &self.main_view {
            MainView::TrackList { rows, .. } => rows
                .get(self.main_selected)
                .map(|r| ViewAnchor::Track(r.info.track_ref.clone(), r.playlist_position)),
            MainView::AlbumList { albums, .. } => albums
                .get(self.main_selected)
                .map(|a| ViewAnchor::Album(a.id.clone())),
            MainView::ArtistList { artists, .. } => artists
                .get(self.main_selected)
                .map(|a| ViewAnchor::Artist(a.id.clone())),
            MainView::Artist { .. } => None,
        }
    }

    /// Recomputes visible rows/albums/artists from the unfiltered source slice
    /// using `offline_only`, `view_filter`, and `view_sorts`, preserving the
    /// currently visible highlighted item when possible.
    pub fn apply_view_transform(&mut self) {
        let anchor = self.current_anchor();
        self.apply_view_transform_with(anchor);
    }

    pub(super) fn apply_view_transform_with(&mut self, anchor: Option<ViewAnchor>) {
        let spec = self.current_sort().unwrap_or_default();
        let needle = self.view_filter.trim().to_lowercase();
        let matches = |text: &str| text.to_lowercase().contains(&needle);
        let offline_only = self.offline_only;
        let downloaded = &self.downloaded_refs;
        let playable = |track_ref: &TrackRef| {
            !offline_only
                || matches!(track_ref, TrackRef::Local(_))
                || downloaded.contains_key(track_ref)
        };

        match &mut self.main_view {
            MainView::TrackList { all_rows, rows, .. } => {
                *rows = all_rows
                    .iter()
                    .filter(|row| {
                        playable(&row.info.track_ref)
                            && (needle.is_empty() || row.info.matches(&needle))
                    })
                    .cloned()
                    .collect();
                sort_track_rows(rows, spec);
            }
            MainView::AlbumList {
                all_albums, albums, ..
            } => {
                *albums = all_albums
                    .iter()
                    .filter(|album| {
                        needle.is_empty()
                            || matches(&album.title)
                            || album.artist.as_deref().is_some_and(matches)
                            || album.year.is_some_and(|year| matches(&year.to_string()))
                    })
                    .cloned()
                    .collect();
                sort_albums(albums, spec);
            }
            MainView::ArtistList {
                all_artists,
                artists,
                ..
            } => {
                *artists = all_artists
                    .iter()
                    .filter(|artist| {
                        needle.is_empty()
                            || matches(&artist.name)
                            || artist.subtitle.as_deref().is_some_and(matches)
                    })
                    .cloned()
                    .collect();
            }
            MainView::Artist { page, entries, .. } => {
                *entries = artist_entries(page);
                entries.retain(|entry| match entry {
                    ArtistEntry::Song(track) => playable(&track.track_ref),
                    _ => true,
                });
            }
        }
        let selected = anchor.and_then(|anchor| self.position_of(&anchor));
        self.main_selected = selected
            .unwrap_or(self.main_selected)
            .min(self.main_len().saturating_sub(1));
    }

    fn position_of(&self, anchor: &ViewAnchor) -> Option<usize> {
        match (anchor, &self.main_view) {
            (ViewAnchor::Track(track_ref, position), MainView::TrackList { rows, .. }) => {
                rows.iter().position(|row| {
                    row.info.track_ref == *track_ref && row.playlist_position == *position
                })
            }
            (ViewAnchor::Album(id), MainView::AlbumList { albums, .. }) => {
                albums.iter().position(|album| album.id == *id)
            }
            (ViewAnchor::Artist(id), MainView::ArtistList { artists, .. }) => {
                artists.iter().position(|artist| artist.id == *id)
            }
            _ => None,
        }
    }
}

pub(super) enum ViewAnchor {
    Track(TrackRef, Option<usize>),
    Album(String),
    Artist(String),
}

fn sort_track_rows(rows: &mut [TrackRow], spec: SortSpec) {
    if spec.key == SortKey::Default {
        return;
    }
    rows.sort_by(|a, b| {
        let ord = match spec.key {
            SortKey::Default => std::cmp::Ordering::Equal,
            SortKey::Title => cmp_ci(&a.info.title, &b.info.title)
                .then_with(|| cmp_opt_ci(a.info.artist.as_deref(), b.info.artist.as_deref())),
            SortKey::Artist => cmp_opt_ci(a.info.artist.as_deref(), b.info.artist.as_deref())
                .then_with(|| cmp_opt_ci(a.info.album.as_deref(), b.info.album.as_deref()))
                .then_with(|| a.info.track_number.cmp(&b.info.track_number))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            SortKey::Album => cmp_opt_ci(a.info.album.as_deref(), b.info.album.as_deref())
                .then_with(|| a.info.track_number.cmp(&b.info.track_number))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            SortKey::Duration => match (a.info.duration, b.info.duration) {
                (Some(da), Some(db)) => da.cmp(&db),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => cmp_ci(&a.info.title, &b.info.title),
            },
            SortKey::PlayCount => plays(a)
                .cmp(&plays(b))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            SortKey::Recent => a
                .last_played_at
                .or(a.added_at)
                .unwrap_or(0)
                .cmp(&b.last_played_at.or(b.added_at).unwrap_or(0))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
        };
        match spec.dir {
            SortDir::Asc => ord,
            SortDir::Desc => ord.reverse(),
        }
    });
}

/// The user's own plays in the library, everyone's in the online results: a row
/// has only one of the two.
fn plays(row: &TrackRow) -> u64 {
    row.play_count.max(row.info.online_plays.unwrap_or(0))
}

fn sort_albums(albums: &mut [AlbumInfo], spec: SortSpec) {
    if spec.key == SortKey::Default {
        return;
    }
    albums.sort_by(|a, b| {
        let ord = match spec.key {
            SortKey::Title => cmp_ci(&a.title, &b.title)
                .then_with(|| cmp_opt_ci(a.artist.as_deref(), b.artist.as_deref())),
            SortKey::Artist => cmp_opt_ci(a.artist.as_deref(), b.artist.as_deref())
                .then_with(|| a.year.cmp(&b.year))
                .then_with(|| cmp_ci(&a.title, &b.title)),
            SortKey::Recent => a
                .year
                .unwrap_or(0)
                .cmp(&b.year.unwrap_or(0))
                .then_with(|| cmp_ci(&a.title, &b.title)),
            _ => std::cmp::Ordering::Equal,
        };
        match spec.dir {
            SortDir::Asc => ord,
            SortDir::Desc => ord.reverse(),
        }
    });
}

fn cmp_ci(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

fn cmp_opt_ci(a: Option<&str>, b: Option<&str>) -> std::cmp::Ordering {
    match (a.filter(|s| !s.is_empty()), b.filter(|s| !s.is_empty())) {
        (Some(x), Some(y)) => cmp_ci(x, y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}
