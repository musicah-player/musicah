//! What is highlighted in each pane.

use crate::covers::CoverKey;
use crate::library::AlbumInfo;
use crate::types::TrackInfo;

use super::view::{AlbumSummary, ArtistEntry, MainView, TrackListKind, TrackRow};
use super::{AppState, Pane};

/// What cover artwork should be previewed in the bottom-right panel under Queue.
#[derive(Clone, Debug)]
pub enum PreviewTarget {
    Track(Box<TrackInfo>),
    Album {
        title: String,
        artist: Option<String>,
        cover_url: String,
    },
}

impl PreviewTarget {
    pub fn key(&self) -> CoverKey {
        match self {
            PreviewTarget::Track(track) => CoverKey::Track(track.track_ref.clone()),
            PreviewTarget::Album { cover_url, .. } => CoverKey::Url(cover_url.clone()),
        }
    }

    pub fn caption_parts(&self) -> (String, String) {
        match self {
            PreviewTarget::Track(track) => {
                let sub = match (&track.artist, &track.album) {
                    (Some(a), Some(al)) if !al.eq_ignore_ascii_case(&track.title) => {
                        format!("{a} · {al}")
                    }
                    (Some(a), _) => a.clone(),
                    (None, Some(al)) => al.clone(),
                    (None, None) => String::new(),
                };
                (track.title.clone(), sub)
            }
            PreviewTarget::Album { title, artist, .. } => {
                (title.clone(), artist.clone().unwrap_or_default())
            }
        }
    }
}

impl AppState {
    pub fn track_list_kind(&self) -> Option<&TrackListKind> {
        match &self.main_view {
            MainView::TrackList { kind, .. } => Some(kind),
            _ => None,
        }
    }

    /// The highlighted album of an album list in the Main pane, if any.
    pub fn selected_album_summary(&self) -> Option<&AlbumSummary> {
        match (&self.pane, &self.main_view) {
            (Pane::Main, MainView::AlbumList { albums, .. }) => albums.get(self.main_selected),
            _ => None,
        }
    }

    /// The highlighted artist-page row in the Main pane, if any.
    pub fn selected_artist_entry(&self) -> Option<&ArtistEntry> {
        match (&self.pane, &self.main_view) {
            (Pane::Main, MainView::Artist { entries, .. }) => entries.get(self.main_selected),
            _ => None,
        }
    }

    /// The album highlighted in an album list or on an artist page, with its
    /// tracklist when already known in memory.
    pub fn highlighted_album(&self) -> Option<(AlbumInfo, Option<Vec<TrackInfo>>)> {
        if let Some(summary) = self.selected_album_summary() {
            return Some((summary.info.clone(), summary.tracks.clone()));
        }
        match self.selected_artist_entry() {
            Some(ArtistEntry::Album { info, .. }) => Some((info.clone(), None)),
            _ => None,
        }
    }

    /// Playlist id when the main view is a user playlist.
    pub fn current_playlist_id(&self) -> Option<i64> {
        match self.track_list_kind() {
            Some(TrackListKind::Playlist { id }) => Some(*id),
            _ => None,
        }
    }

    /// Plain track list of the current view (queue building).
    pub fn current_track_infos(&self) -> Vec<TrackInfo> {
        match &self.main_view {
            MainView::TrackList { rows, .. } => rows.iter().map(|r| r.info.clone()).collect(),
            MainView::Artist { entries, .. } => entries
                .iter()
                .filter_map(|e| match e {
                    ArtistEntry::Song(t) => Some(t.clone()),
                    _ => None,
                })
                .collect(),
            MainView::AlbumList { .. } | MainView::ArtistList { .. } => Vec::new(),
        }
    }

    pub fn main_len(&self) -> usize {
        self.main_view.len()
    }

    /// The highlighted row of a track list in the Main pane.
    pub fn selected_row(&self) -> Option<&TrackRow> {
        match (&self.pane, &self.main_view) {
            (Pane::Main, MainView::TrackList { rows, .. }) => rows.get(self.main_selected),
            _ => None,
        }
    }

