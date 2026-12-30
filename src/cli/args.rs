//! Command line arguments.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::import::is_explicit;
use crate::links;
use crate::logo::{self, Logo};
use crate::paths::expand_tilde;
use crate::source::identify::is_audio_name;
use crate::types::TrackRef;

pub(super) const USAGE: &str = "\
Usage:
  musicah                                      Launch the interactive TUI
  musicah tui                                  Launch the interactive TUI
  musicah play <file | URL | search words> [options]
  musicah download <URL | search words> [--dir <DIR>]
  musicah search <search words> [--limit <N>] [--json]
  musicah <file | URL | search words> [options]
  musicah --info [--logo <NAME>]               Show versions, audio outputs and statistics
  musicah --update                             Install the latest version of musicah

Targets:
  a local audio file, a YouTube / YouTube Music / SoundCloud URL (resolved
  with yt-dlp), any other HTTP(S) audio URL, or free text to search
  (YouTube Music by default; configurable via default_source in config.toml)

Options:
  --volume <0..100>  Initial volume percentage (default: config, 85)
  --no-norm          Disable loudness normalization
  --paused           Load the track paused
  --dir <DIR>        Destination folder for `download` (default: config music_dir)
  --limit <1..50>    How many songs `search` shows (default: 10)
  --json             Print what `search` finds as JSON, for other programs
  -h, --help         Show this help
  -V, --version      Show the version

Keys:
  Space / p          Play or pause
  Left / Right       Seek -5 s / +5 s
  Shift+Left / h     Seek -30 s
  Shift+Right / l    Seek +30 s
  + / = / Up         Volume +5%
  - / Down           Volume -5%
  q / Esc / Ctrl+C   Stop and quit";

/// Parsed command line.
#[derive(Debug, PartialEq)]
pub(super) enum Action {
    Tui,
    Help,
    Version,
    /// Information screen, with a logo other than the configured one.
    Info(Option<&'static Logo>),
    Update,
    Play(PlayArgs),
    Download(DownloadArgs),
    Search(SearchArgs),
}

#[derive(Debug, PartialEq)]
pub(super) struct SearchArgs {
    pub(super) query: OsString,
    pub(super) limit: usize,
    pub(super) json: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct DownloadArgs {
    /// YouTube / SoundCloud URL or search query.
    pub(super) target: OsString,
    /// Optional destination folder override (defaults to `config.music_dir`).
    pub(super) dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
pub(super) struct PlayArgs {
    /// Several words are joined with spaces (a search query).
    pub(super) target: OsString,
    /// `None`: use the configured volume.
    pub(super) volume: Option<f32>,
    pub(super) normalize: bool,
    pub(super) paused: bool,
}

/// What the command-line target designates.
#[derive(Debug, PartialEq)]
pub(super) enum Target {
    File(PathBuf),
    /// YouTube or SoundCloud: resolved through yt-dlp.
    Online(TrackRef),
    /// Any other HTTP(S) URL, played directly.
    Url(String),
    Query(String),
}

/// Classifies a target. `exists` is injected so the function stays pure.
pub(super) fn classify(target: &OsStr, exists: impl Fn(&Path) -> bool) -> Target {
    let text = target.to_string_lossy();
    match links::track_ref(&text) {
        Some(TrackRef::Http(url)) => return Target::Url(url),
        Some(online) => return Target::Online(online),
        None => {}
    }
    let path = expand_tilde(Path::new(target));
    if exists(&path) || is_audio_name(&path) || is_explicit(&text) {
        Target::File(path)
    } else {
        Target::Query(text.trim().to_string())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum CliError {
    MissingTarget,
    UnknownOption(String),
    MissingValue(&'static str),
    InvalidVolume(String),
    InvalidLimit(String),
    UnknownLogo(String),
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CliError::MissingTarget => {
                write!(f, "missing target: a file, a URL or some search words")
            }
            CliError::UnknownOption(option) => write!(f, "unknown option `{option}`"),
            CliError::MissingValue(option) => write!(f, "option `{option}` needs a value"),
            CliError::UnknownLogo(name) => {
                let names: Vec<&str> = logo::names().collect();
                write!(
                    f,
                    "unknown logo `{name}`: choose one of {}",
                    names.join(", ")
                )
            }
            CliError::InvalidLimit(value) => {
                write!(
                    f,
                    "invalid limit `{value}`: expected an integer from 1 to 50"
                )
            }
            CliError::InvalidVolume(value) => {
                write!(
                    f,
                    "invalid volume `{value}`: expected an integer from 0 to 100"
                )
            }
        }
    }
}

impl std::error::Error for CliError {}

pub(super) fn parse_args<I, S>(args: I) -> Result<Action, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut args = args.into_iter().map(Into::into);
    let _program = args.next();
    let rest: Vec<OsString> = args.collect();
    let Some(first) = rest.first() else {
        return Ok(Action::Tui);
    };
    match first.to_str() {
        Some("tui") if rest.len() == 1 => Ok(Action::Tui),
        Some("-h" | "--help") => Ok(Action::Help),
        Some("-V" | "--version") => Ok(Action::Version),
        Some("--info") => parse_info(&rest[1..]),
        Some("--update") => match rest.get(1).map(|arg| arg.to_string_lossy()) {
            None => Ok(Action::Update),
            Some(arg) if matches!(&*arg, "-h" | "--help") => Ok(Action::Help),
            Some(arg) => Err(CliError::UnknownOption(arg.into_owned())),
        },
        Some("play") => parse_play(&rest[1..]),
        Some("download") => parse_download(&rest[1..]),
        Some("search") => parse_search(&rest[1..]),
        Some(option) if option.starts_with('-') => Err(CliError::UnknownOption(option.to_owned())),
        _ => parse_play(&rest),
    }
}

fn parse_info(args: &[OsString]) -> Result<Action, CliError> {
    let mut chosen = None;
    let mut args = args.iter().map(|arg| arg.to_string_lossy());
    while let Some(arg) = args.next() {
        match arg.as_ref() {
            "-h" | "--help" => return Ok(Action::Help),
            "--logo" => {
                let name = args.next().ok_or(CliError::MissingValue("--logo"))?;
                chosen = Some(
                    logo::find(&name).ok_or_else(|| CliError::UnknownLogo(name.into_owned()))?,
                );
            }
            other => return Err(CliError::UnknownOption(other.to_owned())),
        }
    }
    Ok(Action::Info(chosen))
}

fn parse_play(args: &[OsString]) -> Result<Action, CliError> {
    let mut target = None;
    let mut volume = None;
    let mut normalize = true;
    let mut paused = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Action::Help),
            Some("-V" | "--version") => return Ok(Action::Version),
            Some("--volume") => {
                let value = args.next().ok_or(CliError::MissingValue("--volume"))?;
                let text = value
                    .to_str()
                    .ok_or_else(|| CliError::InvalidVolume(value.to_string_lossy().into_owned()))?;
                let percent = text
                    .parse::<u32>()
                    .map_err(|_| CliError::InvalidVolume(text.to_owned()))?;
                if percent > 100 {
                    return Err(CliError::InvalidVolume(text.to_owned()));
                }
                volume = Some(percent as f32 / 100.0);
            }
            Some("--no-norm") => normalize = false,
            Some("--paused") => paused = true,
            Some("--") => args
                .by_ref()
                .for_each(|extra| set_target(&mut target, extra)),
            Some(option) if option.starts_with('-') => {
                return Err(CliError::UnknownOption(option.to_owned()));
            }
            _ => set_target(&mut target, arg),
        }
    }
    let target = target.ok_or(CliError::MissingTarget)?;
    Ok(Action::Play(PlayArgs {
        target,
        volume,
        normalize,
        paused,
    }))
}

