//! Keeps the external programs musicah relies on working: `yt-dlp`, which
//! breaks whenever YouTube changes something and an old copy is around, and
//! Deno, which yt-dlp needs to see every audio format.
//!
//! - The newest working yt-dlp is used, be it the system one or a copy managed
//!   here, under the data directory. Nothing outside it is ever modified.
//! - Once a day, and when playback fails in a way that points at yt-dlp, the
//!   latest official release is looked up in the background. A newer one is
//!   downloaded, checked against its published SHA-256 and started once before
//!   being used.
//! - The previous copy stays as a spare: if the current one cannot resolve a
//!   track that the spare can, musicah goes back to the spare until the next
//!   release.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ureq::ResponseExt;

use crate::logging;
use crate::source::http;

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
/// Far above any real release; stops a runaway download.
const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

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
}

/// Dotted numeric version, such as `2026.12.12`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version(Vec<u32>);

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let parts: Option<Vec<u32>> = text
            .trim()
            .trim_start_matches('v')
            .split('.')
            .map(|part| part.parse().ok())
            .collect();
        parts.map(Version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // yt-dlp versions are dates, with two-digit months and days.
        let is_date = self.0.first().is_some_and(|year| *year > 2000);
        for (i, part) in self.0.iter().enumerate() {
            match i {
                0 => write!(f, "{part}")?,
                _ if is_date => write!(f, ".{part:02}")?,
                _ => write!(f, ".{part}")?,
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Copy {
    version: Version,
    program: PathBuf,
}

/// What is remembered between sessions, in `tools.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// Unix time of the last completed check.
    checked_at: u64,
    system_version: Option<String>,
    /// Version that failed where an older one worked.
    rejected: Option<String>,
    /// Release that does not start on this system.
    broken: Option<String>,
    /// The same for Deno.
    broken_deno: Option<String>,
    /// Unix time of the last check for a newer Deno.
    deno_checked_at: u64,
}

#[derive(Default)]
struct State {
    system: Option<Copy>,
    managed: Vec<Copy>,
    saved: Saved,
    installing: bool,
    stopping: bool,
    check_requested: bool,
    last_check_attempt: Option<Instant>,
    last_spare_use: Option<Instant>,
    /// The best copy when the spare one was tried.
    suspect: Option<Version>,
    events: VecDeque<ToolEvent>,
}

impl State {
    /// Every copy, the best first. A rejected version only comes last.
    fn ranked(&self) -> Vec<&Copy> {
        let rejected = self.saved.rejected.as_deref().and_then(Version::parse);
        let mut copies: Vec<&Copy> = self.system.iter().chain(&self.managed).collect();
        // Stable sort: with equal versions the system copy wins.
        copies.sort_by(|a, b| {
            let key = |copy: &Copy| (Some(&copy.version) != rejected.as_ref(), copy.version.clone());
            key(b).cmp(&key(a))
        });
        copies
    }

    /// Managed copies beyond the best ones: one is enough next to the system
    /// copy, two without it, so that there is always a spare.
    fn obsolete(&self) -> Vec<Copy> {
        let keep = if self.system.is_some() { 1 } else { 2 };
        let managed = self.ranked().into_iter().filter(|copy| Some(*copy) != self.system.as_ref());
        managed.skip(keep).cloned().collect()
    }
}

struct Toolbox {
    root: PathBuf,
    state: Mutex<State>,
    changed: Condvar,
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
pub fn installed(root: PathBuf) -> [Installed; 2] {
    let toolbox = Toolbox::open(root);
    toolbox.measure_system();
    let state = toolbox.lock();
    let ytdlp = state.ranked().first().map(|copy| (*copy).clone());
    let system_deno = find_in_path("deno");
    let managed_deno = scan_dirs(&toolbox.root.join("deno")).pop();
    [
        Installed {
            name: "yt-dlp",
            managed: ytdlp.as_ref().is_some_and(|copy| copy.program.starts_with(&toolbox.root)),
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
    ]
}

/// The latest release of `repo`, if it is newer than `current`.
pub fn newer_release(repo: &str, current: &str) -> crate::Result<Option<String>> {
    let tag = latest_tag(repo)?;
    let latest = Version::parse(&tag).ok_or_else(|| failed(format!("odd version '{tag}'")))?;
    let newer = Version::parse(current).is_none_or(|current| latest > current);
    Ok(newer.then(|| latest.to_string()))
}

/// Lets anything waiting for the first download go, so the app can quit.
pub fn stop() {
    if let Some(toolbox) = TOOLBOX.get() {
        toolbox.lock().stopping = true;
        toolbox.changed.notify_all();
    }
}

pub fn next_event() -> Option<ToolEvent> {
    TOOLBOX.get()?.lock().events.pop_front()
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
    if state.last_spare_use.is_some_and(|at| at.elapsed() < SPARE_GAP) {
        return None;
    }
    let ranked = state.ranked();
    let (best, spare) = (ranked.first()?.version.clone(), (*ranked.get(1)?).clone());
    state.suspect = Some(best);
    state.last_spare_use = Some(Instant::now());
    drop(state);
    Some((toolbox.command_for(&spare.program), spare.version.to_string()))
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

/// Whether a yt-dlp failure may be yt-dlp's fault, and not the track's or the
/// connection's.
pub fn blames_ytdlp(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    const OTHER_CAUSES: &[&str] = &[
        "failed to resolve",
        "name or service not known",
        "getaddrinfo",
        "network is unreachable",
        "connection refused",
        "timed out",
        "timeout",
        "http error 429",
    ];
    (lower.contains("yt-dlp exited") || lower.contains("no supported audio format"))
        && crate::source::ytdlp::is_retryable_stream_error(message)
        && !OTHER_CAUSES.iter().any(|cause| lower.contains(cause))
}

impl Toolbox {
    fn open(root: PathBuf) -> Self {
        let saved: Saved = fs::read(root.join("tools.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let managed = scan_copies(&root.join("yt-dlp"));
        // The real version is measured in the background; until then the one
        // seen last time decides, or the oldest possible.
        let system = find_in_path(YTDLP).map(|program| Copy {
            version: saved
                .system_version
                .as_deref()
                .and_then(Version::parse)
                .unwrap_or(Version(Vec::new())),
            program,
        });
        Self {
            root,
            state: Mutex::new(State {
                system,
                managed,
                saved,
                ..State::default()
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn command_for(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        // Appended, so that a Deno installed by the user comes first.
        if let Some(deno) = scan_dirs(&self.root.join("deno")).pop() {
            let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default();
            paths.push(deno.1);
            if let Ok(joined) = std::env::join_paths(paths) {
                command.env("PATH", joined);
            }
        }
        command
    }

    fn wait_for_ytdlp(&self) -> Option<PathBuf> {
        let deadline = Instant::now() + FIRST_INSTALL_TIMEOUT;
        let mut state = self.lock();
        loop {
            if let Some(best) = state.ranked().first() {
                return Some(best.program.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if !state.installing || state.stopping || left.is_zero() {
                // The first download failed, perhaps offline: try again soon.
                state.check_requested = true;
                self.changed.notify_all();
                return None;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn reject_suspect(&self) {
        let mut state = self.lock();
        let suspect = state.suspect.take();
        let ranked = state.ranked();
        let (Some(current), Some(spare)) = (ranked.first(), ranked.get(1)) else {
            return;
        };
        // An update may have arrived in the meantime: it did not fail.
        if suspect.as_ref() != Some(&current.version) {
            return;
        }
        let (current, spare) = (current.version.to_string(), spare.version.to_string());
        logging::warn("tools", &format!("yt-dlp {current} fails, back to {spare}"));
        state.saved.rejected = Some(current);
        state.events.push_back(ToolEvent::RolledBack(spare));
        self.save(&state);
    }

    fn save(&self, state: &State) {
        let write = || -> io::Result<()> {
            fs::create_dir_all(&self.root)?;
            let partial = self.root.join(format!(".tools.json.{}", std::process::id()));
            fs::write(&partial, serde_json::to_vec(&state.saved)?)?;
            fs::rename(partial, self.root.join("tools.json"))
        };
        if let Err(err) = write() {
            logging::warn("tools", &format!("cannot save tools.json: {err}"));
        }
    }

    /// Body of the background thread.
    fn run(&self) {
        self.measure_system();
        self.prune();
        loop {
            if self.check_is_due() {
                self.lock().last_check_attempt = Some(Instant::now());
                match self.update_ytdlp() {
                    Ok(Some(version)) => {
                        logging::info("tools", &format!("yt-dlp updated to {version}"));
                        self.lock().events.push_back(ToolEvent::Updated(version));
                    }
                    Ok(None) => logging::info("tools", "yt-dlp is up to date"),
                    Err(err) => {
                        logging::warn("tools", &format!("cannot update yt-dlp: {err}"));
                        let mut state = self.lock();
                        if state.ranked().is_empty() {
                            state.events.push_back(ToolEvent::InstallFailed(err.to_string()));
                        }
                    }
                }
                self.lock().installing = false;
                self.changed.notify_all();
            }
            self.ensure_deno();

            let state = self.lock();
            if state.stopping {
                return;
            }
            // Woken by a request, otherwise it looks at the clock now and then.
            let state = self
                .changed
                .wait_timeout_while(state, MIN_CHECK_GAP, |state| {
                    !state.stopping && !state.check_requested
                })
                .unwrap_or_else(|e| e.into_inner())
                .0;
            if state.stopping {
                return;
            }
        }
    }

    fn check_is_due(&self) -> bool {
        let mut state = self.lock();
        let requested = std::mem::take(&mut state.check_requested);
        let missing = state.ranked().is_empty();
        let gap = if missing { MISSING_CHECK_GAP } else { MIN_CHECK_GAP };
        if state.last_check_attempt.is_some_and(|at| at.elapsed() < gap) {
            return false;
        }
        let age = Duration::from_secs(now().saturating_sub(state.saved.checked_at));
        let interval = if requested { MIN_CHECK_GAP } else { CHECK_INTERVAL };
        missing || age >= interval
    }

    /// Reads the version of the system copy, which its own updates may change.
    fn measure_system(&self) {
        let Some(program) = self.lock().system.as_ref().map(|copy| copy.program.clone()) else {
            return;
        };
        let version = program_version(&program);
        let mut state = self.lock();
        state.system = version.map(|version| Copy { version, program });
        let text = state.system.as_ref().map(|copy| copy.version.to_string());
        if state.saved.system_version != text {
            state.saved.system_version = text;
            self.save(&state);
        }
    }

    /// Removes copies that are no longer useful: only at startup, because a
    /// running yt-dlp still needs its files.
    fn prune(&self) {
        let mut state = self.lock();
        let obsolete = state.obsolete();
        state.managed.retain(|copy| !obsolete.contains(copy));
        drop(state);
        for copy in obsolete {
            if let Some(dir) = copy.program.parent() {
                let _ = fs::remove_dir_all(dir);
            }
        }
        let mut denos = scan_dirs(&self.root.join("deno"));
        denos.pop();
        for (_, dir) in denos {
            let _ = fs::remove_dir_all(dir);
        }
        // Leftovers of interrupted downloads.
        for tool in ["yt-dlp", "deno"] {
            for entry in fs::read_dir(self.root.join(tool)).into_iter().flatten().flatten() {
                let old = entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > MIN_CHECK_GAP));
                if old && entry.file_name().to_string_lossy().starts_with('.') {
                    let path = entry.path();
                    let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
                }
            }
        }
    }

    /// Installs the latest release if it is newer than every copy at hand.
    fn update_ytdlp(&self) -> crate::Result<Option<String>> {
        let Some(asset) = ytdlp_asset() else {
            return Ok(None);
        };
        let tag = latest_tag(YTDLP_REPO)?;
        let latest = Version::parse(&tag).ok_or_else(|| failed(format!("odd version '{tag}'")))?;
        let newest = {
            let state = self.lock();
            let known = |saved: &Option<String>| saved.as_deref() == Some(&*latest.to_string());
            if known(&state.saved.broken) && !self.is_older(state.saved.checked_at, CHECK_INTERVAL) {
                return Err(does_not_start(&tag));
            }
            if known(&state.saved.rejected) && !state.ranked().is_empty() {
                drop(state);
                return self.check_done(None);
            }
            state
                .system
                .iter()
                .chain(&state.managed)
                .map(|copy| copy.version.clone())
                .max()
        };
        let installed = if newest.is_some_and(|newest| newest >= latest) {
            None
        } else {
            let base = format!("{YTDLP_REPO}/releases/download/{tag}");
            let sums = get_text(&format!("{base}/SHA2-256SUMS"))?;
            let sum = checksum_for(&sums, asset)
                .ok_or_else(|| failed(format!("no checksum for {asset}")))?;
            let dir = self.install("yt-dlp", &latest, &format!("{base}/{asset}"), &sum)?;
            let copy = managed_program(&dir)
                .map(|program| Copy { version: latest.clone(), program })
                .filter(|copy| program_version(&copy.program).as_ref() == Some(&copy.version));
            let Some(copy) = copy else {
                let _ = fs::remove_dir_all(&dir);
                let mut state = self.lock();
                state.saved.checked_at = now();
                state.saved.broken = Some(latest.to_string());
                self.save(&state);
                return Err(does_not_start(&tag));
            };
            Some(copy)
        };
        self.check_done(installed)
    }

    /// Records a completed check, and the copy it installed.
    fn check_done(&self, installed: Option<Copy>) -> crate::Result<Option<String>> {
        let mut state = self.lock();
        state.saved.checked_at = now();
        let version = installed.map(|copy| {
            let version = copy.version.to_string();
            state.managed.push(copy);
            version
        });
        self.save(&state);
        drop(state);
        self.changed.notify_all();
        Ok(version)
    }

    fn is_older(&self, unix_time: u64, age: Duration) -> bool {
        now().saturating_sub(unix_time) >= age.as_secs()
    }

    fn needs_deno(&self) -> bool {
        let state = self.lock();
        deno_asset().is_some()
            && find_in_path("deno").is_none()
            && !state.stopping
            && self.is_older(
                state.saved.deno_checked_at,
                match scan_dirs(&self.root.join("deno")).is_empty() {
                    false => DENO_CHECK_INTERVAL,
                    // The latest one does not start: maybe the next one will.
                    true if state.saved.broken_deno.is_some() => CHECK_INTERVAL,
                    true => Duration::ZERO,
                },
            )
    }

    /// Downloads Deno if the system has none, and renews it now and then.
    fn ensure_deno(&self) {
        let Some(asset) = deno_asset().filter(|_| self.needs_deno()) else {
            return;
        };
        let install = || -> crate::Result<String> {
            let tag = latest_tag(DENO_REPO)?;
            let version =
                Version::parse(&tag).ok_or_else(|| failed(format!("odd version '{tag}'")))?;
            let installed = scan_dirs(&self.root.join("deno")).pop();
            if installed.is_some_and(|(installed, _)| installed >= version) {
                return Ok(tag);
            }
            let unusable = || failed(format!("deno {tag} does not start on this system"));
            if self.lock().saved.broken_deno.as_deref() == Some(&*version.to_string()) {
                return Err(unusable());
            }
            let url = format!("{DENO_REPO}/releases/download/{tag}/{asset}");
            let sum = checksum_for(&get_text(&format!("{url}.sha256sum"))?, "")
                .ok_or_else(|| failed(format!("no checksum for {asset}")))?;
            let dir = self.install("deno", &version, &url, &sum)?;
            let program = dir.join(format!("deno{}", std::env::consts::EXE_SUFFIX));
            if program_version(&program).as_ref() != Some(&version) {
                let _ = fs::remove_dir_all(&dir);
                self.lock().saved.broken_deno = Some(version.to_string());
                return Err(unusable());
            }
            self.lock().saved.broken_deno = None;
            Ok(tag)
        };
        match install() {
            Ok(tag) => logging::info("tools", &format!("deno {tag} ready")),
            Err(err) => logging::warn("tools", &format!("cannot install deno: {err}")),
        }
        let mut state = self.lock();
        state.saved.deno_checked_at = now();
        self.save(&state);
    }

    /// Downloads, verifies and unpacks an archive into `<tool>/<version>`.
    fn install(&self, tool: &str, version: &Version, url: &str, sum: &str) -> crate::Result<PathBuf> {
        let parent = self.root.join(tool);
        fs::create_dir_all(&parent)?;
        let id = std::process::id();
        let archive = parent.join(format!(".{version}.{id}.zip"));
        let partial = parent.join(format!(".{version}.{id}"));
        let target = parent.join(version.to_string());
        let result = (|| {
            let actual = self.download(url, &archive)?;
            if !actual.eq_ignore_ascii_case(sum) {
                return Err(failed(format!("wrong checksum for {url}")));
            }
            zip::ZipArchive::new(fs::File::open(&archive)?)
                .and_then(|mut zip| zip.extract(&partial))
                .map_err(|err| failed(format!("cannot unpack {url}: {err}")))?;
            let _ = fs::remove_dir_all(&target);
            fs::rename(&partial, &target)?;
            Ok(target)
        })();
        let _ = fs::remove_file(&archive);
        let _ = fs::remove_dir_all(&partial);
        result
    }

    /// Saves `url` to `path` and returns its SHA-256 in hexadecimal.
    fn download(&self, url: &str, path: &Path) -> crate::Result<String> {
        let mut body = get(url)?.into_body().into_with_config().limit(MAX_DOWNLOAD).reader();
        let mut file = fs::File::create(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            if self.lock().stopping {
                return Err(failed("interrupted".into()));
            }
            let read = body.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            file.write_all(&buffer[..read])?;
        }
        file.sync_all()?;
        Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

fn does_not_start(tag: &str) -> crate::Error {
    failed(format!("yt-dlp {tag} does not start on this system"))
}

fn failed(message: String) -> crate::Error {
    crate::Error::Io(io::Error::other(message))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn get(url: &str) -> crate::Result<ureq::http::Response<ureq::Body>> {
    let response = http::agent()
        .get(url)
        .header("User-Agent", "musicah")
        .call()
        .map_err(|err| failed(format!("{url}: {err}")))?;
    if !response.status().is_success() {
        return Err(failed(format!("{url}: HTTP {}", response.status())));
    }
    Ok(response)
}

fn get_text(url: &str) -> crate::Result<String> {
    get(url)?
        .into_body()
        .read_to_string()
        .map_err(|err| failed(format!("{url}: {err}")))
}

/// Tag of the latest release: the page redirects to `…/releases/tag/<tag>`.
fn latest_tag(repo: &str) -> crate::Result<String> {
    let response = get(&format!("{repo}/releases/latest"))?;
    let path = response.get_uri().path().to_string();
    path.rsplit_once("/tag/")
        .map(|(_, tag)| tag.to_string())
        .ok_or_else(|| failed(format!("no release found at {repo}")))
}

/// The SHA-256 on the line that ends with `name`. The files of Deno describe a
/// single archive in different layouts: an empty `name` takes the first hash.
fn checksum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines()
        .filter(|line| name.is_empty() || line.split_whitespace().last() == Some(name))
        .flat_map(str::split_whitespace)
        .find(|word| word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
}

/// Official archive for this system: a folder with its own Python, which
/// starts more than twice as fast as the single-file programs.
fn ytdlp_asset() -> Option<&'static str> {
    let musl = cfg!(target_env = "musl");
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") if musl => Some("yt-dlp_musllinux.zip"),
        ("linux", "x86_64") => Some("yt-dlp_linux.zip"),
        ("linux", "aarch64") if musl => Some("yt-dlp_musllinux_aarch64.zip"),
        ("linux", "aarch64") => Some("yt-dlp_linux_aarch64.zip"),
        ("windows", "x86_64") => Some("yt-dlp_win.zip"),
        ("windows", "aarch64") => Some("yt-dlp_win_arm64.zip"),
        _ => None,
    }
}

fn deno_asset() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") if cfg!(target_env = "gnu") => Some("deno-x86_64-unknown-linux-gnu.zip"),
        ("linux", "aarch64") if cfg!(target_env = "gnu") => {
            Some("deno-aarch64-unknown-linux-gnu.zip")
        }
        ("windows", "x86_64") => Some("deno-x86_64-pc-windows-msvc.zip"),
        _ => None,
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let file = OsString::from(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}

/// Subdirectories named after a version, oldest first.
fn scan_dirs(dir: &Path) -> Vec<(Version, PathBuf)> {
    let mut found: Vec<(Version, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let version = Version::parse(&entry.file_name().to_string_lossy())?;
            Some((version, entry.path()))
        })
        .collect();
    found.sort();
    found
}

fn scan_copies(dir: &Path) -> Vec<Copy> {
    scan_dirs(dir)
        .into_iter()
        .filter_map(|(version, dir)| {
            managed_program(&dir).map(|program| Copy { version, program })
        })
        .collect()
}

/// The program in an unpacked yt-dlp archive; its name depends on the system.
fn managed_program(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(YTDLP))
        })
}

/// `2026.12.12` (yt-dlp) or `deno 2.9.10 (stable, …)` and more lines (Deno).
fn parse_version_output(text: &str) -> Option<Version> {
    text.lines().next()?.split_whitespace().find_map(Version::parse)
}

fn program_version(program: &Path) -> Option<Version> {
    let output = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| parse_version_output(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version_programs_print() {
        let version = |text| parse_version_output(text).map(|version| version.to_string());
        assert_eq!(version("2026.12.12\n").as_deref(), Some("2026.12.12"));
        let deno = "deno 2.9.10 (stable, release, x86_64-unknown-linux-gnu)\nv8 15.0.1\n";
        assert_eq!(version(deno).as_deref(), Some("2.9.10"));
        assert_eq!(version("command not found"), None);
        assert_eq!(version(""), None);
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn copy(text: &str) -> Copy {
        Copy {
            version: version(text),
            program: PathBuf::from(text),
        }
    }

    fn best(state: &State) -> String {
        state.ranked()[0].version.to_string()
    }

    #[test]
    fn versions_compare_as_dates() {
        assert!(version("2026.12.12") > version("2026.9.30"));
        assert!(version("2026.12.12.232910") > version("2026.12.12"));
        assert_eq!(version("2026.09.05").to_string(), "2026.09.05");
        assert_eq!(version("v2.9.10").to_string(), "2.9.10");
        assert_eq!(Version::parse("nightly"), None);
        assert_eq!(Version::parse(""), None);
    }

    #[test]
    fn newest_copy_wins_unless_rejected() {
        let mut state = State {
            system: Some(copy("2026.11.23")),
            managed: vec![copy("2026.12.12")],
            ..State::default()
        };
        assert_eq!(best(&state), "2026.12.12");
        state.saved.rejected = Some("2026.12.12".into());
        assert_eq!(best(&state), "2026.11.23");
        // The next release is given a chance.
        state.managed.push(copy("2026.12.20"));
        assert_eq!(best(&state), "2026.12.20");
        // With nothing else, a rejected copy is better than none.
        state.system = None;
        state.managed = vec![copy("2026.12.12")];
        assert_eq!(best(&state), "2026.12.12");
    }

    #[test]
    fn pruning_keeps_the_copies_that_work() {
        let obsolete = |state: &State| -> Vec<String> {
            state.obsolete().iter().map(|copy| copy.version.to_string()).collect()
        };
        let mut state = State {
            system: Some(copy("2026.11.23")),
            managed: vec![copy("2026.12.12"), copy("2026.12.20")],
            ..State::default()
        };
        assert_eq!(obsolete(&state), ["2026.12.12"]);
        state.saved.rejected = Some("2026.12.20".into());
        assert_eq!(obsolete(&state), ["2026.12.20"], "the one in use stays");

        // The system copy is the newest, but it was rejected.
        state.system = Some(copy("2026.12.20"));
        state.managed = vec![copy("2026.12.12")];
        assert!(obsolete(&state).is_empty());
        state.saved.rejected = None;
        assert!(obsolete(&state).is_empty(), "the system caught up, but a spare stays");

        state.system = None;
        state.managed = vec![copy("2026.10.1"), copy("2026.12.12"), copy("2026.11.23")];
        assert_eq!(obsolete(&state), ["2026.10.01"]);
    }

    #[test]
    fn an_update_that_arrives_in_the_meantime_is_not_rejected() {
        let root = std::env::temp_dir().join(format!("musicah-test-suspect-{}", std::process::id()));
        let toolbox = Toolbox::open(root);
        {
            let mut state = toolbox.lock();
            state.managed = vec![copy("2026.12.20"), copy("2026.12.12"), copy("2026.11.23")];
            state.suspect = Some(version("2026.12.12"));
        }
        toolbox.reject_suspect();
        assert_eq!(toolbox.lock().saved.rejected, None);
    }

    #[test]
    fn rejection_survives_a_restart() {
        let root = std::env::temp_dir().join(format!("musicah-test-tools-{}", std::process::id()));
        let toolbox = Toolbox::open(root.clone());
        {
            let mut state = toolbox.lock();
            state.system = Some(copy("2026.11.23"));
            state.managed = vec![copy("2026.12.12")];
            state.suspect = Some(version("2026.12.12"));
        }
        toolbox.reject_suspect();
        assert_eq!(
            toolbox.lock().events.pop_front(),
            Some(ToolEvent::RolledBack("2026.11.23".into()))
        );
        let saved = Toolbox::open(root.clone()).lock().saved.clone();
        assert_eq!(saved.rejected.as_deref(), Some("2026.12.12"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn checksums_are_found_in_every_layout() {
        let hash = "A450f28de01bcad49005eb4a1963883e871c19a0a1f642292882e5d079f3482d";
        let sums = format!("{}  yt-dlp\n{hash}  yt-dlp_linux.zip\n", "0".repeat(64));
        assert_eq!(
            checksum_for(&sums, "yt-dlp_linux.zip"),
            Some(hash.to_ascii_lowercase())
        );
        assert_eq!(checksum_for(&sums, "yt-dlp_win.zip"), None);
        let powershell = format!("\nAlgorithm : SHA256\nHash      : {hash}\nPath      : C:\\a\\deno.zip\n");
        assert_eq!(checksum_for(&powershell, ""), Some(hash.to_ascii_lowercase()));
    }

    #[test]
    fn only_suspicious_failures_blame_ytdlp() {
        for message in [
            "media error: yt-dlp exited with exit status: 1: ERROR: Signature extraction failed",
            "unsupported: no supported audio format for this track",
        ] {
            assert!(blames_ytdlp(message), "{message}");
        }
        for message in [
            "yt-dlp exited with exit status: 1: ERROR: Sign in to confirm your age",
            "yt-dlp exited with exit status: 1: Failed to resolve 'www.youtube.com'",
            "yt-dlp exited with exit status: 1: ERROR: Video unavailable",
            "stream URL expired",
        ] {
            assert!(!blames_ytdlp(message), "{message}");
        }
    }

    /// Serves `body` once over plain HTTP and returns its URL.
    fn serve_once(body: Vec<u8>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/yt-dlp.zip", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let _ = stream.read(&mut request);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
        });
        url
    }

    #[test]
    fn altered_downloads_are_never_installed() {
        let root = std::env::temp_dir().join(format!("musicah-test-install-{}", std::process::id()));
        let toolbox = Toolbox::open(root.clone());
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        zip.start_file("yt-dlp_linux", options).unwrap();
        zip.write_all(b"#!/bin/sh\necho 2026.12.12\n").unwrap();
        let archive = zip.finish().unwrap().into_inner();
        let sum: String = Sha256::digest(&archive).iter().map(|byte| format!("{byte:02x}")).collect();
        let latest = version("2026.12.12");

        let url = serve_once([archive.as_slice(), b"x"].concat());
        let err = toolbox.install("yt-dlp", &latest, &url, &sum).unwrap_err();
        assert!(err.to_string().contains("wrong checksum"), "{err}");
        assert_eq!(fs::read_dir(root.join("yt-dlp")).unwrap().count(), 0);

        let url = serve_once(archive);
        toolbox.install("yt-dlp", &latest, &url, &sum).unwrap();
        let copies = scan_copies(&root.join("yt-dlp"));
        assert_eq!(copies.len(), 1);
        assert_eq!(fs::read_dir(root.join("yt-dlp")).unwrap().count(), 1);
        #[cfg(unix)]
        assert_eq!(program_version(&copies[0].program), Some(latest));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_deno_that_does_not_start_is_left_alone_for_a_day() {
        if deno_asset().is_none() || find_in_path("deno").is_some() {
            return;
        }
        let root = std::env::temp_dir().join(format!("musicah-test-deno-{}", std::process::id()));
        let toolbox = Toolbox::open(root);
        assert!(toolbox.needs_deno());
        toolbox.lock().saved.deno_checked_at = now();
        assert!(toolbox.needs_deno(), "the last download may have been interrupted");
        toolbox.lock().saved.broken_deno = Some("2.9.10".into());
        assert!(!toolbox.needs_deno());
        toolbox.lock().saved.deno_checked_at = now() - CHECK_INTERVAL.as_secs();
        assert!(toolbox.needs_deno());
    }
}
