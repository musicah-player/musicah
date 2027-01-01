//! A browser of the user, without a window, for the pages that are empty until
//! their scripts run. It starts with a profile of its own, deleted at the end:
//! it knows nothing of the user, and leaves nothing behind.

mod devtools;
mod guard;
mod marionette;

#[cfg(not(windows))]
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, io};

use serde_json::Value;

use crate::error::{Error, Result};
use crate::logging;
use crate::paths::default_cache_dir;

use devtools::DevTools;
pub use guard::{COMMAND, guard_with, keep};
use guard::{Running, parse_port};
use marionette::Marionette;

const WIDTH: u32 = 1280;
/// How long a browser may take to start, or to answer.
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Firefox,
    Chromium,
}

impl Family {
    /// What the browser writes in its profile, once it listens.
    fn port_file(self) -> &'static str {
        match self {
            Family::Firefox => "MarionetteActivePort",
            Family::Chromium => "DevToolsActivePort",
        }
    }
}

/// The names that browsers have on Linux, in the folders of `PATH`.
#[cfg(not(windows))]
const NAMES: &[(&str, Family)] = &[
    ("firefox", Family::Firefox),
    ("firefox-bin", Family::Firefox),
    ("firefox-esr", Family::Firefox),
    ("firefox-developer-edition", Family::Firefox),
    ("librewolf", Family::Firefox),
    ("zen", Family::Firefox),
    ("zen-browser", Family::Firefox),
    ("waterfox", Family::Firefox),
    ("floorp", Family::Firefox),
    ("chromium", Family::Chromium),
    ("chromium-browser", Family::Chromium),
    ("google-chrome", Family::Chromium),
    ("google-chrome-stable", Family::Chromium),
    ("microsoft-edge", Family::Chromium),
    ("microsoft-edge-stable", Family::Chromium),
    ("brave", Family::Chromium),
    ("brave-browser", Family::Chromium),
    ("vivaldi", Family::Chromium),
    ("vivaldi-stable", Family::Chromium),
    ("opera", Family::Chromium),
];

#[cfg(not(windows))]
const FLATPAKS: &[(&str, Family)] = &[
    ("org.mozilla.firefox", Family::Firefox),
    ("io.gitlab.librewolf-community", Family::Firefox),
    ("app.zen_browser.zen", Family::Firefox),
    ("net.waterfox.waterfox", Family::Firefox),
    ("one.ablaze.floorp", Family::Firefox),
    ("org.chromium.Chromium", Family::Chromium),
    ("com.google.Chrome", Family::Chromium),
    ("com.microsoft.Edge", Family::Chromium),
    ("com.brave.Browser", Family::Chromium),
    ("com.vivaldi.Vivaldi", Family::Chromium),
    ("com.opera.Opera", Family::Chromium),
];

/// Inside "Program Files", or the local folder of the user.
#[cfg(windows)]
const NAMES: &[(&str, Family)] = &[
    (r"Microsoft\Edge\Application\msedge.exe", Family::Chromium),
    (r"Google\Chrome\Application\chrome.exe", Family::Chromium),
    (r"Mozilla Firefox\firefox.exe", Family::Firefox),
    (
        r"BraveSoftware\Brave-Browser\Application\brave.exe",
        Family::Chromium,
    ),
    (r"Vivaldi\Application\vivaldi.exe", Family::Chromium),
    (r"Programs\Opera\opera.exe", Family::Chromium),
    (r"Programs\Opera GX\opera.exe", Family::Chromium),
    (r"Opera\opera.exe", Family::Chromium),
    (r"Chromium\Application\chrome.exe", Family::Chromium),
    (r"LibreWolf\librewolf.exe", Family::Firefox),
    (r"Zen Browser\zen.exe", Family::Firefox),
    (r"Waterfox\waterfox.exe", Family::Firefox),
    (r"Ablaze Floorp\floorp.exe", Family::Firefox),
];

/// A browser of this system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Browser {
    program: PathBuf,
    family: Family,
    /// Where to make its profile: some can only write in their own folders.
    profiles: PathBuf,
    /// Its name as a Flatpak, if it is one.
    flatpak: Option<&'static str>,
}

