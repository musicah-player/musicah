//! New versions of musicah itself: the notice in the interface, and
//! `musicah --update`, which puts the latest release in place of this program.
//!
//! Only the copies made by the installer are concerned: the others belong to
//! the package manager that brought them.

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io, thread};

use sha2::{Digest, Sha256};

use crate::logging;

use super::copies::{Version, ffmpeg_version, program_version};
use super::release::{checksum_for, failed, get_text, latest_release};
use super::toolbox::{Toolbox, hex};
use super::{CHECK_INTERVAL, TOOLBOX, ToolEvent, own_ffmpeg};

/// An update takes much less.
const UNFINISHED_AGE: Duration = Duration::from_secs(3600);

/// How `musicah --update` ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnUpdate {
    /// This is already the latest version.
    Current,
    Done(String),
    /// Not a copy made by the installer.
    NotOurs,
}

/// The files of a release for this system: musicah and the rarer formats.
fn own_assets() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") if cfg!(target_env = "gnu") => {
            Some(("musicah-linux-x86_64", "musicah-formats-linux-x86_64"))
        }
        ("windows", "x86_64") => Some((
            "musicah-windows-x86_64.exe",
            "musicah-formats-windows-x86_64.exe",
        )),
        _ => None,
    }
}

/// Whether a package manager looks after the program at `path`.
pub(super) fn is_packaged(path: &Path) -> bool {
    let system = ["/usr", "/nix", "/gnu", "/app", "/snap"]
        .iter()
        .any(|dir| path.starts_with(dir));
    (system && !path.starts_with("/usr/local"))
        || path.components().any(|part| {
            let part = part.as_os_str();
            [".cargo", "WinGet", "scoop"]
                .iter()
                .any(|name| part.eq_ignore_ascii_case(name))
        })
}

/// Set when the program of a release is built: a copy that somebody compiled is
/// theirs to update.
const RELEASED: bool = option_env!("MUSICAH_RELEASE").is_some();

/// This program, if it can be replaced.
fn own_program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    (RELEASED && own_assets().is_some() && !is_packaged(&program)).then_some(program)
}

/// Whether `musicah --update` works for this copy.
pub fn updates_itself() -> bool {
    own_program().is_some()
}

/// Windows does not delete a program that is running: an update leaves the old
/// one until the next start.
pub fn remove_old_copies() {
    if !cfg!(windows) {
        return;
    }
    for program in own_program().into_iter().chain(own_ffmpeg()) {
        let _ = fs::remove_file(old_copy(&program));
    }
}

/// Looks for a new version in the background, at most once a day, and tells
/// the interface. `saved` remembers the latest one between sessions.
pub fn watch_own_version(repo: &'static str, current: &'static str, saved: PathBuf) {
    let (Some(toolbox), true) = (TOOLBOX.get(), updates_itself()) else {
        return;
    };
    let watch = move || match latest_known(&saved, || Ok(latest_release(repo)?.1)) {
        Ok(latest) if Version::parse(current).is_some_and(|current| latest > current) => {
            let event = ToolEvent::NewMusicah(latest.to_string());
            toolbox.lock().events.push_back(event);
        }
        Ok(_) => {}
        Err(err) => logging::warn("update", &format!("cannot look for a new version: {err}")),
    };
    let _ = thread::Builder::new()
        .name("musicah-update".into())
        .spawn(watch);
}

/// The version in the file `saved` if it was written less than a day ago,
/// otherwise the one that `look` finds.
pub(super) fn latest_known(
    saved: &Path,
    look: impl FnOnce() -> crate::Result<Version>,
) -> crate::Result<Version> {
    let recent = fs::metadata(saved)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < CHECK_INTERVAL));
    if recent
        && let Ok(text) = fs::read_to_string(saved)
        && let Some(version) = Version::parse(&text)
    {
        return Ok(version);
    }
    let latest = look()?;
    let write = || -> io::Result<()> {
        if let Some(dir) = saved.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(saved, latest.to_string())
    };
    if let Err(err) = write() {
        logging::warn(
            "update",
            &format!("cannot write {}: {err}", saved.display()),
        );
    }
    Ok(latest)
}

