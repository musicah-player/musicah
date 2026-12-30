//! The window that `F1` opens: the commands with their keys, and the settings.

use crate::i18n::{HelpScope, Text};
use crate::keymap::{Action, Key, Keymap};

use super::{AppState, Overlay, Pane};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HelpTab {
    #[default]
    Commands,
    Settings,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HelpWindow {
    pub tab: HelpTab,
    pub filter: String,
    pub selected: usize,
    pub mode: HelpMode,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum HelpMode {
    #[default]
    Browse,
    /// The next key pressed becomes the one of `action`.
    NewKey {
        action: Action,
        refused: Option<KeyRefused>,
    },
    /// The path of the music folder is being typed.
    Folder { path: String, missing: bool },
}

/// Why the key just pressed was not taken at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyRefused {
    Fixed(Key),
    Unusable,
    /// Pressing it again takes it away from that action.
    Taken(Key, Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Language,
    Folder,
    Output,
    Loudness,
    Source,
    Lyrics,
    Meters,
}

impl Setting {
    pub const ALL: [Self; 7] = [
        Self::Language,
        Self::Folder,
        Self::Output,
        Self::Loudness,
        Self::Source,
        Self::Lyrics,
        Self::Meters,
    ];
}

impl HelpWindow {
    pub fn open(tab: HelpTab) -> Self {
        Self {
            tab,
            ..Self::default()
        }
    }

    pub fn setting(&self) -> Setting {
        Setting::ALL[self.selected.min(Setting::ALL.len() - 1)]
    }
}

/// The commands matching `filter`, by section, with the sections about the
/// focused pane first.
pub fn find_commands(keymap: &Keymap, filter: &str, pane: Pane, t: &Text) -> Vec<Action> {
    use HelpScope::{General, List, Navigation, Playback, Queue, Track};
    let order = match pane {
        Pane::Library => [Navigation, Playback, Track, List, Queue, General],
        Pane::Main => [Track, List, Playback, Navigation, Queue, General],
        Pane::Queue => [Queue, Track, Playback, Navigation, List, General],
    };
    let filter = filter.trim();
    let needle = filter.to_lowercase();
    let mut found: Vec<Action> = Action::ALL
        .iter()
        .copied()
        .filter(|action| {
            let has_key = |key: &Key| {
                let label = key.label(t);
                // One letter is a key as it is written: "n" is not "N".
                label == filter || (needle.len() > 1 && label.to_lowercase().contains(&needle))
            };
            needle.is_empty()
                || keymap.keys(*action).iter().any(has_key)
                || (t.action)(*action).to_lowercase().contains(&needle)
                || action.scope().label(t).to_lowercase().contains(&needle)
        })
        .collect();
    found.sort_by_key(|action| order.iter().position(|scope| *scope == action.scope()));
    found
}

impl AppState {
    pub fn open_help(&mut self) {
        let mut window = HelpWindow::default();
        // On one whose key can be changed, to show at once that it is possible.
        let mut commands = self.listed_commands(&window).into_iter();
        window.selected = commands.position(Action::can_change).unwrap_or(0);
        self.overlay = Overlay::Help(window);
    }

    /// The commands listed in the open window.
    pub fn listed_commands(&self, window: &HelpWindow) -> Vec<Action> {
        find_commands(&self.keymap, &window.filter, self.pane, self.text())
    }

    /// Shows only queue and cover, or everything again.
    pub fn toggle_compact(&mut self) {
        self.compact = !self.compact;
        self.pane = if self.compact {
            Pane::Queue
        } else {
            Pane::Main
        };
    }
}
