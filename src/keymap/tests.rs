use std::collections::{BTreeMap, HashSet};

use super::*;
use crate::i18n::{Language, text};

fn keymap(settings: &[(&str, &str)]) -> (Keymap, Vec<String>) {
    let settings: BTreeMap<_, _> = settings
        .iter()
        .map(|(action, key)| ((*action).to_owned(), KeyNames::One((*key).to_owned())))
        .collect();
    Keymap::new(&settings)
}

fn key(name: &str) -> Key {
    Key::parse(name).unwrap()
}

#[test]
fn usual_keys_never_clash_and_can_be_written() {
    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    for action in Action::ALL {
        assert!(names.insert(action.name()), "{}", action.name());
        for key in action.fixed_keys().iter().chain(action.usual_keys()) {
            assert!(seen.insert(*key), "{key:?} of {action:?}");
        }
        for key in action.usual_keys() {
            assert_eq!(Key::parse(&key.name().unwrap()), Some(*key));
        }
    }
}

#[test]
fn a_chosen_key_replaces_the_usual_ones() {
    let (keys, wrong) = keymap(&[("volume_up", ".")]);
    assert!(wrong.is_empty());
    assert_eq!(keys.action(key(".")), Some(Action::VolumeUp));
    assert_eq!(keys.action(key("+")), None);
    assert_eq!(keys.action(key("-")), Some(Action::VolumeDown));
}

#[test]
fn a_chosen_key_wins_over_the_usual_key_of_another_action() {
    let (keys, _) = keymap(&[("volume_up", "n")]);
    assert_eq!(keys.action(key("n")), Some(Action::VolumeUp));
    assert!(keys.keys(Action::NewPlaylist).is_empty());
}

#[test]
fn wrong_settings_are_reported_and_ignored() {
    let (keys, wrong) = keymap(&[
        ("volume_up", "banana"),
        ("fly", "x"),
        ("quit", "esc"),
        ("open", "o"),
        ("meters", ""),
        ("next", "x"),
        ("lyrics", "x"),
    ]);
    assert_eq!(wrong.len(), 5, "{wrong:?}");
    assert!(wrong.contains(&"lyrics = \"x\"".to_owned()), "{wrong:?}");
    assert_eq!(keys.action(key("+")), Some(Action::VolumeUp));
    assert_eq!(keys.action(key("q")), Some(Action::Quit));
    assert!(keys.keys(Action::Meters).is_empty(), "no key on purpose");
}

#[test]
fn assigning_takes_the_key_and_resetting_gives_it_back() {
    let mut keys = Keymap::default();
    keys.assign(Action::VolumeUp, key("n"));
    assert_eq!(keys.action(key("n")), Some(Action::VolumeUp));
    // Another action takes it, and the first one remains without.
    keys.assign(Action::Repeat, key("n"));
    assert_eq!(keys.action(key("n")), Some(Action::Repeat));
    assert_eq!(keys.chosen_names(Action::VolumeUp), Some(Vec::new()));

    keys.reset(Action::NewPlaylist);
    assert_eq!(keys.action(key("n")), Some(Action::NewPlaylist));
    assert_eq!(
        keys.action(key("r")),
        Some(Action::Repeat),
        "back to its own"
    );
    keys.reset(Action::VolumeUp);
    assert_eq!(keys, Keymap::default());
}

#[test]
fn texts_name_the_key_in_use() {
    let t = text(Language::En);
    let (keys, _) = keymap(&[("search", "ctrl+f"), ("rescan", "")]);
    assert_eq!(keys.fill("Press {search} now", t), "Press Ctrl+F now");
    assert_eq!(keys.fill("In {dir}, {rescan}", t), "In {dir}, F1");
}
