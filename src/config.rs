//! User configuration loaded from `config.toml`.
//!
//! The file is optional: a missing file means "use the defaults". Every field
//! is optional as well, so a partial file keeps the defaults for everything it
//! does not mention.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::dsp::gain::Normalization;
use crate::i18n::Language;
use crate::keymap::KeyNames;
use crate::paths::expand_tilde;

/// Default online catalog source for searches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum SearchSource {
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
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Local music folder for offline tracks (default: `~/Music`).
    pub music_dir: PathBuf,
    /// Output device to play on, by name or part of it (`None` = the system's
    /// choice). `musicah --info` lists the names.
    pub audio_device: Option<String>,
    /// Linear volume when there is no previous session, clamped to `0.0..=1.0` (default: `0.85`).
    pub volume: f32,
    /// Loudness normalization settings (default: `Normalization::default()`).
    pub normalization: Normalization,
    /// Default online catalog source for searches.
    pub default_source: SearchSource,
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
    /// Say when a new version of musicah is out (default: `true`).
    pub update_notice: bool,
    /// Look for the lyrics of each track that starts, and show them (default:
    /// `true`).
    pub lyrics: bool,
    /// Name of the logo to show (see [`crate::logo`]); an unknown one means the
    /// default.
    pub logo: String,
    /// Keys chosen by the user, by the name of what they do (see
    /// [`crate::keymap`]).
    pub keys: BTreeMap<String, KeyNames>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            music_dir: PathBuf::from("~/Music"),
            audio_device: None,
            volume: 0.85,
            normalization: Normalization::default(),
            default_source: SearchSource::default(),
            language: Language::default(),
            download_parallel: DEFAULT_DOWNLOAD_PARALLEL,
            stream_resolve_attempts: DEFAULT_STREAM_RESOLVE_ATTEMPTS,
            update_tools: true,
            update_notice: true,
            lyrics: true,
            logo: crate::logo::DEFAULT.to_owned(),
            keys: BTreeMap::new(),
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
        match std::fs::read_to_string(path) {
            Ok(input) => Self::from_toml_str(&input).map(Self::with_home),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(Self::default().with_home())
            }
            Err(err) => Err(crate::Error::Io(err)),
        }
    }

    /// Like [`Config::load`], with the defaults for a file that cannot be
    /// used. The error comes along so that the user can be told.
    pub fn load_or_default(path: &Path) -> (Self, Option<crate::Error>) {
        match Self::load(path) {
            Ok(config) => (config, None),
            Err(err) => (Self::default().with_home(), Some(err)),
        }
    }

    fn with_home(mut self) -> Self {
        self.music_dir = expand_tilde(&self.music_dir);
        self
    }

    /// Parses a TOML document, keeping the defaults for omitted fields.
    ///
    /// This function only parses: it does not touch the filesystem or the
    /// environment. In particular `~/` is expanded by [`Config::load`], not
    /// here.
    pub fn from_toml_str(input: &str) -> crate::Result<Self> {
        let mut config: Self = toml::from_str(input).map_err(toml_error)?;
        config.fix_ranges();
        Ok(config)
    }

    /// Brings every number back to a value that makes sense. A NaN would turn
    /// the whole output into NaN samples.
    fn fix_ranges(&mut self) {
        let defaults = Self::default();
        let finite_or = |value: f32, default: f32| if value.is_finite() { value } else { default };
        self.volume = finite_or(self.volume, defaults.volume).clamp(0.0, 1.0);
        let norm = &mut self.normalization;
        norm.target_lufs = finite_or(norm.target_lufs, defaults.normalization.target_lufs);
        norm.max_boost_db =
            finite_or(norm.max_boost_db, defaults.normalization.max_boost_db).max(0.0);
        self.download_parallel = self.download_parallel.clamp(1, 8);
        self.stream_resolve_attempts = self.stream_resolve_attempts.clamp(1, 10);
    }
}

pub(crate) fn toml_error(err: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> crate::Error {
    crate::Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::home_dir;
    use crate::temp_dir::TempDir;

    #[test]
    fn missing_file_returns_defaults() {
        let dir = TempDir::new();
        let path = dir.join("missing.toml");
        assert!(!path.exists());
        let config = Config::load(&path).unwrap();
        // Defaults, with `~/Music` expanded like a loaded file would be.
        let expected = Config {
            music_dir: expand_tilde(&Config::default().music_dir),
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
        assert_eq!(config.default_source, SearchSource::YouTubeMusic);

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
        let config =
            Config::from_toml_str("[normalization]\ntarget_lufs = nan\nmax_boost_db = inf")
                .unwrap();
        assert_eq!(
            config.normalization.target_lufs,
            Normalization::default().target_lufs
        );
        assert_eq!(
            config.normalization.max_boost_db,
            Normalization::default().max_boost_db
        );
        let config = Config::from_toml_str("[normalization]\nmax_boost_db = -3.0").unwrap();
        assert_eq!(config.normalization.max_boost_db, 0.0);
    }

    #[test]
    fn every_setting_is_read() {
        let config = Config::from_toml_str(
            r#"
            music_dir = "/srv/music"
            audio_device = "pipewire-alsa"
            volume = 0.5
            default_source = "soundcloud"
            language = "it"
            download_parallel = 6
            stream_resolve_attempts = 7
            update_tools = false
            update_notice = false
            lyrics = false
            logo = "soft"
            [normalization]
            enabled = false
            target_lufs = -18.0
            max_boost_db = 3.0
            [keys]
            next = "."
            meters = 0
            quit = ["q", "ctrl+q"]
            "#,
        );
        assert_eq!(
            config.unwrap(),
            Config {
                music_dir: PathBuf::from("/srv/music"),
                audio_device: Some("pipewire-alsa".to_owned()),
                volume: 0.5,
                normalization: Normalization {
                    enabled: false,
                    target_lufs: -18.0,
                    max_boost_db: 3.0
                },
                default_source: SearchSource::SoundCloud,
                language: Language::It,
                download_parallel: 6,
                stream_resolve_attempts: 7,
                update_tools: false,
                update_notice: false,
                lyrics: false,
                logo: "soft".to_owned(),
                keys: BTreeMap::from([
                    ("meters".to_owned(), KeyNames::One("0".to_owned())),
                    ("next".to_owned(), KeyNames::One(".".to_owned())),
                    (
                        "quit".to_owned(),
                        KeyNames::Many(vec!["q".to_owned(), "ctrl+q".to_owned()])
                    ),
                ]),
            }
        );
    }

    #[test]
    fn default_source_names() {
        assert_eq!(
            Config::from_toml_str("default_source = \"youtube_music\"")
                .unwrap()
                .default_source,
            SearchSource::YouTubeMusic
        );
        assert_eq!(
            Config::from_toml_str("default_source = \"youtube\"")
                .unwrap()
                .default_source,
            SearchSource::YouTube
        );
        assert_eq!(
            Config::from_toml_str("default_source = \"soundcloud\"")
                .unwrap()
                .default_source,
            SearchSource::SoundCloud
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
        let dir = TempDir::new();
        let path = dir.join("config.toml");
        std::fs::write(&path, "volume = \n").unwrap();
        let (config, error) = Config::load_or_default(&path);
        assert!(error.is_some());
        assert_eq!(config.music_dir, home_dir().expect("home").join("Music"));
    }
}
