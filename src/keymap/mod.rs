//! What can be done from the keyboard, and with which key. The keys of the
//! user, in `[keys]` of the settings, come before the usual ones.

mod key;

use std::collections::{BTreeMap, HashMap};

use crossterm::event::{KeyCode, KeyModifiers};
use serde::Deserialize;

use crate::i18n::{HelpScope, Text};

pub use key::Key;

/// The key that always opens the commands.
const HELP_KEY: Key = Key::plain(KeyCode::F(1));

/// Declares [`Action`]: name in the settings, section, usual keys that can be
/// changed, and keys that always work, which no other action can take.
macro_rules! actions {
    ($($action:ident $name:literal $scope:ident [$($key:expr),*] [$($fixed:expr),*])*) => {
        /// Something the user can do, in the order it is listed in.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Action { $($action),* }

        impl Action {
            pub const ALL: &[Action] = &[$(Action::$action),*];

            pub fn name(self) -> &'static str {
                match self { $(Action::$action => $name),* }
            }

            pub fn scope(self) -> HelpScope {
                match self { $(Action::$action => HelpScope::$scope),* }
            }

            fn usual_keys(self) -> &'static [Key] {
                match self { $(Action::$action => const { &[$($key),*] }),* }
            }

            pub fn fixed_keys(self) -> &'static [Key] {
                match self { $(Action::$action => const { &[$($fixed),*] }),* }
            }
        }
    };
}

const fn ch(c: char) -> Key {
    Key::char(c)
}

const fn ctrl(c: char) -> Key {
    Key::with(KeyCode::Char(c), KeyModifiers::CONTROL)
}

const fn on(code: KeyCode) -> Key {
    Key::plain(code)
}

const fn shift(code: KeyCode) -> Key {
    Key::with(code, KeyModifiers::SHIFT)
}

actions! {
    PlayPause "play_pause" Playback [ch(' '), ch('p')] []
    Next "next" Playback [ch('N')] []
    Previous "previous" Playback [ch('P')] []
    Forward "forward" Playback [on(KeyCode::Right)] []
    Rewind "rewind" Playback [on(KeyCode::Left)] []
    ForwardMore "forward_more" Playback [shift(KeyCode::Right)] []
    RewindMore "rewind_more" Playback [shift(KeyCode::Left)] []
    VolumeUp "volume_up" Playback [ch('+'), ch('=')] []
    VolumeDown "volume_down" Playback [ch('-')] []
    Repeat "repeat" Playback [ch('r')] []
    Shuffle "shuffle" Playback [ch('z')] []

    Open "open" Track [] [on(KeyCode::Enter)]
    Enqueue "enqueue" Track [ch('a')] []
    PlayNext "play_next" Track [ch('A')] []
    Favorite "favorite" Track [ch('s')] []
    AddToPlaylist "add_to_playlist" Track [ch('m')] []
    GoToArtist "go_to_artist" Track [ch('v')] []
    GoToAlbum "go_to_album" Track [ch('V')] []
    Info "info" Track [ch('i')] []
    Download "download" Track [ch('D')] []

    ShuffleList "shuffle_list" List [ch('Z')] []
    SaveAlbum "save_album" List [ch('b')] []
    Filter "filter" List [ch('f')] []
    DownloadedOnly "downloaded_only" List [ch('F')] []
    Sort "sort" List [ch('o')] []
    InvertSort "invert_sort" List [ch('O')] []
    Back "back" List [on(KeyCode::Backspace)] [on(KeyCode::Esc)]

    Remove "remove" Queue [ch('d'), on(KeyCode::Delete), ch('x')] []
    MoveDown "move_down" Queue [ch('J')] []
    MoveUp "move_up" Queue [ch('K')] []
    SaveQueue "save_queue" Queue [ch('w')] []
    ClearQueue "clear_queue" Queue [ch('c')] []
    Undo "undo" Queue [ch('u')] []
    NewPlaylist "new_playlist" Queue [ch('n')] []
    RenamePlaylist "rename_playlist" Queue [ch('e')] []
    ImportPlaylist "import_playlist" Queue [ch('I')] []

    Search "search" Navigation [ch('/')] []
    SwitchPane "switch_pane" Navigation []
        [on(KeyCode::Tab), on(KeyCode::BackTab), ch('1'), ch('2'), ch('3')]
    OpenSection "open_section" Navigation []
        [ch('4'), ch('5'), ch('6'), ch('7'), ch('8'), ch('9')]
    Down "down" Navigation [ch('j')] [on(KeyCode::Down)]
    Up "up" Navigation [ch('k')] [on(KeyCode::Up)]
    PageDown "page_down" Navigation [on(KeyCode::PageDown), ctrl('d')] []
    PageUp "page_up" Navigation [on(KeyCode::PageUp), ctrl('u')] []
    Top "top" Navigation [ch('g')] []
    Bottom "bottom" Navigation [ch('G')] []

    Compact "compact" General [ch('0')] []
    Lyrics "lyrics" General [ch('t')] []
    FullLyrics "full_lyrics" General [ch('T')] []
    Meters "meters" General [ch('M')] []
    Rescan "rescan" General [ch('R')] []
    Language "language" General [ch('L')] []
    Help "help" General [ch('?')] [HELP_KEY]
    Quit "quit" General [ch('q')] [ctrl('c')]
}