    pub fn selected_track(&self) -> Option<&TrackInfo> {
        match self.pane {
            Pane::Main => match &self.main_view {
                MainView::TrackList { rows, .. } => rows.get(self.main_selected).map(|r| &r.info),
                MainView::Artist { entries, .. } => match entries.get(self.main_selected) {
                    Some(ArtistEntry::Song(track)) => Some(track),
                    _ => None,
                },
                MainView::AlbumList { .. } | MainView::ArtistList { .. } => None,
            },
            Pane::Queue => self.queue.items().get(self.queue_selected),
            Pane::Library => None,
        }
    }

    /// Returns the track that should be inspected by the Track Info (`i`) modal:
    /// the highlighted track in Main/Queue, falling back to the playing track.
    pub fn inspectable_track<'a>(
        &'a self,
        playing: Option<&'a TrackInfo>,
    ) -> Option<&'a TrackInfo> {
        self.selected_track().or(playing)
    }

    /// Returns the item whose cover is shown in the bottom-right square artwork
    /// box below the Queue: the playing track, or the highlighted item when
    /// nothing plays.
    pub fn preview_target(&self, playing: Option<&TrackInfo>) -> Option<PreviewTarget> {
        if let Some(track) = playing {
            return Some(PreviewTarget::Track(Box::new(track.clone())));
        }
        match self.pane {
            Pane::Queue => self
                .queue
                .items()
                .get(self.queue_selected)
                .map(|t| PreviewTarget::Track(Box::new(t.clone()))),
            Pane::Main | Pane::Library => match &self.main_view {
                MainView::TrackList { rows, .. } => rows
                    .get(self.main_selected)
                    .map(|r| PreviewTarget::Track(Box::new(r.info.clone()))),
                MainView::AlbumList { albums, .. } => {
                    albums.get(self.main_selected).and_then(|a| {
                        a.info.cover.as_ref().map(|url| PreviewTarget::Album {
                            title: a.info.title.clone(),
                            artist: a.info.artist.clone(),
                            cover_url: url.clone(),
                        })
                    })
                }
                MainView::ArtistList { artists, .. } => {
                    artists.get(self.main_selected).and_then(|a| {
                        a.cover.as_ref().map(|url| PreviewTarget::Album {
                            title: a.name.clone(),
                            artist: a.subtitle.clone(),
                            cover_url: url.clone(),
                        })
                    })
                }
                MainView::Artist { page, entries, .. } => {
                    let from_entry = match entries.get(self.main_selected) {
                        Some(ArtistEntry::Song(t)) => {
                            Some(PreviewTarget::Track(Box::new(t.clone())))
                        }
                        Some(ArtistEntry::Album { info, .. }) => {
                            info.cover.as_ref().map(|url| PreviewTarget::Album {
                                title: info.title.clone(),
                                artist: info.artist.clone(),
                                cover_url: url.clone(),
                            })
                        }
                        _ => None,
                    };
                    from_entry.or_else(|| {
                        page.artist.cover.as_ref().map(|url| PreviewTarget::Album {
                            title: page.artist.name.clone(),
                            artist: page.artist.subtitle.clone(),
                            cover_url: url.clone(),
                        })
                    })
                }
            },
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let (index, len) = match self.pane {
            Pane::Library => (&mut self.nav_selected, self.nav_items.len()),
            Pane::Main => {
                let len = self.main_len();
                (&mut self.main_selected, len)
            }
            Pane::Queue => (&mut self.queue_selected, self.queue.len()),
        };
        if len == 0 {
            *index = 0;
            return;
        }
        let next = (*index as isize + delta).clamp(0, (len - 1) as isize) as usize;
        *index = next;
    }

    pub fn jump_top(&mut self) {
        match self.pane {
            Pane::Library => self.nav_selected = 0,
            Pane::Main => self.main_selected = 0,
            Pane::Queue => self.queue_selected = 0,
        }
    }

    pub fn jump_bottom(&mut self) {
        match self.pane {
            Pane::Library => self.nav_selected = self.nav_items.len().saturating_sub(1),
            Pane::Main => self.main_selected = self.main_len().saturating_sub(1),
            Pane::Queue => self.queue_selected = self.queue.len().saturating_sub(1),
        }
    }
}