/// The browsers that can be used here, the first to try first.
#[cfg(windows)]
pub fn installed() -> Vec<Browser> {
    let dirs: Vec<PathBuf> = ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .iter()
        .filter_map(env::var_os)
        .map(PathBuf::from)
        .collect();
    NAMES
        .iter()
        .filter_map(|(name, family)| {
            Some(Browser {
                program: dirs
                    .iter()
                    .map(|dir| dir.join(name))
                    .find(|p| p.is_file())?,
                family: *family,
                profiles: default_cache_dir(),
                flatpak: None,
            })
        })
        .collect()
}

/// The browsers that can be used here, the first to try first.
#[cfg(not(windows))]
pub fn installed() -> Vec<Browser> {
    let path = env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = env::split_paths(&path).collect();
    let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
    let flatpaks = [
        env::var_os("FLATPAK_USER_DIR")
            .map_or_else(|| home.join(".local/share/flatpak"), PathBuf::from),
        "/var/lib/flatpak".into(),
    ];
    // The second is for Fedora and Arch.
    let snaps = ["/snap/bin", "/var/lib/snapd/snap/bin"].map(Path::new);
    let snaps = snaps.into_iter().find(|dir| dir.is_dir());
    find(
        &dirs,
        snaps.unwrap_or(Path::new("/snap/bin")),
        &flatpaks,
        &home,
    )
}

#[cfg(not(windows))]
fn find(dirs: &[PathBuf], snaps: &Path, flatpaks: &[PathBuf], home: &Path) -> Vec<Browser> {
    let in_path = |name: &str| dirs.iter().map(|dir| dir.join(name)).find(|p| p.is_file());
    // Two names may be the same program.
    let mut known = HashSet::new();
    let programs = NAMES.iter().filter_map(|(name, family)| {
        // On Ubuntu the program in `PATH` only starts the snap, which cannot
        // read the hidden folders of the user.
        let snap = snaps.join(name);
        let (program, profiles) = match snap.exists() {
            true => (snap, home.join("snap").join(name).join("common")),
            false => {
                let program = in_path(name)?;
                let real = fs::canonicalize(&program).unwrap_or_else(|_| program.clone());
                known.insert(real).then_some(())?;
                (program, default_cache_dir())
            }
        };
        Some(Browser {
            program,
            family: *family,
            profiles,
            flatpak: None,
        })
    });
    let flatpak = in_path("flatpak");
    let flatpaks = FLATPAKS.iter().filter_map(|(name, family)| {
        let installed = |dir: &PathBuf| dir.join("app").join(name).is_dir();
        Some(Browser {
            program: flatpak.clone().filter(|_| flatpaks.iter().any(installed))?,
            family: *family,
            profiles: default_cache_dir(),
            flatpak: Some(name),
        })
    });
    programs.chain(flatpaks).collect()
}

enum Connection {
    Firefox(Marionette),
    Chromium(DevTools),
}

/// Opens `url` in a window `height` pixels tall and reads it, with the first
/// browser that manages to. An interrupted reading is not tried again.
pub fn read<T>(url: &str, height: u32, mut read: impl FnMut(&mut Page) -> Result<T>) -> Result<T> {
    let mut failure = Error::Unsupported("there is no browser");
    for browser in installed() {
        match browser.read(url, height, &mut read) {
            Err(Error::Io(err)) if err.kind() == io::ErrorKind::Interrupted => {
                return Err(err.into());
            }
            Err(err) => {
                let message = format!("{} does not work: {err}", browser.name().display());
                logging::warn("browser", &message);
                failure = err;
            }
            read => return read,
        }
    }
    Err(failure)
}

impl Browser {
    pub fn name(&self) -> PathBuf {
        self.flatpak.map_or(self.program.clone(), PathBuf::from)
    }

    /// Like [`read`], only with this browser.
    pub fn read<T>(
        &self,
        url: &str,
        height: u32,
        read: impl FnOnce(&mut Page) -> Result<T>,
    ) -> Result<T> {
        read(&mut Page::open_in(self, url, height)?)
    }

