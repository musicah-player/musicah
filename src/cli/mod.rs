//! The commands of `musicah`. Without any, the terminal interface opens.

mod args;
mod download;
mod info;
mod output;
mod play;
mod search;
mod update;

use std::process::ExitCode;

use crate::browser;
use crate::catalog::Catalog;
use crate::config::{Config, SearchSource};
use crate::paths::{default_config_path, default_tools_dir};
use crate::source::ytdlp::YtDlp;
use crate::tools;
use crate::types::TrackInfo;

use args::{Action, Target, USAGE, parse_args};
use download::run_download;
use output::format_track;
use play::play;
use search::run_search;

/// Online targets need yt-dlp.
fn prepare_tools(target: &Target, config: &Config) {
    if matches!(target, Target::Online(_) | Target::Query(_)) {
        tools::prepare(default_tools_dir(), config.update_tools);
    }
}

/// Entry point used by `main`.
pub fn run() -> ExitCode {
    // Not for people: musicah starts itself this way.
    let mut arguments = std::env::args_os().skip(1);
    if arguments
        .next()
        .is_some_and(|first| first == browser::COMMAND)
    {
        return browser::keep(arguments);
    }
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
        Ok(Action::Update) => update::run(),
        Ok(Action::Play(args)) => play(args),
        Ok(Action::Download(args)) => run_download(args),
        Ok(Action::Search(args)) => run_search(args),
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

/// Searches the default source and takes the first song it finds.
fn first_result(config: &Config, ytdlp: &YtDlp, query: &str) -> Result<TrackInfo, String> {
    let source = match config.default_source {
        SearchSource::YouTubeMusic => "YouTube Music",
        SearchSource::YouTube => "YouTube",
        SearchSource::SoundCloud => "SoundCloud",
    };
    eprintln!("searching {source} for \"{query}\" …");
    let found = Catalog::new(ytdlp.clone())
        .search_songs(config.default_source, query, 1)
        .map_err(|err| err.to_string())?;
    let first = found.into_iter().next();
    let first = first.ok_or_else(|| format!("no results for \"{query}\""))?;
    eprintln!("found: {}", format_track(&first));
    Ok(first)
}

#[cfg(test)]
mod tests;
