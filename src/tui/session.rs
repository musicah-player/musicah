//! What the interface remembers between two runs, apart from the queue.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::toml_error;
use crate::i18n::Language;
use crate::paths::default_state_dir;
use crate::queue::RepeatMode;

use super::sort::{SortKey, SortSpec};

/// Ephemeral UI session state persisted in `~/.local/state/musicah/session.toml`
/// so the user's hand-edited `config.toml` is never overwritten.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionState {
    pub volume: f32,
    pub repeat: RepeatMode,
    pub shuffle: bool,
    /// Only set when the user explicitly toggles language inside the TUI.
    pub language: Option<Language>,
    /// Per-view sort preferences keyed by stable bucket name (e.g. `"favorites"`).
    pub view_sorts: HashMap<String, SortSpec>,
    /// Level meters under the track list.
    pub show_meters: bool,
    /// Only queue and cover.
    pub compact: bool,
    /// Lyrics in the place of the queue.
    pub lyrics: bool,
}

impl SessionState {
    pub fn default_path() -> PathBuf {
        default_state_dir().join("session.toml")
    }

    pub fn load(path: &Path) -> Option<Self> {
        let content = std::fs::read_to_string(path).ok()?;
        let file: SessionFile = toml::from_str(&content).ok()?;
        let volume = if file.volume.is_finite() {
            file.volume.clamp(0.0, 1.0)
        } else {
            return None;
        };
        let repeat = match file.repeat.as_str() {
            "all" => RepeatMode::All,
            "one" => RepeatMode::One,
            _ => RepeatMode::Off,
        };
        Some(Self {
            volume,
            repeat,
            shuffle: file.shuffle,
            language: file.language,
            view_sorts: file.view_sorts,
            show_meters: file.show_meters,
            compact: file.compact,
            lyrics: file.lyrics,
        })
    }

    pub fn load_default() -> Option<Self> {
        Self::load(&Self::default_path())
    }

    pub fn save(&self, path: &Path) -> crate::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let repeat = match self.repeat {
            RepeatMode::Off => "off",
            RepeatMode::All => "all",
            RepeatMode::One => "one",
        };
        let file = SessionFile {
            volume: if self.volume.is_finite() {
                self.volume.clamp(0.0, 1.0)
            } else {
                0.85
            },
            repeat: repeat.to_string(),
            shuffle: self.shuffle,
            language: self.language,
            view_sorts: self
                .view_sorts
                .iter()
                .filter(|(k, spec)| spec.key != SortKey::Default && k.as_str() != "album")
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            show_meters: self.show_meters,
            compact: self.compact,
            lyrics: self.lyrics,
        };
        let body = toml::to_string(&file).map_err(toml_error)?;
        std::fs::write(path, body)?;
        Ok(())
    }

    pub fn save_default(&self) -> crate::Result<()> {
        self.save(&Self::default_path())
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct SessionFile {
    volume: f32,
    repeat: String,
    shuffle: bool,
    #[serde(default)]
    language: Option<Language>,
    // Scalars must precede tables in TOML.
    #[serde(default = "enabled")]
    show_meters: bool,
    #[serde(default)]
    compact: bool,
    #[serde(default)]
    lyrics: bool,
    #[serde(default)]
    view_sorts: HashMap<String, SortSpec>,
}

fn enabled() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;
    use crate::tui::sort::SortDir;

    #[test]
    fn session_state_round_trips_and_clamps() {
        let dir = TempDir::new();
        let path = dir.join("session.toml");
        assert!(SessionState::load(&path).is_none());

        let state = SessionState {
            volume: 0.70,
            repeat: RepeatMode::All,
            shuffle: true,
            language: Some(Language::It),
            view_sorts: HashMap::from([(
                "favorites".to_string(),
                SortSpec {
                    key: SortKey::Artist,
                    dir: SortDir::Desc,
                },
            )]),
            show_meters: false,
            compact: true,
            lyrics: true,
        };
        state.save(&path).unwrap();
        assert_eq!(SessionState::load(&path), Some(state));
    }
}
