//! User configuration loaded from `config.toml`.
//!
//! The file is optional: a missing file means "use the defaults". Every field
//! is optional as well, so a partial file keeps the defaults for everything it
//! does not mention.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::dsp::gain::Normalization;
use crate::i18n::Language;
use crate::queue::RepeatMode;

/// Default online catalog source for searches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DefaultSearchSource {
    #[default]
    #[serde(rename = "youtube_music")]
    YouTubeMusic,
    #[serde(rename = "youtube")]
    YouTube,
    #[serde(rename = "soundcloud")]
    SoundCloud,
}

/// Default number of concurrent offline downloads (`1..=8`).
pub const DEFAULT_DOWNLOAD_PARALLEL: usize = 4;

/// Default maximum attempts when resolving/starting an online stream (`1..=10`).
pub const DEFAULT_STREAM_RESOLVE_ATTEMPTS: u32 = 5;

/// User configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Local music folder for offline tracks (default: `~/Music`).
    pub music_dir: PathBuf,
    /// Optional PipeWire/output device name (`None` = system default; stored in
    /// config now, wired to `CpalOutput` later).
    pub audio_device: Option<String>,
    /// Initial linear volume clamped to `0.0..=1.0` (default: `0.85`).
    pub volume: f32,
    /// Loudness normalization settings (default: `Normalization::default()`).
    pub normalization: Normalization,
    /// Default online catalog source for searches.
    pub default_source: DefaultSearchSource,
    /// Interface language (`en` default, `it` for Italian).
    pub language: Language,
    /// Maximum number of concurrent offline downloads in the TUI (clamped `1..=8`, default `4`).
    pub download_parallel: usize,
    /// Maximum attempts to fetch a working stream URL before reporting an error
    /// when starting an online track (clamped `1..=10`, default `5`).
    pub stream_resolve_attempts: u32,
    /// Keep a current yt-dlp (and Deno, if missing) in the data directory
    /// (default: `true`). `false` uses only what the system provides.
    pub update_tools: bool,
    /// Name of the logo to show (see [`crate::logo`]); an unknown one means the
    /// default.
    pub logo: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            music_dir: PathBuf::from("~/Music"),
            audio_device: None,
            volume: 0.85,
            normalization: Normalization::default(),
            default_source: DefaultSearchSource::default(),
            language: Language::default(),
            download_parallel: DEFAULT_DOWNLOAD_PARALLEL,
            stream_resolve_attempts: DEFAULT_STREAM_RESOLVE_ATTEMPTS,
            update_tools: true,
            logo: crate::logo::DEFAULT.to_owned(),
        }
    }
}

impl Config {
    /// Loads the configuration from `path`.
    ///
    /// A missing file is not an error: it returns [`Config::default()`]. A
    /// leading `~/` in `music_dir` is expanded to the current home directory
    /// and `volume` is clamped to `0.0..=1.0`.
    pub fn load(path: &Path) -> crate::Result<Self> {
        let mut config = match std::fs::read_to_string(path) {
            Ok(input) => Self::from_toml_str(&input)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => return Err(crate::Error::Io(err)),
        };
        // Also for the defaults (`~/Music`) when there is no file.
        config.music_dir = expand_tilde(&config.music_dir, home_dir().as_deref());
        Ok(config)
    }

    /// Like [`Config::load`], with the defaults for a file that cannot be
    /// used. The error comes along so that the user can be told.
    pub fn load_or_default(path: &Path) -> (Self, Option<crate::Error>) {
        match Self::load(path) {
            Ok(config) => (config, None),
            Err(err) => {
                let mut config = Self::default();
                config.music_dir = expand_tilde(&config.music_dir, home_dir().as_deref());
                (config, Some(err))
            }
        }
    }

    /// Parses a TOML document, keeping the defaults for omitted fields.
    ///
    /// This function only parses: it does not touch the filesystem or the
    /// environment. In particular `~/` is expanded by [`Config::load`], not
    /// here.
    pub fn from_toml_str(input: &str) -> crate::Result<Self> {
        let file: ConfigFile = toml::from_str(input).map_err(toml_error)?;
        Ok(Self::from_file(file))
    }

    /// Serializes the configuration as a TOML document.
    pub fn to_toml_string(&self) -> crate::Result<String> {
        let file = ConfigFile::from(self);
        toml::to_string(&file).map_err(toml_error)
    }

    /// Saves the configuration to `path`, creating its parent directories.
    pub fn save(&self, path: &Path) -> crate::Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let input = self.to_toml_string()?;
        std::fs::write(path, input)?;
        Ok(())
    }

    fn from_file(file: ConfigFile) -> Self {
        let defaults = Self::default();
        let volume = if file.volume.is_finite() {
            file.volume.clamp(0.0, 1.0)
        } else {
            defaults.volume
        };
        Config {
            music_dir: file.music_dir,
            audio_device: file.audio_device,
            volume,
            normalization: Normalization::from(file.normalization),
            default_source: file.default_source,
            language: file.language,
            download_parallel: file.download_parallel.clamp(1, 8),
            stream_resolve_attempts: file.stream_resolve_attempts.clamp(1, 10),
            update_tools: file.update_tools,
            logo: file.logo,
        }
    }
}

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

