//! The state behind the module: which copies exist, when to look for updates,
//! and how a new one is installed.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::logging;
use crate::source::http::now_unix_secs;

use super::copies::{
    ToolCopy, Version, find_in_path, managed_program, program_version, scan_copies, scan_dirs,
};
use super::release::{
    MAX_DOWNLOAD, checksum_for, deno_asset, does_not_start, failed, get, get_text, latest_release,
    ytdlp_asset,
};
use super::{
    CHECK_INTERVAL, DENO_CHECK_INTERVAL, DENO_REPO, FIRST_INSTALL_TIMEOUT, MIN_CHECK_GAP,
    MISSING_CHECK_GAP, ToolEvent, YTDLP, YTDLP_REPO,
};

const MB: u64 = 1024 * 1024;

/// What is remembered between sessions, in `tools.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Saved {
    /// Unix time of the last completed check.
    pub(super) checked_at: u64,
    pub(super) system_version: Option<String>,
    /// Version that failed where an older one worked.
    pub(super) rejected: Option<String>,
    /// Release that does not start on this system.
    pub(super) broken: Option<String>,
    /// The same for Deno.
    pub(super) broken_deno: Option<String>,
    /// Unix time of the last check for a newer Deno.
    pub(super) deno_checked_at: u64,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) system: Option<ToolCopy>,
    pub(super) managed: Vec<ToolCopy>,
    pub(super) saved: Saved,
    pub(super) installing: bool,
    pub(super) stopping: bool,
    pub(super) check_requested: bool,
    pub(super) last_check_attempt: Option<Instant>,
    pub(super) last_spare_use: Option<Instant>,
    /// The best copy when the spare one was tried.
    pub(super) suspect: Option<Version>,
    pub(super) events: VecDeque<ToolEvent>,
}

impl State {
    /// Every copy, the best first. A rejected version only comes last.
    pub(super) fn ranked(&self) -> Vec<&ToolCopy> {
        let rejected = self.saved.rejected.as_deref().and_then(Version::parse);
        let mut copies: Vec<&ToolCopy> = self.system.iter().chain(&self.managed).collect();
        // Stable sort: with equal versions the system copy wins.
        copies.sort_by(|a, b| {
            let key = |copy: &ToolCopy| {
                (
                    Some(&copy.version) != rejected.as_ref(),
                    copy.version.clone(),
                )
            };
            key(b).cmp(&key(a))
        });
        copies
    }

    /// Managed copies beyond the best ones: one is enough next to the system
    /// copy, two without it, so that there is always a spare.
    pub(super) fn obsolete(&self) -> Vec<ToolCopy> {
        let keep = if self.system.is_some() { 1 } else { 2 };
        let managed = self
            .ranked()
            .into_iter()
            .filter(|copy| Some(*copy) != self.system.as_ref());
        managed.skip(keep).cloned().collect()
    }
}

pub(super) struct Toolbox {
    pub(super) root: PathBuf,
    pub(super) state: Mutex<State>,
    pub(super) changed: Condvar,
    /// Shows on the terminal how a download is going.
    shows_progress: AtomicBool,
}

