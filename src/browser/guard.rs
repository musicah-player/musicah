//! The process that keeps a browser, which is musicah again with another task.
//! It notices when musicah goes away, also if it is killed or its window is
//! closed, because their pipe closes: then it closes the browser and deletes the
//! profile. Nothing else may ever be left running.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};
use std::{env, fs, io, process, thread};

use crate::error::Result;

use super::devtools::DevTools;
use super::marionette::Marionette;
use super::{Family, TIMEOUT};

/// The first argument of musicah when it has to keep a browser.
pub const COMMAND: &str = "--keep-browser";

/// Every profile is a folder that starts like this.
const PROFILE: &str = "musicah-browser-";
/// How long a browser that was asked to close may take.
const GOODBYE: Duration = Duration::from_secs(3);
/// On Windows the files stay busy for a while.
const DELETING: Duration = Duration::from_secs(10);
/// Without new files for this long, the browser has closed.
const QUIET: Duration = Duration::from_millis(1500);
const POLL: Duration = Duration::from_millis(50);
/// A profile this old was left by a computer that was turned off.
const FORGOTTEN: Duration = Duration::from_secs(24 * 3600);

/// The program to start as a guard, where it is not this one.
static MUSICAH: OnceLock<PathBuf> = OnceLock::new();

/// For the tests, which are another program.
pub fn guard_with(musicah: PathBuf) {
    let _ = MUSICAH.set(musicah);
}

fn musicah() -> io::Result<PathBuf> {
    match MUSICAH.get() {
        Some(program) => Ok(program.clone()),
        // Also after an update has taken the place of this very file.
        None if cfg!(target_os = "linux") => Ok("/proc/self/exe".into()),
        None => env::current_exe(),
    }
}

/// A browser that is running, seen from here. It closes when this is dropped.
pub(super) struct Running {
    guard: Child,
    pub profile: PathBuf,
}

impl Running {
    /// Starts `program` with a new profile in `folder`. `prepare` writes what the
    /// profile needs and gives the arguments.
    pub fn start(
        program: &Path,
        folder: &Path,
        prepare: impl FnOnce(&Path) -> io::Result<Vec<OsString>>,
    ) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        remove_forgotten(folder);
        let profile = folder.join(format!("{PROFILE}{}-{number}", process::id()));
        let _ = fs::remove_dir_all(&profile);
        fs::create_dir_all(&profile)?;
        let start = || {
            let arguments = prepare(&profile)?;
            let mut guard = Command::new(musicah()?);
            guard
                .arg(COMMAND)
                .arg(&profile)
                .arg(program)
                .args(arguments)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            on_its_own(&mut guard);
            guard.spawn()
        };
        match start() {
            Ok(guard) => Ok(Self { guard, profile }),
            Err(err) => {
                let _ = fs::remove_dir_all(&profile);
                Err(err.into())
            }
        }
    }

    /// Waits for what the browser writes in its profile once it is ready.
    pub fn wait_for<T>(&mut self, file: &str, read: impl Fn(&str) -> Option<T>) -> Result<T> {
        let file = self.profile.join(file);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(ready) = fs::read_to_string(&file).ok().and_then(|text| read(&text)) {
                return Ok(ready);
            }
            let failed = !matches!(self.guard.try_wait(), Ok(None));
            if failed || Instant::now() > deadline {
                return Err(io::Error::other("the browser does not start").into());
            }
            thread::sleep(POLL);
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // The pipe closes here. The rest is for the guard.
        let _ = self.guard.wait();
    }
}

/// Closing the terminal must not close the guard too, before its work is done.
fn on_its_own(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW);
    }
}

/// Deletes the profiles that no guard could.
fn remove_forgotten(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let modified = entry.metadata().and_then(|meta| meta.modified());
        let age = modified.map(|at| SystemTime::now().duration_since(at).unwrap_or_default());
        if is_profile(&entry.path()) && age.is_ok_and(|age| age > FORGOTTEN) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn is_profile(path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str);
    name.is_some_and(|name| name.starts_with(PROFILE))
}

/// The task of the guard: `arguments` are the profile, the program of the browser
/// and its own arguments.
pub fn keep(mut arguments: impl Iterator<Item = OsString>) -> ExitCode {
    let profile = arguments.next().map(PathBuf::from);
    let (Some(profile), Some(program)) = (profile, arguments.next()) else {
        return ExitCode::FAILURE;
    };
    if !is_profile(&profile) {
        return ExitCode::FAILURE;
    }
    let browser = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let worked = match browser {
        Ok(mut browser) => stay_with(&mut browser, &profile),
        Err(_) => false,
    };
    remove(&profile);
    match worked {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    }
}

