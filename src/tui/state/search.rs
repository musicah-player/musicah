//! Search sources and the history of searches.

use crate::config::SearchSource;
use crate::i18n::{self, Language};

use super::AppState;
use super::overlay::Overlay;

/// Search backend selected inside the `/` search modal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchMode {
    #[default]
    BestAll,
    YouTubeMusicSongs,
    YouTubeMusicAlbums,
    YouTubeMusicArtists,
    YouTube,
    SoundCloud,
    Library,
}

impl SearchMode {
    /// Every mode in pill order (as shown in the `/` modal).
    pub const ALL: [SearchMode; 7] = [
        SearchMode::BestAll,
        SearchMode::YouTubeMusicSongs,
        SearchMode::YouTubeMusicAlbums,
        SearchMode::YouTubeMusicArtists,
        SearchMode::YouTube,
        SearchMode::SoundCloud,
        SearchMode::Library,
    ];

    pub fn from_config_default(src: SearchSource) -> Self {
        match src {
            SearchSource::YouTubeMusic => SearchMode::BestAll,
            SearchSource::YouTube => SearchMode::YouTube,
            SearchSource::SoundCloud => SearchMode::SoundCloud,
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn label(self, lang: Language) -> &'static str {
        let t = i18n::text(lang);
        match self {
            SearchMode::BestAll => t.search_best_all,
            SearchMode::YouTubeMusicSongs => t.search_ytm_songs,
            SearchMode::YouTubeMusicAlbums => t.search_ytm_albums_ytdlp,
            SearchMode::YouTubeMusicArtists => t.search_ytm_artists,
            SearchMode::YouTube => t.search_youtube,
            SearchMode::SoundCloud => t.search_soundcloud,
            SearchMode::Library => t.search_library,
        }
    }

    /// Compact label for the pill row in the search modal.
    pub fn pill(self, lang: Language) -> &'static str {
        let t = i18n::text(lang);
        match self {
            SearchMode::BestAll => t.pill_best,
            SearchMode::YouTubeMusicSongs => t.pill_songs,
            SearchMode::YouTubeMusicAlbums => t.pill_albums,
            SearchMode::YouTubeMusicArtists => t.pill_artists,
            SearchMode::YouTube => "YT",
            SearchMode::SoundCloud => "SC",
            SearchMode::Library => t.pill_library,
        }
    }
}

/// Maximum number of remembered search queries (most recent last).
pub const MAX_SEARCH_HISTORY: usize = 50;

impl AppState {
    /// Records a submitted query (moved to the end if already present).
    pub fn remember_search(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        self.search_history.retain(|q| q != query);
        self.search_history.push(query.to_string());
        if self.search_history.len() > MAX_SEARCH_HISTORY {
            let excess = self.search_history.len() - MAX_SEARCH_HISTORY;
            self.search_history.drain(..excess);
        }
    }

    /// ↑ (`older = true`) / ↓ in the search modal: walks the history and
    /// replaces the query. ↓ past the newest entry clears the field.
    pub fn browse_search_history(&mut self, older: bool) {
        let len = self.search_history.len();
        let Overlay::Search {
            query, history_pos, ..
        } = &mut self.overlay
        else {
            return;
        };
        if len == 0 {
            return;
        }
        let next = match (*history_pos, older) {
            (None, true) => Some(len - 1),
            (None, false) => None,
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) if i + 1 < len => Some(i + 1),
            (Some(_), false) => None,
        };
        *history_pos = next;
        *query = next.map_or_else(String::new, |i| self.search_history[i].clone());
    }
}