impl Toolbox {
    pub(super) fn open(root: PathBuf) -> Self {
        let saved: Saved = fs::read(root.join("tools.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let managed = scan_copies(&root.join("yt-dlp"));
        // The real version is measured in the background; until then the one
        // seen last time decides, or the oldest possible.
        let system = find_in_path(YTDLP).map(|program| ToolCopy {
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
            shows_progress: AtomicBool::new(false),
        }
    }

    pub(super) fn show_progress(&self) {
        self.shows_progress.store(true, Ordering::Relaxed);
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn command_for(&self, program: &Path) -> Command {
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

    pub(super) fn wait_for_ytdlp(&self) -> Option<PathBuf> {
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

    pub(super) fn reject_suspect(&self) {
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
            let partial = self
                .root
                .join(format!(".tools.json.{}", std::process::id()));
            fs::write(&partial, serde_json::to_vec(&state.saved)?)?;
            fs::rename(partial, self.root.join("tools.json"))
        };
        if let Err(err) = write() {
            logging::warn("tools", &format!("cannot save tools.json: {err}"));
        }
    }

    /// Body of the background thread.
    pub(super) fn run(&self) {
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
                            state
                                .events
                                .push_back(ToolEvent::InstallFailed(err.to_string()));
                        }
                    }
                }
                self.lock().installing = false;
                self.changed.notify_all();
            }
            self.ensure_deno();

            let state = self.lock();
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
        let gap = if missing {
            MISSING_CHECK_GAP
        } else {
            MIN_CHECK_GAP
        };
        if state
            .last_check_attempt
            .is_some_and(|at| at.elapsed() < gap)
        {
            return false;
        }
        let age = Duration::from_secs(now_unix_secs().saturating_sub(state.saved.checked_at));
        let interval = if requested {
            MIN_CHECK_GAP
        } else {
            CHECK_INTERVAL
        };
        missing || age >= interval
    }

    /// Reads the version of the system copy, which its own updates may change.
    pub(super) fn measure_system(&self) {
        let Some(program) = self.lock().system.as_ref().map(|copy| copy.program.clone()) else {
            return;
        };
        let version = program_version(&program);
        let mut state = self.lock();
        state.system = version.map(|version| ToolCopy { version, program });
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
            for entry in fs::read_dir(self.root.join(tool))
                .into_iter()
                .flatten()
                .flatten()
            {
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
    pub(super) fn update_ytdlp(&self) -> crate::Result<Option<String>> {
        let Some(asset) = ytdlp_asset() else {
            return Ok(None);
        };
        let (tag, latest) = latest_release(YTDLP_REPO)?;
        let newest = {
            let state = self.lock();
            let known = |saved: &Option<String>| saved.as_deref() == Some(&*latest.to_string());
            if known(&state.saved.broken) && !is_older(state.saved.checked_at, CHECK_INTERVAL) {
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
                .map(|program| ToolCopy {
                    version: latest.clone(),
                    program,
                })
                .filter(|copy| program_version(&copy.program).as_ref() == Some(&copy.version));
            let Some(copy) = copy else {
                let _ = fs::remove_dir_all(&dir);
                let mut state = self.lock();
                state.saved.checked_at = now_unix_secs();
                state.saved.broken = Some(latest.to_string());
                self.save(&state);
                return Err(does_not_start(&tag));
            };
            Some(copy)
        };
        self.check_done(installed)
    }

    /// Records a completed check, and the copy it installed.
    fn check_done(&self, installed: Option<ToolCopy>) -> crate::Result<Option<String>> {
        let mut state = self.lock();
        state.saved.checked_at = now_unix_secs();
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

    pub(super) fn needs_deno(&self) -> bool {
        let state = self.lock();
        deno_asset().is_some()
            && find_in_path("deno").is_none()
            && !state.stopping
            && is_older(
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
    pub(super) fn ensure_deno(&self) {
        let Some(asset) = deno_asset().filter(|_| self.needs_deno()) else {
            return;
        };
        let install = || -> crate::Result<String> {
            let (tag, version) = latest_release(DENO_REPO)?;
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
        state.saved.deno_checked_at = now_unix_secs();
        self.save(&state);
    }

    /// Downloads, verifies and unpacks an archive into `<tool>/<version>`.
    pub(super) fn install(
        &self,
        tool: &str,
        version: &Version,
        url: &str,
        sum: &str,
    ) -> crate::Result<PathBuf> {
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
    pub(super) fn download(&self, url: &str, path: &Path) -> crate::Result<String> {
        let shows = self.shows_progress.load(Ordering::Relaxed) && io::stderr().is_terminal();
        let mut shown = None;
        let sum = self.download_telling(url, path, &mut |done, total| {
            if shows && shown != Some(done / MB) {
                shown = Some(done / MB);
                eprint!("\r  {} of {} MB\x1b[K", done / MB, total.div_ceil(MB));
            }
        });
        if shown.is_some() {
            eprint!("\r\x1b[K");
        }
        sum
    }

    /// Like [`Self::download`]. `progress` is told how many bytes are here, and
    /// how many they will be if the server says it.
    pub(super) fn download_telling(
        &self,
        url: &str,
        path: &Path,
        progress: &mut dyn FnMut(u64, u64),
    ) -> crate::Result<String> {
        let body = get(url)?.into_body();
        let total = body.content_length();
        let mut body = body.into_with_config().limit(MAX_DOWNLOAD).reader();
        let mut file = fs::File::create(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        let mut done = 0;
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
            done += read as u64;
            if let Some(total) = total {
                progress(done, total);
            }
        }
        file.sync_all()?;
        Ok(hex(&hasher.finalize()))
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_older(unix_time: u64, age: Duration) -> bool {
    now_unix_secs().saturating_sub(unix_time) >= age.as_secs()
}
