//! One key, with Ctrl, Alt or Shift: how it is written in the settings and how
//! it is shown.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::i18n::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    code: KeyCode,
    modifiers: KeyModifiers,
}

/// Names in the settings of the keys that write nothing.
const NAMED: [(&str, KeyCode); 15] = [
    ("space", KeyCode::Char(' ')),
    ("enter", KeyCode::Enter),
    ("esc", KeyCode::Esc),
    ("tab", KeyCode::Tab),
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("insert", KeyCode::Insert),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pageup", KeyCode::PageUp),
    ("pagedown", KeyCode::PageDown),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
];

const MODIFIERS: [(&str, KeyModifiers); 3] = [
    ("ctrl+", KeyModifiers::CONTROL),
    ("alt+", KeyModifiers::ALT),
    ("shift+", KeyModifiers::SHIFT),
];

impl Key {
    pub const fn plain(code: KeyCode) -> Self {
        Self::with(code, KeyModifiers::NONE)
    }

    pub const fn char(c: char) -> Self {
        Self::plain(KeyCode::Char(c))
    }

    pub const fn with(code: KeyCode, modifiers: KeyModifiers) -> Self {
        Self { code, modifiers }
    }

    /// The same key always gives the same value, however the terminal says it.
    pub fn from_event(event: KeyEvent) -> Self {
        let (mut code, mut modifiers) = (event.code, event.modifiers);
        modifiers &= KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT;
        match &mut code {
            KeyCode::Char(c) => {
                // The character already says it: "N", not Shift+"n".
                modifiers.remove(KeyModifiers::SHIFT);
                if modifiers == KeyModifiers::CONTROL | KeyModifiers::ALT {
                    // AltGr on Windows, which writes a character.
                    modifiers = KeyModifiers::NONE;
                } else if modifiers.contains(KeyModifiers::CONTROL) {
                    *c = c.to_ascii_lowercase();
                }
            }
            KeyCode::BackTab => modifiers.remove(KeyModifiers::SHIFT),
            _ => {}
        }
        Self { code, modifiers }
    }

    /// Reads "n", "N", "+", "space", "ctrl+d", "shift+left", "f5".
    pub fn parse(name: &str) -> Option<Self> {
        let mut rest = name;
        let mut modifiers = KeyModifiers::NONE;
        while let Some((modifier, after)) = MODIFIERS.iter().find_map(|(prefix, modifier)| {
            let start = rest.get(..prefix.len())?;
            let after = &rest[prefix.len()..];
            (start.eq_ignore_ascii_case(prefix) && !after.is_empty()).then_some((*modifier, after))
        }) {
            modifiers |= modifier;
            rest = after;
        }
        let mut code = parse_code(rest)?;
        if let KeyCode::Char(c) = &mut code
            && modifiers.contains(KeyModifiers::SHIFT)
        {
            *c = c.to_ascii_uppercase();
        }
        Some(Self::from_event(KeyEvent::new(code, modifiers)))
    }

    /// The name that [`Self::parse`] reads back; `None` for keys that cannot
    /// be chosen, such as those for the volume of the system.
    pub fn name(self) -> Option<String> {
        let code = match self.code {
            KeyCode::F(number) => format!("f{number}"),
            code => match NAMED.iter().find(|(_, named)| *named == code) {
                Some((name, _)) => (*name).to_owned(),
                None => match code {
                    KeyCode::Char(c) => c.to_string(),
                    _ => return None,
                },
            },
        };
        let mut name = String::new();
        for (prefix, modifier) in MODIFIERS {
            if self.modifiers.contains(modifier) {
                name.push_str(prefix);
            }
        }
        Some(name + &code)
    }

    /// What is written on the key.
    pub fn label(self, t: &Text) -> String {
        let code = match self.code {
            KeyCode::Char(' ') => t.key_space.into(),
            KeyCode::Char(c) if self.modifiers.contains(KeyModifiers::CONTROL) => {
                c.to_uppercase().to_string()
            }
            KeyCode::Char(c) => c.to_string(),
            KeyCode::F(number) => format!("F{number}"),
            KeyCode::Enter => t.key_enter.into(),
            KeyCode::Esc => "Esc".into(),
            KeyCode::Tab => "Tab".into(),
            KeyCode::BackTab => format!("{}+Tab", t.key_shift),
            KeyCode::Backspace => "Backspace".into(),
            KeyCode::Delete => t.key_delete.into(),
            KeyCode::Insert => t.key_insert.into(),
            KeyCode::Home => t.key_home.into(),
            KeyCode::End => t.key_end.into(),
            KeyCode::PageUp => t.key_page_up.into(),
            KeyCode::PageDown => t.key_page_down.into(),
            KeyCode::Up => "↑".into(),
            KeyCode::Down => "↓".into(),
            KeyCode::Left => "←".into(),
            KeyCode::Right => "→".into(),
            _ => "?".into(),
        };
        let mut label = String::new();
        for (modifier, name) in [
            (KeyModifiers::CONTROL, "Ctrl"),
            (KeyModifiers::ALT, "Alt"),
            (KeyModifiers::SHIFT, t.key_shift),
        ] {
            if self.modifiers.contains(modifier) {
                label.push_str(name);
                label.push('+');
            }
        }
        label + &code
    }
}

fn parse_code(name: &str) -> Option<KeyCode> {
    let mut chars = name.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return (!only.is_control()).then_some(KeyCode::Char(only));
    }
    let name = name.to_ascii_lowercase();
    if let Some((_, code)) = NAMED.iter().find(|(named, _)| *named == name) {
        return Some(*code);
    }
    let number = name.strip_prefix('f')?.parse().ok()?;
    (1..=24).contains(&number).then_some(KeyCode::F(number))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Language, text};

    #[test]
    fn names_go_both_ways() {
        for name in [
            "n",
            "N",
            "+",
            " ",
            "è",
            "space",
            "ctrl+d",
            "ctrl++",
            "shift+left",
            "f5",
            "alt+x",
            "ctrl+alt+up",
        ] {
            let key = Key::parse(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(Key::parse(&key.name().unwrap()), Some(key), "{name}");
        }
        assert_eq!(Key::parse("Shift+n"), Key::parse("N"));
        assert_eq!(Key::parse("CTRL+D"), Key::parse("ctrl+d"));
        for wrong in ["", "f0", "f99", "banana", "ctrl+", "hyper+x"] {
            assert_eq!(Key::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_key_is_the_same_however_the_terminal_says_it() {
        let press = |c, modifiers| Key::from_event(KeyEvent::new(KeyCode::Char(c), modifiers));
        assert_eq!(press('N', KeyModifiers::SHIFT), Key::char('N'));
        assert_eq!(press('N', KeyModifiers::NONE), Key::char('N'));
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert_eq!(press('@', altgr), Key::char('@'), "AltGr on Windows");
        assert_ne!(press('d', KeyModifiers::CONTROL), Key::char('d'));
    }

    #[test]
    fn labels_follow_the_language() {
        let label = |name, language| Key::parse(name).unwrap().label(text(language));
        assert_eq!(label("space", Language::It), "Spazio");
        assert_eq!(label("shift+left", Language::En), "Shift+←");
        assert_eq!(label("ctrl+d", Language::It), "Ctrl+D");
    }
}
