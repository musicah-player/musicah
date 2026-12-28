//! Official releases: the latest version, its files and their checksums.

use std::io;

use ureq::ResponseExt;

use crate::source::http;

use super::copies::Version;

/// Far above any real release; stops a runaway download.
pub(super) const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

pub(super) fn does_not_start(tag: &str) -> crate::Error {
    failed(format!("yt-dlp {tag} does not start on this system"))
}

pub(super) fn failed(message: String) -> crate::Error {
    crate::Error::Io(io::Error::other(message))
}

pub(super) fn get(url: &str) -> crate::Result<ureq::http::Response<ureq::Body>> {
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

pub(super) fn get_text(url: &str) -> crate::Result<String> {
    get(url)?
        .into_body()
        .read_to_string()
        .map_err(|err| failed(format!("{url}: {err}")))
}

/// Tag and version of the latest release: the page redirects to
/// `…/releases/tag/<tag>`.
pub(super) fn latest_release(repo: &str) -> crate::Result<(String, Version)> {
    let response = get(&format!("{repo}/releases/latest"))?;
    let path = response.get_uri().path();
    let (_, tag) = path
        .rsplit_once("/tag/")
        .ok_or_else(|| failed(format!("no release found at {repo}")))?;
    let version = Version::parse(tag).ok_or_else(|| failed(format!("odd version '{tag}'")))?;
    Ok((tag.to_string(), version))
}

/// The SHA-256 on the line that ends with `name`. The files of Deno describe a
/// single archive in different layouts: an empty `name` takes the first hash.
pub(super) fn checksum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines()
        .filter(|line| name.is_empty() || line.split_whitespace().last() == Some(name))
        .flat_map(str::split_whitespace)
        .find(|word| word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
}

/// Official archive for this system: a folder with its own Python, which
/// starts more than twice as fast as the single-file programs.
pub(super) fn ytdlp_asset() -> Option<&'static str> {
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

pub(super) fn deno_asset() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") if cfg!(target_env = "gnu") => {
            Some("deno-x86_64-unknown-linux-gnu.zip")
        }
        ("linux", "aarch64") if cfg!(target_env = "gnu") => {
            Some("deno-aarch64-unknown-linux-gnu.zip")
        }
        ("windows", "x86_64") => Some("deno-x86_64-pc-windows-msvc.zip"),
        _ => None,
    }
}
