//! The terminal interface: library, playlists and search on the left, the
//! current list in the middle, queue and cover on the right.

mod actions;
mod app;
pub mod download_pool;
mod keys;
mod library_views;
mod news;
mod play_control;
mod playback;
mod playlist_reader;
mod resume;
mod session;
mod sort;
pub mod state;
mod terminal;
pub mod ui;
pub mod worker;

use std::io;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

use crate::config::Config;
use crate::library::Library;
use crate::logging;
use crate::paths::{default_config_path, default_library_path};

use app::App;
use terminal::TerminalGuard;

/// Problems stay on screen longer than other messages.
const FAILURE_TOAST_DURATION: Duration = Duration::from_secs(8);

/// Online tracks that were only looked at are remembered for this long.
const KEEP_BROWSED: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Runs the terminal interface until the user quits.
pub fn run() -> ExitCode {
    let _ = logging::init();
    logging::info("tui", "starting musicah TUI");

    let (config, config_error) = Config::load_or_default(&default_config_path());
    let db_path = default_library_path();
    let library = match Library::open(&db_path) {
        Ok(lib) => lib,
        Err(err) => {
            eprintln!("error: cannot open library {}: {err}", db_path.display());
            return ExitCode::FAILURE;
        }
    };

    match library.forget_browsed(KEEP_BROWSED) {
        Ok(0) => {}
        Ok(count) => logging::info("library", &format!("forgot {count} browsed tracks")),
        Err(err) => logging::warn("library", &format!("cannot forget browsed tracks: {err}")),
    }

    let mut app = App::new(config, library, &db_path);
    if let Some(err) = config_error {
        logging::warn("config", &format!("falling back to defaults: {err}"));
        app.report_config_error(&err);
    }

    // After the app, so that the terminal is restored before the threads of
    // the app are waited for.
    let mut term = match TerminalGuard::enter() {
        Ok(guard) => guard,
        Err(err) => {
            eprintln!("error: cannot initialize terminal: {err}");
            return ExitCode::FAILURE;
        }
    };
    app.run(&mut term.terminal);
    drop(term);
    // Again here, where the command can be typed.
    if let Some(notice) = app.new_version_notice() {
        println!("{notice}");
    }
    logging::info("tui", "exiting musicah TUI");
    let Some(program) = app.start_instead.take() else {
        return ExitCode::SUCCESS;
    };
    // The library and the sound card are free for the new one.
    drop(app);
    let err = start_instead(&program);
    eprintln!("error: cannot start {}: {err}", program.display());
    ExitCode::FAILURE
}

/// Goes on as `program`. Returns only if it does not start.
fn start_instead(program: &Path) -> io::Error {
    let mut command = Command::new(program);
    #[cfg(unix)]
    {
        std::os::unix::process::CommandExt::exec(&mut command)
    }
    // Windows cannot do that: this one waits, or the terminal would take the
    // keys back.
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(err) => err,
    }
}
