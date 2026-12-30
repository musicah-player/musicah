//! Files that can be fetched again, kept on disk up to a certain size.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Keeps a file for the next time; without it, it is only fetched again.
pub(crate) fn store(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension("tmp");
    let _ = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&tmp, bytes))
        .and_then(|()| fs::rename(&tmp, path));
}

/// Deletes the oldest files beyond `max_bytes`.
pub(crate) fn prune(dir: &Path, max_bytes: u64) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let metadata = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            Some((metadata.modified().ok()?, metadata.len(), entry.path()))
        })
        .collect();
    files.sort_by(|a, b| b.cmp(a));
    let mut total = 0;
    for (_, size, path) in files {
        total += size;
        if total > max_bytes {
            let _ = fs::remove_file(path);
        }
    }
}
