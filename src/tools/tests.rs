use std::io::{Read, Write};
use std::path::PathBuf;
use std::{fs, io, thread};

use sha2::{Digest, Sha256};

use super::copies::{
    ToolCopy, Version, find_in_path, parse_version_output, program_version, scan_copies,
};
use super::release::{checksum_for, deno_asset};
use super::toolbox::{State, Toolbox};
use super::*;
use crate::source::http::now_unix_secs;
use crate::temp_dir::TempDir;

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

fn copy(text: &str) -> ToolCopy {
    ToolCopy {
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
        state
            .obsolete()
            .iter()
            .map(|copy| copy.version.to_string())
            .collect()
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
    assert!(
        obsolete(&state).is_empty(),
        "the system caught up, but a spare stays"
    );

    state.system = None;
    state.managed = vec![copy("2026.10.1"), copy("2026.12.12"), copy("2026.11.23")];
    assert_eq!(obsolete(&state), ["2026.10.01"]);
}

#[test]
fn an_update_that_arrives_in_the_meantime_is_not_rejected() {
    let root = TempDir::new();
    let toolbox = Toolbox::open(root.to_path_buf());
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
    let root = TempDir::new();
    let toolbox = Toolbox::open(root.to_path_buf());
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
    let saved = Toolbox::open(root.to_path_buf()).lock().saved.clone();
    assert_eq!(saved.rejected.as_deref(), Some("2026.12.12"));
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
    let powershell =
        format!("\nAlgorithm : SHA256\nHash      : {hash}\nPath      : C:\\a\\deno.zip\n");
    assert_eq!(
        checksum_for(&powershell, ""),
        Some(hash.to_ascii_lowercase())
    );
}

/// Serves `body` once over plain HTTP and returns its URL.
fn serve_once(body: Vec<u8>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/yt-dlp.zip", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 2048];
        let _ = stream.read(&mut request);
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(&body));
    });
    url
}

#[test]
fn altered_downloads_are_never_installed() {
    let root = TempDir::new();
    let toolbox = Toolbox::open(root.to_path_buf());
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
    zip.start_file("yt-dlp_linux", options).unwrap();
    zip.write_all(b"#!/bin/sh\necho 2026.12.12\n").unwrap();
    let archive = zip.finish().unwrap().into_inner();
    let sum: String = Sha256::digest(&archive)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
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
}

/// While another process starts, it may hold for a moment a file that was just
/// written: Linux refuses to run it until then.
#[cfg(target_os = "linux")]
#[test]
fn a_program_still_busy_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;

    let root = TempDir::new();
    let program = root.join("program");
    fs::write(&program, "#!/bin/sh\necho 2026.12.12\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let writing = fs::OpenOptions::new().append(true).open(&program).unwrap();
    let holder = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        drop(writing);
    });
    assert_eq!(program_version(&program), Some(version("2026.12.12")));
    holder.join().unwrap();
}

#[test]
fn a_deno_that_does_not_start_is_left_alone_for_a_day() {
    if deno_asset().is_none() || find_in_path("deno").is_some() {
        return;
    }
    let root = TempDir::new();
    let toolbox = Toolbox::open(root.to_path_buf());
    assert!(toolbox.needs_deno());
    toolbox.lock().saved.deno_checked_at = now_unix_secs();
    assert!(
        toolbox.needs_deno(),
        "the last download may have been interrupted"
    );
    toolbox.lock().saved.broken_deno = Some("2.9.10".into());
    assert!(!toolbox.needs_deno());
    toolbox.lock().saved.deno_checked_at = now_unix_secs() - CHECK_INTERVAL.as_secs();
    assert!(toolbox.needs_deno());
}
