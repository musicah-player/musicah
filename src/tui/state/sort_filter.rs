//! Sorting and filtering the current list.

use crate::catalog::ArtistSummary;
use crate::tui::sort::{SortDir, SortKey, SortSpec};
use crate::types::TrackRef;

use super::AppState;
use super::view::{AlbumSummary, ArtistEntry, MainView, TrackListKind, TrackRow, artist_entries};

impl AppState {
    /// Active sort specification for the current view (if sortable).
    pub fn current_sort(&self) -> Option<SortSpec> {
        let bucket = match &self.main_view {
            MainView::TrackList { kind, .. } => kind.sort_bucket(),
            MainView::AlbumList { kind, .. } => kind.sort_bucket(),
            MainView::ArtistList { .. } | MainView::Artist { .. } => return None,
        };
        Some(self.view_sorts.get(bucket).copied().unwrap_or_default())
    }

    /// Cycles the sort key for the current view, applying its sensible default
    /// direction, and re-sorts the view in place.
    pub fn cycle_sort(&mut self) -> Option<SortSpec> {
        let (bucket, next_key) = match &self.main_view {
            MainView::TrackList { kind, .. } => {
                let b = kind.sort_bucket();
                let cur = self.view_sorts.get(b).copied().unwrap_or_default();
                (b, cur.key.next_for_tracks())
            }
            MainView::AlbumList { kind, .. } => {
                let b = kind.sort_bucket();
                let cur = self.view_sorts.get(b).copied().unwrap_or_default();
                (b, cur.key.next_for_albums())
            }
            MainView::ArtistList { .. } | MainView::Artist { .. } => return None,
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
        let bucket = match &self.main_view {
            MainView::TrackList { kind, .. } => kind.sort_bucket(),
            MainView::AlbumList { kind, .. } => kind.sort_bucket(),
            MainView::ArtistList { .. } | MainView::Artist { .. } => return None,
        };
        let cur = self.view_sorts.get(bucket).copied().unwrap_or_default();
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
        if !self.view_filter.is_empty() || self.offline_only {
            return false;
        }
        let Some(TrackListKind::Playlist { .. }) = self.track_list_kind() else {
            return false;
        };
        self.view_sorts
            .get(TrackListKind::Playlist { id: 0 }.sort_bucket())
            .is_none_or(|s| s.key == SortKey::Default)
    }

    pub(super) fn current_anchor(&self) -> Option<ViewAnchor> {
        match &self.main_view {
            MainView::TrackList { rows, .. } => rows
                .get(self.main_selected)
                .map(|r| ViewAnchor::Track(r.info.track_ref.clone(), r.playlist_position)),
            MainView::AlbumList { albums, .. } => albums
                .get(self.main_selected)
                .map(|a| ViewAnchor::Album(a.info.id.clone())),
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
        let needle = self.view_filter.trim().to_lowercase();
        let offline_only = self.offline_only;
        let downloaded = &self.downloaded_refs;

        match &mut self.main_view {
            MainView::TrackList {
                kind,
                all_rows,
                rows,
                ..
            } => {
                let spec = self
                    .view_sorts
                    .get(kind.sort_bucket())
                    .copied()
                    .unwrap_or_default();

                let mut filtered: Vec<TrackRow> = all_rows
                    .iter()
                    .filter(|row| {
                        if offline_only
                            && !matches!(row.info.track_ref, TrackRef::Local(_))
                            && !downloaded.contains_key(&row.info.track_ref)
                        {
                            return false;
                        }
                        if needle.is_empty() {
                            return true;
                        }
                        row.info.title.to_lowercase().contains(&needle)
                            || row
                                .info
                                .artist
                                .as_deref()
                                .is_some_and(|a| a.to_lowercase().contains(&needle))
                            || row
                                .info
                                .album
                                .as_deref()
                                .is_some_and(|al| al.to_lowercase().contains(&needle))
                    })
                    .cloned()
                    .collect();

                sort_track_rows(&mut filtered, spec);
                *rows = filtered;

                if let Some(ViewAnchor::Track(ref_prev, pos_prev)) = anchor
                    && let Some(idx) = rows.iter().position(|r| {
                        r.info.track_ref == ref_prev && r.playlist_position == pos_prev
                    })
                {
                    self.main_selected = idx;
                } else {
                    self.main_selected = self.main_selected.min(rows.len().saturating_sub(1));
                }
            }
            MainView::AlbumList {
                kind,
                all_albums,
                albums,
                ..
            } => {
                let spec = self
                    .view_sorts
                    .get(kind.sort_bucket())
                    .copied()
                    .unwrap_or_default();

                let mut filtered: Vec<AlbumSummary> = all_albums
                    .iter()
                    .filter(|al| {
                        if needle.is_empty() {
                            return true;
                        }
                        al.info.title.to_lowercase().contains(&needle)
                            || al
                                .info
                                .artist
                                .as_deref()
                                .is_some_and(|a| a.to_lowercase().contains(&needle))
                            || al
                                .info
                                .year
                                .is_some_and(|y| y.to_string().contains(&needle))
                    })
                    .cloned()
                    .collect();

                sort_album_summaries(&mut filtered, spec);
                *albums = filtered;

                if let Some(ViewAnchor::Album(id_prev)) = anchor
                    && let Some(idx) = albums.iter().position(|a| a.info.id == id_prev)
                {
                    self.main_selected = idx;
                } else {
                    self.main_selected = self.main_selected.min(albums.len().saturating_sub(1));
                }
            }
            MainView::ArtistList {
                all_artists,
                artists,
                ..
            } => {
                let filtered: Vec<ArtistSummary> = all_artists
                    .iter()
                    .filter(|a| {
                        needle.is_empty()
                            || a.name.to_lowercase().contains(&needle)
                            || a.subtitle
                                .as_deref()
                                .is_some_and(|s| s.to_lowercase().contains(&needle))
                    })
                    .cloned()
                    .collect();
                *artists = filtered;

                if let Some(ViewAnchor::Artist(id_prev)) = anchor
                    && let Some(idx) = artists.iter().position(|a| a.id == id_prev)
                {
                    self.main_selected = idx;
                } else {
                    self.main_selected = self.main_selected.min(artists.len().saturating_sub(1));
                }
            }
            MainView::Artist { page, entries, .. } => {
                *entries = artist_entries(page);
                if offline_only {
                    entries.retain(|entry| match entry {
                        ArtistEntry::Song(track) => {
                            matches!(track.track_ref, TrackRef::Local(_))
                                || downloaded.contains_key(&track.track_ref)
                        }
                        _ => true,
                    });
                }
                self.main_selected = self.main_selected.min(entries.len().saturating_sub(1));
            }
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
            SortKey::PlayCount => a
                .play_count
                .cmp(&b.play_count)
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

fn sort_album_summaries(albums: &mut [AlbumSummary], spec: SortSpec) {
    if spec.key == SortKey::Default {
        return;
    }
    albums.sort_by(|a, b| {
        let ord = match spec.key {
            SortKey::Title => cmp_ci(&a.info.title, &b.info.title)
                .then_with(|| cmp_opt_ci(a.info.artist.as_deref(), b.info.artist.as_deref())),
            SortKey::Artist => cmp_opt_ci(a.info.artist.as_deref(), b.info.artist.as_deref())
                .then_with(|| a.info.year.cmp(&b.info.year))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
            SortKey::Recent => a
                .info
                .year
                .unwrap_or(0)
                .cmp(&b.info.year.unwrap_or(0))
                .then_with(|| cmp_ci(&a.info.title, &b.info.title)),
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
