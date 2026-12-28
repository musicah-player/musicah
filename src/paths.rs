//! Where musicah keeps its files.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Path of the configuration file:
/// `$XDG_CONFIG_HOME/musicah/config.toml`, then
/// `$HOME/.config/musicah/config.toml`, then `./config.toml`.
/// On Windows: `%APPDATA%\\musicah\\config.toml`.
pub fn default_config_path() -> PathBuf {
    if cfg!(windows) {
        return windows_dir("APPDATA", "").join("config.toml");
    }
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = home_dir();
    let xdg_missing = xdg.as_ref().is_none_or(|value| value.is_empty());
    if xdg_missing && home.is_none() {
        return PathBuf::from("config.toml");
    }
    xdg_dir(xdg, home.as_deref(), ".config", "musicah").join("config.toml")
}

/// Data directory: `$XDG_DATA_HOME/musicah` or `$HOME/.local/share/musicah`;
/// `%LOCALAPPDATA%\\musicah\\data` on Windows.
pub fn default_data_dir() -> PathBuf {
    app_dir("XDG_DATA_HOME", ".local/share", "data")
}

/// The database of the library.
pub fn default_library_path() -> PathBuf {
    default_data_dir().join("library.db")
}

/// Cache directory: `$XDG_CACHE_HOME/musicah` or `$HOME/.cache/musicah`;
/// `%LOCALAPPDATA%\\musicah\\cache` on Windows.
pub fn default_cache_dir() -> PathBuf {
    app_dir("XDG_CACHE_HOME", ".cache", "cache")
}

/// State directory: `$XDG_STATE_HOME/musicah` or `$HOME/.local/state/musicah`;
/// `%LOCALAPPDATA%\\musicah\\state` on Windows.
pub fn default_state_dir() -> PathBuf {
    app_dir("XDG_STATE_HOME", ".local/state", "state")
}

/// Programs managed by musicah (see [`crate::tools`]).
pub fn default_tools_dir() -> PathBuf {
    default_data_dir().join("tools")
}

fn app_dir(xdg_var: &str, fallback_rel: &str, windows_name: &str) -> PathBuf {
    if cfg!(windows) {
        return windows_dir("LOCALAPPDATA", windows_name);
    }
    xdg_dir(
        std::env::var_os(xdg_var),
        home_dir().as_deref(),
        fallback_rel,
        "musicah",
    )
}

/// `%VAR%\\musicah\\name`, next to the program when the variable is missing.
fn windows_dir(var: &str, name: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("musicah")
        .join(name)
}

/// Expands a leading `~` component. Other paths are returned unchanged.
pub(crate) fn expand_tilde(path: &Path) -> PathBuf {
    expand_tilde_to(path, home_dir().as_deref())
}

fn expand_tilde_to(path: &Path, home: Option<&Path>) -> PathBuf {
    match (path.strip_prefix("~"), home) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

/// Builds an application directory from an XDG variable and a home fallback.
///
/// `xdg_var` wins when it is set and non-empty. Otherwise the directory is
/// `home/fallback_rel/app`; without a home directory the relative
/// `fallback_rel/app` is returned. This function is pure: it never reads the
/// environment.
pub(crate) fn xdg_dir(
    xdg_var: Option<OsString>,
    home: Option<&Path>,
    fallback_rel: &str,
    app: &str,
) -> PathBuf {
    if let Some(xdg) = xdg_var.filter(|value| !value.is_empty()) {
        return PathBuf::from(xdg).join(app);
    }
    match home {
        Some(home) => home.join(fallback_rel).join(app),
        None => PathBuf::from(fallback_rel).join(app),
    }
}

/// Home directory of the user, if known.
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `dir` with the home directory shortened to `~`.
pub(crate) fn display_dir(dir: &Path) -> String {
    home_dir()
        .and_then(|home| {
            dir.strip_prefix(home)
                .ok()
                .map(|rest| format!("~/{}", rest.display()))
        })
        .unwrap_or_else(|| dir.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_tilde_with_home() {
        let home = Path::new("/home/user");
        assert_eq!(
            expand_tilde_to(Path::new("~/Music"), Some(home)),
            PathBuf::from("/home/user/Music")
        );
        assert_eq!(
            expand_tilde_to(Path::new("~"), Some(home)),
            PathBuf::from("/home/user")
        );
        assert_eq!(
            expand_tilde_to(Path::new("/absolute/music"), Some(home)),
            PathBuf::from("/absolute/music")
        );
        assert_eq!(
            expand_tilde_to(Path::new("relative/music"), Some(home)),
            PathBuf::from("relative/music")
        );
    }

    #[test]
    fn expand_tilde_without_home() {
        assert_eq!(
            expand_tilde_to(Path::new("~/Music"), None),
            PathBuf::from("~/Music")
        );
        assert_eq!(
            expand_tilde_to(Path::new("/absolute/music"), None),
            PathBuf::from("/absolute/music")
        );
    }

    #[test]
    fn xdg_dir_prefers_non_empty_xdg() {
        assert_eq!(
            xdg_dir(
                Some(OsString::from("/xdg/config")),
                Some(Path::new("/home/user")),
                ".config",
                "musicah"
            ),
            PathBuf::from("/xdg/config/musicah")
        );
    }

    #[test]
    fn xdg_dir_falls_back_on_empty_xdg() {
        assert_eq!(
            xdg_dir(
                Some(OsString::new()),
                Some(Path::new("/home/user")),
                ".config",
                "musicah"
            ),
            PathBuf::from("/home/user/.config/musicah")
        );
    }

    #[test]
    fn xdg_dir_falls_back_on_missing_xdg() {
        assert_eq!(
            xdg_dir(None, Some(Path::new("/home/user")), ".cache", "musicah"),
            PathBuf::from("/home/user/.cache/musicah")
        );
    }

    #[test]
    fn xdg_dir_without_xdg_or_home() {
        assert_eq!(
            xdg_dir(None, None, ".local/share", "musicah"),
            PathBuf::from(".local/share/musicah")
        );
    }
}
