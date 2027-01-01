//! The browsers that read long playlists, and what is left after them: nothing.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

use musicah::browser::{self, COMMAND};

const MUSICAH: &str = env!("CARGO_BIN_EXE_musicah");

fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::create_dir_all(&folder).unwrap();
    folder
}

/// A guard with a program that takes long, in place of a browser.
fn guard(profile: &Path, program: &str, arguments: &[&str]) -> Child {
    Command::new(MUSICAH)
        .arg(COMMAND)
        .arg(profile)
        .arg(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn without_musicah_the_browser_closes_and_its_profile_goes_away() {
    let profile = folder("closes").join("musicah-browser-1-1");
    fs::create_dir_all(profile.join("cache")).unwrap();
    let slow: (&str, &[&str]) = match cfg!(windows) {
        true => ("ping", &["-n", "60", "127.0.0.1"]),
        false => ("sleep", &["60"]),
    };
    let started = Instant::now();
    let mut guard = guard(&profile, slow.0, slow.1);
    thread::sleep(Duration::from_millis(300));
    assert!(guard.try_wait().unwrap().is_none());
    assert!(profile.exists());
    // What happens also when musicah is killed.
    drop(guard.stdin.take());
    assert!(guard.wait().unwrap().success());
    assert!(!profile.exists());
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_browser_that_does_not_start_is_reported() {
    let profile = folder("fails").join("musicah-browser-1-1");
    fs::create_dir_all(&profile).unwrap();
    assert!(
        !guard(&profile, "no-such-browser", &[])
            .wait()
            .unwrap()
            .success()
    );
    assert!(!profile.exists());
    // Only a profile is ever deleted.
    let other = folder("not-a-profile");
    assert!(
        !guard(&other, "no-such-browser", &[])
            .wait()
            .unwrap()
            .success()
    );
    assert!(other.exists());
}

/// Needs the browsers, so it is for who has some: `cargo test -- --ignored`.
#[test]
#[ignore]
fn every_browser_reads_a_page_and_leaves_nothing() {
    browser::guard_with(MUSICAH.into());
    let cache = folder("browsers");
    let page = cache.join("page.html");
    fs::write(
        &page,
        "<p></p><script>document.querySelector('p').textContent = innerHeight</script>",
    )
    .unwrap();
    let url = format!("file:///{}", page.to_string_lossy().replace('\\', "/"));
    let url = url.replace("file:////", "file:///");
    let ours = format!("musicah-browser-{}-", std::process::id());
    let left = || -> Vec<PathBuf> {
        let caches = ["XDG_CACHE_HOME", "HOME", "LOCALAPPDATA"];
        let caches = caches.iter().filter_map(env::var_os).map(PathBuf::from);
        let folders = caches.flat_map(|dir| {
            ["musicah", ".cache/musicah", "musicah/cache"].map(|folder| dir.join(folder))
        });
        let entries = folders.filter_map(|folder| fs::read_dir(folder).ok());
        let paths = entries.flatten().flatten().map(|entry| entry.path());
        let is_ours = |path: &PathBuf| {
            let name = path.file_name().unwrap_or_default();
            name.to_string_lossy().starts_with(&ours)
        };
        paths.filter(is_ours).collect()
    };

    let (mut working, mut problems) = (0, Vec::new());
    for browser in browser::installed() {
        let name = browser.name().display().to_string();
        let started = Instant::now();
        let result = browser.read(&url, 20_000, |page| {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                let text = page.eval("innerHeight")?;
                if text.as_u64().is_some_and(|height| height > 15_000) {
                    return Ok(());
                }
                if Instant::now() > deadline {
                    return Err(io::Error::other(format!("the window is {text} tall")).into());
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
        let seconds = started.elapsed().as_secs_f32();
        println!("{name}: {result:?} in {seconds:.1} s");
        match result {
            Ok(()) => working += 1,
            // Not all the browsers of a computer work, and musicah goes on with
            // the next one.
            Err(err) if err.to_string().contains("does not start") => {
                println!("::warning::{name} does not start here");
            }
            Err(err) => problems.push(format!("{name}: {err} after {seconds:.1} s")),
        }
        let left = left();
        if !left.is_empty() {
            problems.push(format!("{name} leaves {left:?}"));
        }
    }
    if working == 0 {
        problems.push("no browser works here".into());
    }
    // GitHub shows it next to the result.
    for problem in &problems {
        println!("::error::{problem}");
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
