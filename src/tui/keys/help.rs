//! Keys in the window of commands and settings.

use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent};

use crate::keymap::{Key, is_fixed};
use crate::tui::actions::{
    KeyCtx, assign_key, change_setting, list_audio_outputs, reset_key, save_folder,
};
use crate::tui::state::{AppState, HelpMode, HelpTab, HelpWindow, KeyRefused, Overlay, Setting};

use super::types_text;

const PAGE: usize = 10;

pub(super) fn handle_help_key(key: KeyEvent, state: &mut AppState, ctx: &mut KeyCtx<'_>) {
    // Out of the state while it changes; closing it is not putting it back.
    let Overlay::Help(mut window) = std::mem::take(&mut state.overlay) else {
        return;
    };
    let stays_open = match window.mode {
        HelpMode::NewKey { .. } => {
            choose_key(key, &mut window, state, ctx.config_path);
            true
        }
        HelpMode::Folder { .. } => {
            type_folder(key, &mut window, state, ctx.config_path);
            true
        }
        HelpMode::Browse => browse(key, &mut window, state, ctx),
    };
    if stays_open {
        state.overlay = Overlay::Help(window);
    }
}

/// `false` to close the window.
fn browse(
    key: KeyEvent,
    window: &mut HelpWindow,
    state: &mut AppState,
    ctx: &mut KeyCtx<'_>,
) -> bool {
    let count = match window.tab {
        HelpTab::Commands => state.listed_commands(window).len(),
        HelpTab::Settings => Setting::ALL.len(),
    };
    let last = count.saturating_sub(1);
    match key.code {
        KeyCode::Esc | KeyCode::F(1) => return false,
        KeyCode::Tab | KeyCode::BackTab => {
            let other = match window.tab {
                HelpTab::Commands => HelpTab::Settings,
                HelpTab::Settings => HelpTab::Commands,
            };
            *window = HelpWindow::open(other);
            if other == HelpTab::Settings {
                list_audio_outputs(state);
            }
        }
        KeyCode::Down => window.selected = (window.selected + 1).min(last),
        KeyCode::Up => window.selected = window.selected.saturating_sub(1),
        KeyCode::PageDown => window.selected = (window.selected + PAGE).min(last),
        KeyCode::PageUp => window.selected = window.selected.saturating_sub(PAGE),
        KeyCode::Home => window.selected = 0,
        KeyCode::End => window.selected = last,
        _ => match window.tab {
            HelpTab::Commands => browse_commands(key, window, state, ctx.config_path),
            HelpTab::Settings => browse_settings(key, window, state, ctx),
        },
    }
    true
}

fn browse_commands(key: KeyEvent, window: &mut HelpWindow, state: &mut AppState, config: &Path) {
    let selected = state.listed_commands(window).get(window.selected).copied();
    let selected = selected.filter(|action| action.can_change());
    match key.code {
        KeyCode::Enter => {
            if let Some(action) = selected {
                window.mode = HelpMode::NewKey {
                    action,
                    refused: None,
                };
            }
        }
        KeyCode::Delete => {
            if let Some(action) = selected {
                reset_key(state, config, action);
            }
        }
        KeyCode::Backspace => {
            window.filter.pop();
            window.selected = 0;
        }
        KeyCode::Char(c) if types_text(key) => {
            window.filter.push(c);
            window.selected = 0;
        }
        _ => {}
    }
}

fn browse_settings(
    key: KeyEvent,
    window: &mut HelpWindow,
    state: &mut AppState,
    ctx: &mut KeyCtx<'_>,
) {
    let setting = window.setting();
    match key.code {
        KeyCode::Enter | KeyCode::Char(' ') if setting == Setting::Folder => {
            window.mode = HelpMode::Folder {
                path: crate::paths::display_dir(&state.settings.music_dir),
                missing: false,
            };
        }
        KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right => {
            change_setting(state, ctx, setting, true);
        }
        KeyCode::Left => change_setting(state, ctx, setting, false),
        _ => {}
    }
}

fn choose_key(event: KeyEvent, window: &mut HelpWindow, state: &mut AppState, config: &Path) {
    let HelpMode::NewKey { action, refused } = &mut window.mode else {
        return;
    };
    let action = *action;
    let key = Key::from_event(event);
    if event.code == KeyCode::Esc {
        window.mode = HelpMode::Browse;
        return;
    }
    let again = matches!(refused, Some(KeyRefused::Taken(before, _)) if *before == key);
    *refused = match state.keymap.action(key) {
        _ if key.name().is_none() && !is_fixed(key) => Some(KeyRefused::Unusable),
        _ if is_fixed(key) => Some(KeyRefused::Fixed(key)),
        Some(other) if other != action && !again => Some(KeyRefused::Taken(key, other)),
        _ => None,
    };
    if refused.is_none() {
        window.mode = HelpMode::Browse;
        assign_key(state, config, action, key);
    }
}

