//! Keeps the external programs musicah relies on working: `yt-dlp`, which
//! breaks whenever YouTube changes something and an old copy is around, and
//! Deno, which yt-dlp needs to see every audio format.
//!
//! - The newest working yt-dlp is used, be it the system one or a copy managed
//!   here, under the data directory. Nothing outside it is ever modified.
//! - While the interface is open, once a day and when playback fails in a way
//!   that points at yt-dlp, the latest official release is looked up in the
//!   background. A newer one is downloaded, checked against its published SHA-256 and started once before
//!   being used.
//! - The previous copy stays as a spare: if the current one cannot resolve a
//!   track that the spare can, musicah goes back to the spare until the next
//!   release.
//! - A new version of musicah itself is offered, and installed only if the user
//!   says so, there or with `musicah --update`.

mod copies;
mod own;
mod release;
mod toolbox;

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use copies::{Version, ffmpeg_version, find_in_path, program_version, scan_dirs};
pub use own::{
    OwnUpdate, remove_old_copies, update_in_background, update_own, updates_itself,
    watch_own_version,
};
use release::{latest_release, ytdlp_asset};
use toolbox::Toolbox;

/// Name that stands for "the best yt-dlp available".
pub const YTDLP: &str = "yt-dlp";

const YTDLP_REPO: &str = "https://github.com/yt-dlp/yt-dlp";
const DENO_REPO: &str = "https://github.com/denoland/deno";
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 3600);

/// Shortest time between two checks, also when playback keeps failing.
const MIN_CHECK_GAP: Duration = Duration::from_secs(3600);

/// The same while there is no yt-dlp at all.
const MISSING_CHECK_GAP: Duration = Duration::from_secs(30);

/// How long a failing track waits before the spare copy is tried again.
const SPARE_GAP: Duration = Duration::from_secs(600);

/// Deno only runs the scripts yt-dlp needs: it can stay behind for a while.
const DENO_CHECK_INTERVAL: Duration = Duration::from_secs(30 * 24 * 3600);

/// Longest wait for the very first download.
const FIRST_INSTALL_TIMEOUT: Duration = Duration::from_secs(300);

/// Something the user may want to know about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolEvent {
    /// First start without yt-dlp: it is being downloaded.
    Installing,
    Updated(String),
    /// There is no yt-dlp and it could not be downloaded.
    InstallFailed(String),
    /// The current version failed where this older one worked.
    RolledBack(String),
    /// This version of musicah is out.
    NewMusicah {
        version: String,
        /// Not already known from the last time.
        just_found: bool,
    },
    /// How much of it was downloaded, in hundredths.
    MusicahUpdating(u8),
    /// The program to start, in place of this one.
    MusicahUpdated(PathBuf),
    MusicahNotUpdated(String),
}

static TOOLBOX: OnceLock<Toolbox> = OnceLock::new();

/// Finds the installed copies and, when `update` is set, keeps them current in
/// the background. Returns immediately.
pub fn start(root: PathBuf, update: bool) {
    let toolbox = TOOLBOX.get_or_init(|| Toolbox::open(root));
    if !update || ytdlp_asset().is_none() {
        return;
    }
    // Set before anything can ask for yt-dlp, so that it waits.
    {
        let mut state = toolbox.lock();
        if state.ranked().is_empty() {
            state.installing = true;
            state.events.push_back(ToolEvent::Installing);
        }
    }
    let spawned = thread::Builder::new()
        .name("musicah-tools".into())
        .spawn(move || toolbox.run());
    if spawned.is_err() {
        toolbox.lock().installing = false;
    }
}

/// For the command line: makes sure yt-dlp exists, downloading it if needed.
pub fn prepare(root: PathBuf, update: bool) {
    let toolbox = TOOLBOX.get_or_init(|| Toolbox::open(root));
    if toolbox.lock().saved.system_version.is_none() {
        toolbox.measure_system();
    }
    if !update {
        return;
    }
    toolbox.show_progress();
    if ytdlp_asset().is_some() && toolbox.lock().ranked().is_empty() {
        eprintln!("getting yt-dlp (first time only) …");
        if let Err(err) = toolbox.update_ytdlp() {
            eprintln!("warning: cannot download yt-dlp: {err}");
        }
    }
    if toolbox.needs_deno() {
        eprintln!("getting Deno (first time only) …");
        toolbox.ensure_deno();
    }
}