/// Replaces this program with the latest release, if it is newer. The rarer
/// formats follow, if they are installed.
pub fn update_own(repo: &str, current: &str, tools_dir: PathBuf) -> crate::Result<OwnUpdate> {
    let (Some((asset, formats_asset)), Some(program)) = (own_assets(), own_program()) else {
        return Ok(OwnUpdate::NotOurs);
    };
    let (tag, latest) = latest_release(repo)?;
    if Version::parse(current).is_some_and(|current| current >= latest) {
        return Ok(OwnUpdate::Current);
    }
    eprintln!("musicah {current} → {latest} …");
    let toolbox = Toolbox::open(tools_dir);
    toolbox.show_progress();
    let base = format!("{repo}/releases/download/{tag}");
    // First, so that a failure leaves the old musicah and the next try does
    // both again.
    if let Some(formats) = own_ffmpeg() {
        let url = format!("{base}/{formats_asset}");
        renew(&toolbox, &url, &formats, |new| {
            ffmpeg_version(new).is_some()
        })?;
    }
    renew(&toolbox, &format!("{base}/{asset}"), &program, |new| {
        program_version(new).as_ref() == Some(&latest)
    })?;
    Ok(OwnUpdate::Done(latest.to_string()))
}

/// Puts the file at `url` in place of `program`, after checking its SHA-256
/// and that it `works` here. Until then nothing changes.
pub(super) fn renew(
    toolbox: &Toolbox,
    url: &str,
    program: &Path,
    works: impl Fn(&Path) -> bool,
) -> crate::Result<()> {
    let sum = checksum_for(&get_text(&format!("{url}.sha256"))?, "")
        .ok_or_else(|| failed(format!("no checksum for {url}")))?;
    if fs::read(program).is_ok_and(|bytes| hex(&Sha256::digest(bytes)) == sum) {
        return Ok(());
    }
    remove_unfinished(program);
    let new = sibling(program, &format!("new-{}", std::process::id()));
    fs::File::create(&new)
        .map_err(|err| failed(format!("cannot write {}: {err}", new.display())))?;
    let result = (|| {
        if toolbox.download(url, &new)? != sum {
            return Err(failed(format!("wrong checksum for {url}")));
        }
        make_executable(&new)?;
        when_free(|| works(&new).then_some(()).ok_or(()))
            .map_err(|()| failed("the new version does not start on this system".into()))?;
        replace(&new, program).map_err(|err| {
            let program = program.display();
            failed(format!(
                "cannot replace {program}: {err}. Close musicah and try again"
            ))
        })
    })();
    let _ = fs::remove_file(&new);
    result
}

/// Removes what was left by an update that was interrupted.
fn remove_unfinished(program: &Path) {
    let (Some(dir), Some(name)) = (program.parent(), program.file_stem()) else {
        return;
    };
    let start = format!("{}.new-", name.to_string_lossy());
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(&start);
        // A recent one may belong to another update.
        let modified = entry.metadata().and_then(|meta| meta.modified());
        let old = modified.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > UNFINISHED_AGE));
        if ours && old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A program that is running can be replaced on Linux, only renamed on Windows.
fn replace(new: &Path, program: &Path) -> io::Result<()> {
    if !cfg!(windows) {
        return fs::rename(new, program);
    }
    let old = old_copy(program);
    when_free(|| fs::rename(program, &old))?;
    if let Err(err) = when_free(|| fs::rename(new, program)) {
        // Better the version of before than none.
        let _ = fs::rename(&old, program);
        return Err(err);
    }
    let _ = fs::remove_file(&old);
    Ok(())
}

/// On Windows an antivirus may hold for a few seconds a file that was just
/// written: whatever fails is tried again for about ten.
fn when_free<T, E>(mut work: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let mut left = if cfg!(windows) { 20 } else { 0 };
    loop {
        match work() {
            Err(_) if left > 0 => left -= 1,
            result => return result,
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// The name that the installer for Windows uses too, and removes.
fn old_copy(program: &Path) -> PathBuf {
    sibling(program, "old")
}

/// `musicah.exe` → `musicah.<tag>.exe`.
fn sibling(program: &Path, tag: &str) -> PathBuf {
    program.with_extension(format!("{tag}{}", std::env::consts::EXE_SUFFIX))
}

fn make_executable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
