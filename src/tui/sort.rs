//! How a list can be sorted.

use serde::{Deserialize, Serialize};

use crate::i18n::Text;

/// Sort criterion applied in memory to track/album lists in the TUI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    #[default]
    Default,
    Title,
    Artist,
    Album,
    Duration,
    PlayCount,
    Recent,
}

impl SortKey {
    pub fn next_for_tracks(self) -> Self {
        match self {
            SortKey::Default => SortKey::Title,
            SortKey::Title => SortKey::Artist,
            SortKey::Artist => SortKey::Album,
            SortKey::Album => SortKey::Duration,
            SortKey::Duration => SortKey::PlayCount,
            SortKey::PlayCount => SortKey::Recent,
            SortKey::Recent => SortKey::Default,
        }
    }

    pub fn next_for_albums(self) -> Self {
        match self {
            SortKey::Default => SortKey::Title,
            SortKey::Title => SortKey::Artist,
            SortKey::Artist => SortKey::Recent,
            _ => SortKey::Default,
        }
    }

    pub fn label(self, is_album_list: bool, t: &Text) -> &'static str {
        match self {
            SortKey::Default => t.sort_default,
            SortKey::Title => t.sort_title,
            SortKey::Artist => t.sort_artist,
            SortKey::Album => t.sort_album,
            SortKey::Duration => t.sort_duration,
            SortKey::PlayCount => t.sort_plays,
            SortKey::Recent if is_album_list => t.sort_year,
            SortKey::Recent => t.sort_recent,
        }
    }

    /// Sensible initial direction when switching onto this sort key.
    pub fn default_dir(self) -> SortDir {
        match self {
            SortKey::PlayCount | SortKey::Recent => SortDir::Desc,
            _ => SortDir::Asc,
        }
    }
}

/// Sort direction (`Asc` / `Desc`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

impl SortDir {
    pub fn toggle(self) -> Self {
        match self {
            SortDir::Asc => SortDir::Desc,
            SortDir::Desc => SortDir::Asc,
        }
    }

    pub fn arrow(self) -> &'static str {
        match self {
            SortDir::Asc => "↑",
            SortDir::Desc => "↓",
        }
    }
}

/// Pair of sort key and direction persisted per view kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    #[serde(default)]
    pub key: SortKey,
    #[serde(default)]
    pub dir: SortDir,
}