impl Action {
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|action| action.name() == name)
    }

    /// Some only have keys that always work.
    pub fn can_change(self) -> bool {
        !self.usual_keys().is_empty()
    }
}

/// One or more keys, as they are written in the settings.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "WrittenKeys")]
pub enum KeyNames {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WrittenKeys {
    One(WrittenKey),
    Many(Vec<WrittenKey>),
}

/// The keys from 0 to 9 may come without quotes.
#[derive(Deserialize)]
#[serde(untagged)]
enum WrittenKey {
    Name(String),
    Digit(i64),
}

impl From<WrittenKeys> for KeyNames {
    fn from(written: WrittenKeys) -> Self {
        let name = |key| match key {
            WrittenKey::Name(name) => name,
            WrittenKey::Digit(digit) => digit.to_string(),
        };
        match written {
            WrittenKeys::One(key) => KeyNames::One(name(key)),
            WrittenKeys::Many(keys) => KeyNames::Many(keys.into_iter().map(name).collect()),
        }
    }
}

impl KeyNames {
    fn as_slice(&self) -> &[String] {
        match self {
            // Empty: this action has no key.
            KeyNames::One(name) if name.is_empty() => &[],
            KeyNames::One(name) => std::slice::from_ref(name),
            KeyNames::Many(names) => names,
        }
    }
}

/// Which key does what.
#[derive(Clone, Debug, PartialEq)]
pub struct Keymap {
    chosen: BTreeMap<Action, Vec<Key>>,
    actions: HashMap<Key, Action>,
    /// The keys of each action, first those that always work.
    keys: BTreeMap<Action, Vec<Key>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::with(BTreeMap::new())
    }
}

impl Keymap {
    /// The keymap of the settings, with what is wrong in them, which is ignored.
    pub fn new(settings: &BTreeMap<String, KeyNames>) -> (Self, Vec<String>) {
        let mut chosen = BTreeMap::new();
        let mut wrong = Vec::new();
        for (name, keys) in settings {
            let Some(action) = Action::from_name(name).filter(|action| action.can_change()) else {
                wrong.push(name.clone());
                continue;
            };
            let mut good = Vec::new();
            for key in keys.as_slice() {
                match Key::parse(key).filter(|key| !is_fixed(*key)) {
                    Some(key) => good.push(key),
                    None => wrong.push(format!("{name} = \"{key}\"")),
                }
            }
            if !good.is_empty() || keys.as_slice().is_empty() {
                chosen.insert(action, good);
            }
        }
        let keymap = Self::with(chosen);
        for (action, keys) in &keymap.chosen {
            // Another action has the same key, and came first.
            for key in keys
                .iter()
                .filter(|key| keymap.action(**key) != Some(*action))
            {
                let key = key.name().unwrap_or_default();
                wrong.push(format!("{} = \"{key}\"", action.name()));
            }
        }
        (keymap, wrong)
    }