    /// Writes the settings in the profile, and gives the arguments to start with.
    fn prepare(&self, profile: &Path) -> io::Result<Vec<OsString>> {
        let with_profile = |option: &str| {
            let mut argument = OsString::from(option);
            argument.push(profile);
            argument
        };
        let mut arguments = Vec::new();
        if let Some(name) = self.flatpak {
            arguments.extend(["run", "--die-with-parent"].map(OsString::from));
            arguments.extend([with_profile("--filesystem="), name.into()]);
        }
        match self.family {
            Family::Firefox => {
                fs::write(profile.join("user.js"), marionette::SETTINGS)?;
                arguments.extend(marionette::ARGUMENTS.iter().map(OsString::from));
                arguments.extend(["--profile".into(), profile.into()]);
            }
            Family::Chromium => {
                arguments.push(with_profile("--user-data-dir="));
                arguments.extend(devtools::ARGUMENTS.iter().map(OsString::from));
                arguments.push("about:blank".into());
            }
        }
        Ok(arguments)
    }
}

/// A page in a browser, which closes when this is dropped.
pub struct Page {
    connection: Connection,
    // Dropped after the connection.
    _process: Running,
}

impl Page {
    fn open_in(browser: &Browser, url: &str, height: u32) -> Result<Self> {
        let mut process = Running::start(&browser.program, &browser.profiles, |profile| {
            browser.prepare(profile)
        })?;
        let family = browser.family;
        let (port, path) = process.wait_for(family.port_file(), |text| parse_port(family, text))?;
        let connection = match family {
            Family::Firefox => {
                let mut firefox = Marionette::connect(port)?;
                firefox.open(url, WIDTH, height)?;
                Connection::Firefox(firefox)
            }
            Family::Chromium => {
                let mut chromium = DevTools::connect(port, &path)?;
                chromium.open(url, WIDTH, height)?;
                Connection::Chromium(chromium)
            }
        };
        Ok(Self {
            connection,
            _process: process,
        })
    }

    /// The value of a JavaScript expression in the page.
    pub fn eval(&mut self, expression: &str) -> Result<Value> {
        match &mut self.connection {
            Connection::Firefox(firefox) => firefox.eval(expression),
            Connection::Chromium(chromium) => chromium.eval(expression),
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        match &mut self.connection {
            Connection::Firefox(firefox) => firefox.quit(),
            Connection::Chromium(chromium) => chromium.quit(),
        }
    }
}

fn unexpected(what: &str) -> Error {
    io::Error::other(format!("unexpected answer from the browser: {what}")).into()
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;
    use std::slice;

    #[test]
    fn browsers_are_found_however_they_are_installed() {
        let dir = TempDir::new();
        let (bin, snaps, flatpaks) = (dir.join("bin"), dir.join("snap"), dir.join("flatpak"));
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&snaps).unwrap();
        fs::create_dir_all(flatpaks.join("app/com.brave.Browser")).unwrap();
        for program in [
            bin.join("firefox"),
            bin.join("microsoft-edge"),
            snaps.join("firefox"),
        ] {
            fs::write(program, "").unwrap();
        }
        let found = || {
            find(
                slice::from_ref(&bin),
                &snaps,
                slice::from_ref(&flatpaks),
                &dir,
            )
        };

        let browsers = found();
        assert_eq!(browsers.len(), 2, "no Flatpak without its program");
        assert_eq!(browsers[0].program, snaps.join("firefox"));
        assert_eq!(browsers[0].profiles, dir.join("snap/firefox/common"));
        assert_eq!(browsers[1].program, bin.join("microsoft-edge"));
        assert_eq!(browsers[1].family, Family::Chromium);

        // Another name of the same program.
        std::os::unix::fs::symlink("microsoft-edge", bin.join("microsoft-edge-stable")).unwrap();
        assert_eq!(found().len(), 2);

        fs::write(bin.join("flatpak"), "").unwrap();
        let browsers = found();
        assert_eq!(browsers[2].program, bin.join("flatpak"));
        assert_eq!(browsers[2].flatpak, Some("com.brave.Browser"));
    }
}
