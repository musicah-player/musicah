//! Minimal interactive command-line player.
//!
//! Usage: `musicah play <file | URL | search words>` (or without `play`).
//! Local files get their tags (and ReplayGain/R128) read; YouTube and
//! SoundCloud URLs and free-text queries are resolved through `yt-dlp`, and
//! an expired stream URL is renewed in the background. While playing, the
//! keyboard controls pause, seek and volume; the technical line is refreshed
//! a few times per second from the public engine status.

mod args;
mod download;
mod info;
mod output;
mod play;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::config::Config;
use crate::paths::{default_config_path, default_tools_dir, expand_tilde, home_dir};
use crate::tools;

use args::{Action, Target, USAGE, parse_args};
use download::run_download;
use play::play;

/// Online targets need yt-dlp.
fn prepare_tools(target: &Target, config: &Config) {
    if matches!(target, Target::Online(_) | Target::Query(_)) {
        tools::prepare(default_tools_dir(), config.update_tools);
    }
}

/// Entry point used by `main`.
pub fn run() -> ExitCode {
    match parse_args(std::env::args_os()) {
        Ok(Action::Tui) => crate::tui::run(),
        Ok(Action::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Action::Version) => {
            println!("musicah {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(Action::Info(logo)) => info::run(logo),
        Ok(Action::Play(args)) => play(args),
        Ok(Action::Download(args)) => run_download(args),
        Err(err) => {
            eprintln!("error: {err}\n\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}

/// The configuration, warning on the terminal when it cannot be used.
pub(crate) fn load_config() -> Config {
    let (config, error) = Config::load_or_default(&default_config_path());
    if let Some(err) = error {
        eprintln!("warning: cannot read the configuration ({err}); using defaults");
    }
    config
}

fn expand_cli_tilde(path: &Path) -> PathBuf {
    expand_tilde(path, home_dir().as_deref())
}

#[cfg(test)]
mod tests;