    fn with(chosen: BTreeMap<Action, Vec<Key>>) -> Self {
        let mut actions = HashMap::new();
        let mut keys: BTreeMap<Action, Vec<Key>> = BTreeMap::new();
        let mut bind = |action: Action, wanted: &[Key]| {
            for key in wanted {
                if !actions.contains_key(key) {
                    actions.insert(*key, action);
                    keys.entry(action).or_default().push(*key);
                }
            }
        };
        for action in Action::ALL {
            bind(*action, action.fixed_keys());
        }
        for (action, wanted) in &chosen {
            bind(*action, wanted);
        }
        for action in Action::ALL {
            if !chosen.contains_key(action) {
                bind(*action, action.usual_keys());
            }
        }
        Self {
            chosen,
            actions,
            keys,
        }
    }

    pub fn action(&self, key: Key) -> Option<Action> {
        self.actions.get(&key).copied()
    }

    pub fn keys(&self, action: Action) -> &[Key] {
        self.keys.get(&action).map_or(&[], Vec::as_slice)
    }

    /// Whether the user chose the keys of this action.
    pub fn is_chosen(&self, action: Action) -> bool {
        self.chosen.contains_key(&action)
    }

    /// Gives `key` to an action, in place of the ones it had. Whoever had it
    /// before loses it.
    pub fn assign(&mut self, action: Action, key: Key) {
        let mut chosen = std::mem::take(&mut self.chosen);
        for keys in chosen.values_mut() {
            keys.retain(|other| *other != key);
        }
        chosen.insert(action, vec![key]);
        *self = Self::with(chosen);
    }

    /// Gives back to an action its usual keys, also when another one took them.
    pub fn reset(&mut self, action: Action) {
        let mut chosen = std::mem::take(&mut self.chosen);
        chosen.remove(&action);
        chosen.retain(|_, keys| {
            let had_some = !keys.is_empty();
            keys.retain(|key| !action.usual_keys().contains(key));
            // Without the key it had chosen, it goes back to its own.
            !had_some || !keys.is_empty()
        });
        *self = Self::with(chosen);
    }

    /// The keys chosen for an action, as they go in the settings.
    pub fn chosen_names(&self, action: Action) -> Option<Vec<String>> {
        let keys = self.chosen.get(&action)?;
        Some(keys.iter().filter_map(|key| key.name()).collect())
    }

    /// The key to suggest for an action, if it has one.
    pub fn label(&self, action: Action, t: &Text) -> Option<String> {
        match action {
            Action::OpenSection => Some("4-9".into()),
            _ => self.keys(action).first().map(|key| key.label(t)),
        }
    }

    /// All the keys of an action.
    pub fn labels(&self, action: Action, t: &Text) -> String {
        match action {
            Action::SwitchPane => "Tab  1 2 3".into(),
            Action::OpenSection => "4 … 9".into(),
            _ => {
                // First those that can be changed.
                let (fixed, own) = self.keys(action).split_at(action.fixed_keys().len());
                let labels: Vec<_> = own.iter().chain(fixed).map(|key| key.label(t)).collect();
                labels.join("  ")
            }
        }
    }

    /// Puts the keys in a text that names them by action: "Press {search}…".
    pub fn fill(&self, text: &str, t: &Text) -> String {
        let mut filled = String::with_capacity(text.len());
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('{') {
            let Some((name, after)) = after.split_once('}') else {
                break;
            };
            filled.push_str(before);
            match Action::from_name(name) {
                // Without a key, F1 is where to choose one.
                Some(action) => {
                    filled.push_str(&self.label(action, t).unwrap_or_else(|| HELP_KEY.label(t)))
                }
                None => {
                    filled.push('{');
                    filled.push_str(name);
                    filled.push('}');
                }
            }
            rest = after;
        }
        filled + rest
    }
}

/// Keys that always do the same, so that nobody remains locked in or out.
pub fn is_fixed(key: Key) -> bool {
    let mut all = Action::ALL.iter();
    all.any(|action| action.fixed_keys().contains(&key))
}

#[cfg(test)]
mod tests;