/// Expands a leading `~` component using `home`.
///
/// Paths that do not start with `~`, or calls without a known home directory,
/// are returned unchanged. This function is pure: it never reads the
/// environment.
pub(crate) fn expand_tilde(path: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    match path.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => path.to_path_buf(),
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

fn toml_error(err: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> crate::Error {
    crate::Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

/// On-disk representation of [`Config`].
#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct ConfigFile {
    music_dir: PathBuf,
    audio_device: Option<String>,
    volume: f32,
    normalization: NormalizationFile,
    default_source: DefaultSearchSource,
    language: Language,
    download_parallel: usize,
    stream_resolve_attempts: u32,
    update_tools: bool,
    logo: String,
}

impl Default for ConfigFile {
    fn default() -> Self {
        ConfigFile::from(&Config::default())
    }
}

impl From<&Config> for ConfigFile {
    fn from(config: &Config) -> Self {
        ConfigFile {
            music_dir: config.music_dir.clone(),
            audio_device: config.audio_device.clone(),
            volume: config.volume,
            normalization: NormalizationFile::from(config.normalization),
            default_source: config.default_source,
            language: config.language,
            download_parallel: config.download_parallel,
            stream_resolve_attempts: config.stream_resolve_attempts,
            update_tools: config.update_tools,
            logo: config.logo.clone(),
        }
    }
}

/// Serde mirror of [`Normalization`], which does not implement serde itself.
#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct NormalizationFile {
    enabled: bool,
    target_lufs: f32,
    max_boost_db: f32,
}

impl Default for NormalizationFile {
    fn default() -> Self {
        NormalizationFile::from(Normalization::default())
    }
}

impl From<Normalization> for NormalizationFile {
    fn from(normalization: Normalization) -> Self {
        NormalizationFile {
            enabled: normalization.enabled,
            target_lufs: normalization.target_lufs,
            max_boost_db: normalization.max_boost_db,
        }
    }
}

impl From<NormalizationFile> for Normalization {
    /// Non-finite values fall back to the defaults (a NaN gain would turn the
    /// whole output into NaN samples); the boost cannot be negative.
    fn from(file: NormalizationFile) -> Self {
        let defaults = Normalization::default();
        let finite_or = |v: f32, d: f32| if v.is_finite() { v } else { d };
        Normalization {
            enabled: file.enabled,
            target_lufs: finite_or(file.target_lufs, defaults.target_lufs),
            max_boost_db: finite_or(file.max_boost_db, defaults.max_boost_db).max(0.0),
        }
    }
}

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
    /// Level meters under the track list (`M` in the TUI).
    pub show_meters: bool,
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
    view_sorts: HashMap<String, SortSpec>,
}