/// The copy of a program that musicah uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub name: &'static str,
    /// `None`: not found.
    pub version: Option<String>,
    /// Kept by musicah, not by the system.
    pub managed: bool,
}

/// What is installed now, without downloading anything.
pub fn installed(root: PathBuf) -> [Installed; 3] {
    let toolbox = Toolbox::open(root);
    toolbox.measure_system();
    let state = toolbox.lock();
    let ytdlp = state.ranked().first().map(|copy| (*copy).clone());
    let system_deno = find_in_path("deno");
    let managed_deno = scan_dirs(&toolbox.root.join("deno")).pop();
    [
        Installed {
            name: "yt-dlp",
            managed: ytdlp
                .as_ref()
                .is_some_and(|copy| copy.program.starts_with(&toolbox.root)),
            version: ytdlp.map(|copy| copy.version.to_string()),
        },
        Installed {
            name: "Deno",
            managed: system_deno.is_none() && managed_deno.is_some(),
            version: match system_deno {
                Some(program) => program_version(&program).map(|version| version.to_string()),
                None => managed_deno.map(|(version, _)| version.to_string()),
            },
        },
        Installed {
            name: "ffmpeg",
            managed: own_ffmpeg().is_some(),
            version: ffmpeg().and_then(|program| ffmpeg_version(&program)),
        },
    ]
}

/// The latest release of `repo`, if it is newer than `current`.
pub fn newer_release(repo: &str, current: &str) -> crate::Result<Option<String>> {
    let (_, latest) = latest_release(repo)?;
    let newer = Version::parse(current).is_none_or(|current| latest > current);
    Ok(newer.then(|| latest.to_string()))
}

/// Lets anything waiting for the first download go, so the app can quit.
pub fn stop() {
    if let Some(toolbox) = TOOLBOX.get() {
        toolbox.lock().stopping = true;
        toolbox.changed.notify_all();
        own::finish_update();
    }
}

pub fn next_event() -> Option<ToolEvent> {
    TOOLBOX.get()?.lock().events.pop_front()
}

/// The ffmpeg to use for the rarer formats: the small one that the installer
/// puts next to musicah, or that of the system.
pub fn ffmpeg() -> Option<PathBuf> {
    own_ffmpeg().or_else(|| find_in_path("ffmpeg"))
}

fn own_ffmpeg() -> Option<PathBuf> {
    let name = format!("musicah-formats{}", std::env::consts::EXE_SUFFIX);
    let program = std::env::current_exe().ok()?.with_file_name(name);
    program.is_file().then_some(program)
}

/// A command for `binary`. [`YTDLP`] means the best copy available, waiting
/// for it if it is being downloaded for the first time.
pub fn command(binary: &str) -> Command {
    let toolbox = match TOOLBOX.get() {
        Some(toolbox) if binary == YTDLP => toolbox,
        _ => return Command::new(binary),
    };
    let program = toolbox
        .wait_for_ytdlp()
        .unwrap_or_else(|| PathBuf::from(binary));
    toolbox.command_for(&program)
}

/// The copy to try when the best one failed for a reason that may be its own.
pub fn spare_command() -> Option<(Command, String)> {
    let toolbox = TOOLBOX.get()?;
    let mut state = toolbox.lock();
    if state
        .last_spare_use
        .is_some_and(|at| at.elapsed() < SPARE_GAP)
    {
        return None;
    }
    let ranked = state.ranked();
    let (best, spare) = (ranked.first()?.version.clone(), (*ranked.get(1)?).clone());
    state.suspect = Some(best);
    state.last_spare_use = Some(Instant::now());
    drop(state);
    Some((
        toolbox.command_for(&spare.program),
        spare.version.to_string(),
    ))
}

/// The spare copy worked where the best one did not: use it from now on.
pub fn reject_suspect() {
    if let Some(toolbox) = TOOLBOX.get() {
        toolbox.reject_suspect();
    }
}

/// Playback failed in a way a newer yt-dlp may fix: look for one soon.
pub fn request_check() {
    if let Some(toolbox) = TOOLBOX.get() {
        toolbox.lock().check_requested = true;
        toolbox.changed.notify_all();
    }
}

#[cfg(test)]
mod tests;
