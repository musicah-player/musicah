//! Keys and settings changed from the interface.

use std::path::Path;

use toml_edit::{Array, DocumentMut, Value};

use crate::config::SearchSource;
use crate::engine::Command;
use crate::engine::output::list_outputs;
use crate::i18n;
use crate::keymap::{Action, Key, Keymap};
use crate::logging;
use crate::paths::expand_tilde;
use crate::settings_file::{self, set};
use crate::tui::state::{AppState, SearchMode, Setting};

use super::{KeyCtx, switch_language};

pub(in crate::tui) fn assign_key(state: &mut AppState, path: &Path, action: Action, key: Key) {
    let mut keymap = state.keymap.clone();
    keymap.assign(action, key);
    use_keymap(state, path, action, keymap);
}

pub(in crate::tui) fn reset_key(state: &mut AppState, path: &Path, action: Action) {
    let mut keymap = state.keymap.clone();
    keymap.reset(action);
    use_keymap(state, path, action, keymap);
}

/// The keys of other actions may change too, when one is taken from them.
fn use_keymap(state: &mut AppState, path: &Path, changed: Action, keymap: Keymap) {
    let before = std::mem::replace(&mut state.keymap, keymap);
    let after = state.keymap.clone();
    save(state, path, |document| {
        for action in Action::ALL.iter().copied() {
            let names = after.chosen_names(action);
            if action == changed || names != before.chosen_names(action) {
                set(document, Some("keys"), action.name(), names.map(keys_value));
            }
        }
    });
}

fn keys_value(names: Vec<String>) -> Value {
    match names.as_slice() {
        [] => "".into(),
        [only] => only.as_str().into(),
        _ => names.iter().map(String::as_str).collect::<Array>().into(),
    }
}

/// Writes to the settings. The change is good until the end also when it cannot
/// be saved.
fn save(state: &mut AppState, path: &Path, edit: impl FnOnce(&mut DocumentMut)) {
    if let Err(err) = settings_file::change(path, edit) {
        logging::warn("config", &format!("cannot save the settings: {err}"));
        let reason = err.to_string();
        let reason = reason.lines().next().unwrap_or_default();
        state.set_toast(format!(
            "{}: {reason}",
            state.text().toast_settings_not_saved
        ));
    }
}

/// Asks the system for its outputs, to choose among them.
pub(in crate::tui) fn list_audio_outputs(state: &mut AppState) {
    state.outputs = list_outputs()
        .into_iter()
        .map(|output| output.name)
        .collect();
}

/// Moves a setting to its next value, or to the one before.
pub(in crate::tui) fn change_setting(
    state: &mut AppState,
    ctx: &mut KeyCtx<'_>,
    setting: Setting,
    forward: bool,
) {
    let path = ctx.config_path;
    match setting {
        Setting::Language => switch_language(state, ctx),
        Setting::Meters => state.show_meters = !state.show_meters,
        // It is typed: see `save_folder`.
        Setting::Folder => {}
        Setting::Loudness => {
            let enabled = !state.settings.normalization.enabled;
            state.settings.normalization.enabled = enabled;
            let command = Command::SetNormalization(state.settings.normalization);
            ctx.engine.send(command);
            save(state, path, |document| {
                set(
                    document,
                    Some("normalization"),
                    "enabled",
                    Some(enabled.into()),
                );
            });
        }
        Setting::Lyrics => {
            let enabled = !state.settings.lyrics;
            state.settings.lyrics = enabled;
            state.lyrics.beside = enabled;
            save(state, path, |document| {
                set(document, None, "lyrics", Some(enabled.into()));
            });
        }
        Setting::Source => {
            let sources = [
                (SearchSource::YouTubeMusic, "youtube_music"),
                (SearchSource::YouTube, "youtube"),
                (SearchSource::SoundCloud, "soundcloud"),
            ];
            let current = state.settings.default_source;
            let (source, name) = step(&sources, |(source, _)| *source == current, forward);
            state.settings.default_source = source;
            state.default_search_mode = SearchMode::from_config_default(source);
            save(state, path, |document| {
                set(document, None, "default_source", Some(name.into()));
            });
        }
        Setting::Output => {
            let current = state.chosen_output().map(str::to_owned);
            // The first is the choice of the system.
            let mut outputs = vec![None];
            outputs.extend(state.outputs.iter().cloned().map(Some));
            let output = step(&outputs, |output| *output == current, forward);
            state.settings.audio_device = output.clone();
            save(state, path, |document| {
                set(document, None, "audio_device", output.map(Value::from));
            });
        }
    }
}

/// The value after the current one, or before it, going round.
fn step<T: Clone>(values: &[T], is_current: impl Fn(&T) -> bool, forward: bool) -> T {
    let current = values.iter().position(is_current).unwrap_or(0);
    let by = if forward { 1 } else { values.len() - 1 };
    values[(current + by) % values.len()].clone()
}

/// `false` when there is no such folder.
pub(in crate::tui) fn save_folder(state: &mut AppState, path: &Path, typed: &str) -> bool {
    let typed = typed.trim();
    let folder = expand_tilde(Path::new(typed));
    if !folder.is_absolute() || !folder.is_dir() {
        return false;
    }
    if folder != state.settings.music_dir {
        state.settings.music_dir = folder;
        save(state, path, |document| {
            set(document, None, "music_dir", Some(typed.into()));
        });
    }
    true
}

impl AppState {
    /// The output in the settings, with its whole name if it is connected.
    pub(in crate::tui) fn chosen_output(&self) -> Option<&str> {
        let wanted = self.settings.audio_device.as_deref()?.trim();
        if wanted.is_empty() {
            return None;
        }
        let lower = wanted.to_lowercase();
        let mut outputs = self.outputs.iter();
        let connected = outputs.find(|output| output.to_lowercase().contains(&lower));
        Some(connected.map_or(wanted, String::as_str))
    }

    pub(in crate::tui) fn text(&self) -> &'static i18n::Text {
        i18n::text(self.language)
    }
}