fn enabled() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after the epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "musicah-config-{}-{nanos}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn missing_file_returns_defaults() {
        let path = unique_temp_path("missing.toml");
        assert!(!path.exists());
        let config = Config::load(&path).unwrap();
        // Defaults, with `~/Music` expanded like a loaded file would be.
        let expected = Config {
            music_dir: expand_tilde(&Config::default().music_dir, home_dir().as_deref()),
            ..Config::default()
        };
        assert_eq!(config, expected);
    }

    #[test]
    fn empty_toml_returns_defaults() {
        assert_eq!(Config::from_toml_str("").unwrap(), Config::default());
    }

    #[test]
    fn partial_toml_keeps_defaults() {
        let config = Config::from_toml_str("volume = 0.5").unwrap();
        assert_eq!(config.volume, 0.5);
        assert_eq!(config.music_dir, Config::default().music_dir);
        assert_eq!(config.audio_device, None);
        assert_eq!(config.normalization, Normalization::default());
        assert_eq!(config.default_source, DefaultSearchSource::YouTubeMusic);

        let config = Config::from_toml_str("[normalization]\nenabled = false").unwrap();
        assert_eq!(
            config.normalization,
            Normalization {
                enabled: false,
                ..Normalization::default()
            }
        );
        assert_eq!(config.volume, Config::default().volume);
    }

    #[test]
    fn volume_is_clamped() {
        assert_eq!(Config::from_toml_str("volume = -0.2").unwrap().volume, 0.0);
        assert_eq!(Config::from_toml_str("volume = 1.8").unwrap().volume, 1.0);
        assert_eq!(
            Config::from_toml_str("volume = nan").unwrap().volume,
            Config::default().volume
        );
    }

    #[test]
    fn non_finite_normalization_falls_back_to_defaults() {
        let config = Config::from_toml_str("[normalization]\ntarget_lufs = nan\nmax_boost_db = inf").unwrap();
        assert_eq!(config.normalization.target_lufs, Normalization::default().target_lufs);
        assert_eq!(config.normalization.max_boost_db, Normalization::default().max_boost_db);
        let config = Config::from_toml_str("[normalization]\nmax_boost_db = -3.0").unwrap();
        assert_eq!(config.normalization.max_boost_db, 0.0);
    }

    #[test]
    fn toml_round_trip() {
        let config = Config {
            music_dir: PathBuf::from("/srv/music"),
            audio_device: Some("pipewire-alsa".to_owned()),
            volume: 0.5,
            normalization: Normalization {
                enabled: false,
                target_lufs: -18.0,
                max_boost_db: 3.0,
            },
            default_source: DefaultSearchSource::SoundCloud,
            language: Language::It,
            download_parallel: 6,
            stream_resolve_attempts: 7,
            update_tools: false,
            logo: "soft".to_owned(),
        };
        let input = config.to_toml_string().unwrap();
        assert_eq!(Config::from_toml_str(&input).unwrap(), config);

        let default = Config::default();
        let input = default.to_toml_string().unwrap();
        assert_eq!(Config::from_toml_str(&input).unwrap(), default);
    }

    #[test]
    fn default_source_names() {
        assert_eq!(
            Config::from_toml_str("default_source = \"youtube_music\"")
                .unwrap()
                .default_source,
            DefaultSearchSource::YouTubeMusic
        );
        assert_eq!(
            Config::from_toml_str("default_source = \"youtube\"")
                .unwrap()
                .default_source,
            DefaultSearchSource::YouTube
        );
        assert_eq!(
            Config::from_toml_str("default_source = \"soundcloud\"")
                .unwrap()
                .default_source,
            DefaultSearchSource::SoundCloud
        );
    }

    #[test]
    fn expand_tilde_with_home() {
        let home = Path::new("/home/user");
        assert_eq!(
            expand_tilde(Path::new("~/Music"), Some(home)),
            PathBuf::from("/home/user/Music")
        );
        assert_eq!(
            expand_tilde(Path::new("~"), Some(home)),
            PathBuf::from("/home/user")
        );
        assert_eq!(
            expand_tilde(Path::new("/absolute/music"), Some(home)),
            PathBuf::from("/absolute/music")
        );
        assert_eq!(
            expand_tilde(Path::new("relative/music"), Some(home)),
            PathBuf::from("relative/music")
        );
    }

    #[test]
    fn expand_tilde_without_home() {
        assert_eq!(
            expand_tilde(Path::new("~/Music"), None),
            PathBuf::from("~/Music")
        );
        assert_eq!(
            expand_tilde(Path::new("/absolute/music"), None),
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

    #[test]
    fn invalid_toml_is_invalid_data() {
        match Config::from_toml_str("volume = [") {
            Err(crate::Error::Io(err)) => {
                assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
            }
            other => panic!("expected Error::Io, got {other:?}"),
        }
    }

    #[test]
    fn save_creates_parent_directories() {
        let dir = unique_temp_path("save");
        let path = dir.join("nested/config.toml");
        let config = Config {
            music_dir: PathBuf::from("/srv/music"),
            ..Config::default()
        };
        config.save(&path).unwrap();
        assert!(path.is_file());
        assert_eq!(Config::load(&path).unwrap(), config);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn session_state_round_trips_and_clamps() {
        let dir = unique_temp_path("session");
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
        };
        state.save(&path).unwrap();
        assert_eq!(SessionState::load(&path), Some(state));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn language_defaults_to_english_and_parses_italian() {
        let def = Config::from_toml_str("").unwrap();
        assert_eq!(def.language, Language::En);
        let it = Config::from_toml_str("language = \"it\"\n").unwrap();
        assert_eq!(it.language, Language::It);
    }

    #[test]
    fn download_parallel_defaults_and_clamps() {
        assert_eq!(Config::from_toml_str("").unwrap().download_parallel, 4);
        assert_eq!(
            Config::from_toml_str("download_parallel = 0\n")
                .unwrap()
                .download_parallel,
            1
        );
        assert_eq!(
            Config::from_toml_str("download_parallel = 99\n")
                .unwrap()
                .download_parallel,
            8
        );
        assert_eq!(
            Config::from_toml_str("download_parallel = 3\n")
                .unwrap()
                .download_parallel,
            3
        );
    }

    #[test]
    fn stream_resolve_attempts_defaults_and_clamps() {
        assert_eq!(
            Config::from_toml_str("").unwrap().stream_resolve_attempts,
            DEFAULT_STREAM_RESOLVE_ATTEMPTS
        );
        assert_eq!(
            Config::from_toml_str("stream_resolve_attempts = 0\n")
                .unwrap()
                .stream_resolve_attempts,
            1
        );
        assert_eq!(
            Config::from_toml_str("stream_resolve_attempts = 99\n")
                .unwrap()
                .stream_resolve_attempts,
            10
        );
        assert_eq!(
            Config::from_toml_str("stream_resolve_attempts = 7\n")
                .unwrap()
                .stream_resolve_attempts,
            7
        );
    }

    #[test]
    fn an_invalid_file_falls_back_to_usable_defaults() {
        let path = std::env::temp_dir().join(format!("musicah-config-{}.toml", std::process::id()));
        std::fs::write(&path, "volume = \n").unwrap();
        let (config, error) = Config::load_or_default(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(error.is_some());
        assert_eq!(config.music_dir, home_dir().expect("home").join("Music"));
    }
}