/// Until musicah does not need the browser any more. Returns `false` if the
/// browser failed before.
fn stay_with(browser: &mut Child, profile: &Path) -> bool {
    let (closed, musicah) = mpsc::channel::<()>();
    thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        drop(closed);
    });
    let mut left_early = false;
    let mut listens = false;
    while musicah.recv_timeout(POLL) == Err(RecvTimeoutError::Timeout) {
        match browser.try_wait() {
            Ok(Some(status)) if !status.success() => return false,
            // Some programs only start the true browser, which goes on.
            Ok(Some(_)) => left_early = true,
            _ => {}
        }
        listens = listens || port_of(profile).is_some();
    }
    if left_early {
        // The one that goes on cannot be stopped from here, only asked. It may
        // still be starting; if it listened already, musicah may have asked.
        let deadline = Instant::now() + TIMEOUT;
        while !listens && port_of(profile).is_none() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        ask_to_close(profile);
        wait_for_quiet(profile);
        return true;
    }
    let deadline = Instant::now() + GOODBYE;
    while matches!(browser.try_wait(), Ok(None)) && Instant::now() < deadline {
        thread::sleep(POLL);
    }
    let _ = browser.kill();
    let _ = browser.wait();
    true
}

/// The port of the browser, and for some the address to ask there. `None` until
/// they are written.
pub(super) fn parse_port(family: Family, text: &str) -> Option<(u16, String)> {
    match family {
        Family::Firefox => Some((text.trim().parse().ok()?, String::new())),
        Family::Chromium => {
            let (port, path) = text.split_once('\n')?;
            Some((port.trim().parse().ok()?, path.trim().to_owned()))
        }
    }
}

/// Where the browser with this profile listens.
fn port_of(profile: &Path) -> Option<(Family, u16, String)> {
    [Family::Firefox, Family::Chromium]
        .into_iter()
        .find_map(|family| {
            let text = fs::read_to_string(profile.join(family.port_file())).ok()?;
            let (port, path) = parse_port(family, &text)?;
            Some((family, port, path))
        })
}

fn ask_to_close(profile: &Path) {
    let Some((family, port, path)) = port_of(profile) else {
        return;
    };
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    if TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err() {
        return;
    }
    match family {
        Family::Firefox => _ = Marionette::connect(port).map(|mut firefox| firefox.quit()),
        Family::Chromium => _ = DevTools::connect(port, &path).map(|mut c| c.quit()),
    }
}

/// Deletes the profile until nobody writes there any more.
fn wait_for_quiet(profile: &Path) {
    let deadline = Instant::now() + DELETING;
    let mut gone_at = Instant::now();
    while gone_at.elapsed() < QUIET && Instant::now() < deadline {
        if profile.exists() {
            let _ = fs::remove_dir_all(profile);
            gone_at = Instant::now();
        }
        thread::sleep(POLL);
    }
}

/// The other processes of the browser may still be writing for a moment.
fn remove(profile: &Path) {
    let deadline = Instant::now() + DELETING;
    while fs::remove_dir_all(profile).is_err() && profile.exists() && Instant::now() < deadline {
        thread::sleep(POLL * 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::temp_dir::TempDir;

    // Windows does not open a folder to change its date.
    #[cfg(unix)]
    #[test]
    fn only_old_profiles_are_forgotten() {
        let dir = TempDir::new();
        let old = SystemTime::now() - FORGOTTEN * 2;
        for name in ["musicah-browser-1-0", "musicah-browser-2-0", "covers"] {
            fs::create_dir(dir.join(name)).unwrap();
        }
        for name in ["musicah-browser-1-0", "covers"] {
            let folder = fs::File::open(dir.join(name)).unwrap();
            folder.set_modified(old).unwrap();
        }
        remove_forgotten(&dir);
        assert!(!dir.join("musicah-browser-1-0").exists());
        assert!(dir.join("musicah-browser-2-0").exists());
        assert!(dir.join("covers").exists());
    }

    #[test]
    fn ports_are_read_once_they_are_complete() {
        let chromium = |text| parse_port(Family::Chromium, text);
        assert_eq!(parse_port(Family::Firefox, ""), None);
        assert_eq!(parse_port(Family::Firefox, "4321").unwrap().0, 4321);
        assert_eq!(chromium("4321"), None);
        let (port, path) = chromium("4321\n/devtools/browser/abc").unwrap();
        assert_eq!((port, &*path), (4321, "/devtools/browser/abc"));
    }
}
