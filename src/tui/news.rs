//! What is new in this version, shown once after an update.

use std::path::{Path, PathBuf};
use std::{fs, io};

use crate::logging;
use crate::paths::default_state_dir;

/// The version that the texts ([`crate::i18n::Text::news`]) are about. A version
/// without news of its own shows nothing.
const ABOUT: &str = "0.1.5";

/// The last version that was opened here.
pub(super) fn default_path() -> PathBuf {
    default_state_dir().join("seen-version")
}

/// Whether to show the news of `current`, which is from now on a known version.
/// Who has just installed musicah (not `used_before`) has nothing to catch up on.
pub(super) fn are_due(path: &Path, current: &str, used_before: bool) -> bool {
    let seen = fs::read_to_string(path).ok();
    if seen.as_deref().map(str::trim) == Some(current) {
        return false;
    }
    if let Err(err) = remember(path, current) {
        // Better no news than the same ones each time.
        logging::warn("news", &format!("cannot write {}: {err}", path.display()));
        return false;
    }
    current == ABOUT && (seen.is_some() || used_before)
}

fn remember(path: &Path, version: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;

    #[test]
    fn the_news_are_shown_once_and_only_after_an_update() {
        let dir = TempDir::new();
        let path = dir.join("state").join("seen-version");
        // A new user, then the same version again.
        assert!(!are_due(&path, ABOUT, false));
        assert!(!are_due(&path, ABOUT, true));

        // From a version that did not write the file.
        fs::remove_file(&path).unwrap();
        assert!(are_due(&path, ABOUT, true));
        assert!(!are_due(&path, ABOUT, true));

        // From one that did.
        fs::write(&path, "0.1.0\n").unwrap();
        assert!(are_due(&path, ABOUT, true));

        // A later version without news.
        assert!(!are_due(&path, "99.0.0", true));
    }

    #[test]
    fn without_a_place_to_remember_nothing_is_shown() {
        let dir = TempDir::new();
        fs::write(dir.join("file"), "").unwrap();
        assert!(!are_due(&dir.join("file").join("seen"), ABOUT, true));
    }
}
