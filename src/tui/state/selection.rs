//! What is highlighted in each pane.

use crate::catalog::ArtistSummary;
use crate::covers::CoverKey;
use crate::library::AlbumInfo;
use crate::types::TrackInfo;

use super::view::{ArtistEntry, MainView, TrackListKind, TrackRow};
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
    /// An album or an artist, if it has a cover.
    fn page(title: &str, subtitle: &Option<String>, cover: &Option<String>) -> Option<Self> {
        Some(PreviewTarget::Album {
            title: title.to_string(),
            artist: subtitle.clone(),
            cover_url: cover.clone()?,
        })
    }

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

    /// The album highlighted in an album list or on an artist page.
    pub fn highlighted_album(&self) -> Option<&AlbumInfo> {
        match (self.pane, &self.main_view) {
            (Pane::Main, MainView::AlbumList { albums, .. }) => albums.get(self.main_selected),
            (Pane::Main, MainView::Artist { .. }) => match self.selected_artist_entry()? {
                ArtistEntry::Album { info, .. } => Some(info),
                _ => None,
            },
            _ => None,
        }
    }

    /// The highlighted artist-page row in the Main pane, if any.
    pub fn selected_artist_entry(&self) -> Option<&ArtistEntry> {
        match (self.pane, &self.main_view) {
            (Pane::Main, MainView::Artist { entries, .. }) => entries.get(self.main_selected),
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
        let track = |track: &TrackInfo| PreviewTarget::Track(Box::new(track.clone()));
        if self.pane == Pane::Queue {
            return self.selected_track().map(track);
        }
        let selected = self.main_selected;
        let artist = |artist: &ArtistSummary| {
            PreviewTarget::page(&artist.name, &artist.subtitle, &artist.cover)
        };
        let album =
            |album: &AlbumInfo| PreviewTarget::page(&album.title, &album.artist, &album.cover);
        match &self.main_view {
            MainView::TrackList { rows, .. } => rows.get(selected).map(|row| track(&row.info)),
            MainView::AlbumList { albums, .. } => albums.get(selected).and_then(album),
            MainView::ArtistList { artists, .. } => artists.get(selected).and_then(artist),
            MainView::Artist { page, entries, .. } => match entries.get(selected) {
                Some(ArtistEntry::Song(song)) => Some(track(song)),
                Some(ArtistEntry::Album { info, .. }) => album(info),
                _ => None,
            }
            .or_else(|| artist(&page.artist)),
        }
    }

    /// The selection of the focused pane, and how many rows it has.
    fn selection(&mut self) -> (&mut usize, usize) {
        match self.pane {
            Pane::Library => (&mut self.nav_selected, self.nav_items.len()),
            Pane::Main => (&mut self.main_selected, self.main_view.len()),
            Pane::Queue => (&mut self.queue_selected, self.queue.len()),
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let (index, len) = self.selection();
        *index = index
            .saturating_add_signed(delta)
            .min(len.saturating_sub(1));
    }

    pub fn jump_top(&mut self) {
        *self.selection().0 = 0;
    }

    pub fn jump_bottom(&mut self) {
        let (index, len) = self.selection();
        *index = len.saturating_sub(1);
    }
}