fn type_folder(key: KeyEvent, window: &mut HelpWindow, state: &mut AppState, config: &Path) {
    let HelpMode::Folder { path, missing } = &mut window.mode else {
        return;
    };
    match key.code {
        KeyCode::Esc => window.mode = HelpMode::Browse,
        KeyCode::Enter => {
            *missing = !save_folder(state, config, path);
            if !*missing {
                window.mode = HelpMode::Browse;
            }
        }
        KeyCode::Backspace => _ = path.pop(),
        KeyCode::Char(c) if types_text(key) => path.push(c),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crossterm::event::KeyModifiers;

    use super::*;
    use crate::config::{Config, SearchSource};
    use crate::i18n::Language;
    use crate::keymap::{Action, Keymap};
    use crate::temp_dir::TempDir;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Finds `action` in the window and presses Enter on it.
    fn start(state: &AppState, action: Action) -> HelpWindow {
        let mut window = HelpWindow::default();
        let mut commands = state.listed_commands(&window).into_iter();
        window.selected = commands.position(|listed| listed == action).unwrap();
        window.mode = HelpMode::NewKey {
            action,
            refused: None,
        };
        window
    }

    #[test]
    fn a_new_key_is_saved_and_found_at_the_next_start() {
        let dir = TempDir::new();
        let config = dir.join("config.toml");
        fs::write(&config, "volume = 0.5 # mine\n").unwrap();
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);

        let mut window = start(&state, Action::VolumeUp);
        choose_key(press(KeyCode::Char('.')), &mut window, &mut state, &config);
        assert_eq!(window.mode, HelpMode::Browse);

        // Already of another action: it asks for the same key again.
        let mut window = start(&state, Action::VolumeDown);
        choose_key(press(KeyCode::Char('n')), &mut window, &mut state, &config);
        assert!(matches!(
            window.mode,
            HelpMode::NewKey {
                refused: Some(_),
                ..
            }
        ));
        choose_key(press(KeyCode::Char('n')), &mut window, &mut state, &config);
        assert_eq!(window.mode, HelpMode::Browse);

        let saved = Config::load(&config).unwrap();
        assert_eq!(saved.volume, 0.5);
        let (keymap, wrong) = Keymap::new(&saved.keys);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert_eq!(keymap, state.keymap);
        assert_eq!(keymap.action(Key::char('n')), Some(Action::VolumeDown));
        assert!(keymap.keys(Action::NewPlaylist).is_empty());

        // Delete gives the usual key back, and leaves no trace in the file.
        for action in [Action::VolumeUp, Action::VolumeDown] {
            let mut window = start(&state, action);
            window.mode = HelpMode::Browse;
            browse_commands(press(KeyCode::Delete), &mut window, &mut state, &config);
        }
        assert_eq!(state.keymap, Keymap::default());
        let text = fs::read_to_string(&config).unwrap();
        assert_eq!(text, "volume = 0.5 # mine\n");
    }

    #[test]
    fn keys_that_always_work_are_refused() {
        let dir = TempDir::new();
        let config = dir.join("config.toml");
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let mut window = start(&state, Action::VolumeUp);
        for code in [
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::F(1),
            KeyCode::Char('1'),
        ] {
            for _ in 0..2 {
                choose_key(press(code), &mut window, &mut state, &config);
                assert!(matches!(
                    window.mode,
                    HelpMode::NewKey {
                        refused: Some(KeyRefused::Fixed(_)),
                        ..
                    }
                ));
            }
        }
        choose_key(press(KeyCode::Esc), &mut window, &mut state, &config);
        assert_eq!(window.mode, HelpMode::Browse);
        assert!(!config.exists());
    }

    #[test]
    fn the_music_folder_must_exist() {
        let dir = TempDir::new();
        let config = dir.join("config.toml");
        let mut state = AppState::new(SearchSource::YouTubeMusic, Language::En);
        let mut window = HelpWindow::open(HelpTab::Settings);
        let folder = |path: String| HelpMode::Folder {
            path,
            missing: false,
        };
        window.mode = folder(dir.join("nowhere").display().to_string());
        type_folder(press(KeyCode::Enter), &mut window, &mut state, &config);
        assert!(matches!(
            window.mode,
            HelpMode::Folder { missing: true, .. }
        ));
        window.mode = folder(dir.display().to_string());
        type_folder(press(KeyCode::Enter), &mut window, &mut state, &config);
        assert_eq!(window.mode, HelpMode::Browse);
        assert_eq!(Config::load(&config).unwrap().music_dir, dir.to_path_buf());
    }
}