fn parse_download(args: &[OsString]) -> Result<Action, CliError> {
    let mut target = None;
    let mut dir = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Action::Help),
            Some("-V" | "--version") => return Ok(Action::Version),
            Some("--dir") => {
                let value = args.next().ok_or(CliError::MissingValue("--dir"))?;
                dir = Some(PathBuf::from(value));
            }
            Some("--") => args
                .by_ref()
                .for_each(|extra| set_target(&mut target, extra)),
            Some(option) if option.starts_with('-') => {
                return Err(CliError::UnknownOption(option.to_owned()));
            }
            _ => set_target(&mut target, arg),
        }
    }
    let target = target.ok_or(CliError::MissingTarget)?;
    Ok(Action::Download(DownloadArgs { target, dir }))
}

fn parse_search(args: &[OsString]) -> Result<Action, CliError> {
    let mut query = None;
    let mut limit = 10;
    let mut json = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Action::Help),
            Some("-V" | "--version") => return Ok(Action::Version),
            Some("--limit") => {
                let value = args.next().ok_or(CliError::MissingValue("--limit"))?;
                let value = value.to_string_lossy();
                limit = value
                    .parse()
                    .ok()
                    .filter(|limit| (1..=50).contains(limit))
                    .ok_or_else(|| CliError::InvalidLimit(value.into_owned()))?;
            }
            Some("--json") => json = true,
            Some("--") => args
                .by_ref()
                .for_each(|extra| set_target(&mut query, extra)),
            Some(option) if option.starts_with('-') => {
                return Err(CliError::UnknownOption(option.to_owned()));
            }
            _ => set_target(&mut query, arg),
        }
    }
    let query = query.ok_or(CliError::MissingTarget)?;
    Ok(Action::Search(SearchArgs { query, limit, json }))
}

/// Adds a positional argument: several words form one search query.
fn set_target(target: &mut Option<OsString>, value: &OsString) {
    match target {
        Some(existing) => {
            existing.push(" ");
            existing.push(value);
        }
        None => *target = Some(value.clone()),
    }
}
