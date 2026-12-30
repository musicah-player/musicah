//! Changes made from the interface to `config.toml`. Only the value that
//! changes is touched: comments and order remain those of the user.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, Value};

use crate::config::toml_error;

/// Applies `edit` to the settings in `path`. A file with mistakes is not
/// touched.
pub fn change(path: &Path, edit: impl FnOnce(&mut DocumentMut)) -> crate::Result<()> {
    let text = match fs::read_to_string(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
        text => text?,
    };
    let mut document: DocumentMut = text.parse().map_err(toml_error)?;
    edit(&mut document);
    let edited = document.to_string();
    if edited == text {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    // The file may be a link to where the user keeps all the settings.
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let new = real.with_extension("toml.new");
    fs::write(&new, edited)?;
    if let Ok(old) = fs::metadata(&real) {
        fs::set_permissions(&new, old.permissions())?;
    }
    fs::rename(&new, &real)?;
    Ok(())
}

/// Writes a setting, or takes it away with `None`. `section` is the table it
/// belongs to.
pub fn set(document: &mut DocumentMut, section: Option<&str>, name: &str, value: Option<Value>) {
    let table = match section {
        None => document.as_table_mut(),
        Some(section) => {
            if value.is_none() && !document.contains_key(section) {
                return;
            }
            let item = document
                .entry(section)
                .or_insert_with(|| Item::Table(Table::new()));
            if let Some(inline) = item.as_inline_table_mut() {
                match value {
                    Some(value) => _ = inline.insert(name, value),
                    None => _ = inline.remove(name),
                }
                return;
            }
            let Some(table) = item.as_table_mut() else {
                return;
            };
            table
        }
    };
    match (table.get_mut(name).and_then(Item::as_value_mut), value) {
        (Some(old), Some(mut new)) => {
            // Where the comment on the same line is.
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        (_, Some(new)) => _ = table.insert(name, Item::Value(new)),
        (_, None) => {
            let removed = table.remove(name).is_some();
            if removed
                && table.is_empty()
                && let Some(section) = section
            {
                document.remove(section);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;

    #[test]
    fn only_the_changed_value_moves() {
        let dir = TempDir::new();
        let path = dir.join("config.toml");
        let before = "# mine\nlanguage = \"it\" # yes\nvolume = 0.5\n\n\
                      [normalization]\ntarget_lufs = -14.0    # higher is louder\n";
        fs::write(&path, before).unwrap();
        change(&path, |document| {
            set(document, None, "language", Some("en".into()));
            set(document, None, "music_dir", Some("~/Songs".into()));
            set(
                document,
                Some("normalization"),
                "enabled",
                Some(false.into()),
            );
            set(
                document,
                Some("normalization"),
                "target_lufs",
                Some((-16.0).into()),
            );
            set(document, Some("keys"), "next", Some("n".into()));
            set(document, Some("keys"), "quit", None);
        })
        .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# mine\nlanguage = \"en\" # yes\nvolume = 0.5\nmusic_dir = \"~/Songs\"\n\n\
             [normalization]\ntarget_lufs = -16.0    # higher is louder\nenabled = false\n\n\
             [keys]\nnext = \"n\"\n"
        );
    }

    #[test]
    fn a_missing_file_is_made_and_a_wrong_one_is_left_alone() {
        let dir = TempDir::new();
        let path = dir.join("new/config.toml");
        let write = |document: &mut DocumentMut| set(document, None, "logo", Some("arch".into()));
        change(&path, write).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "logo = \"arch\"\n");
        fs::write(&path, "volume = \n").unwrap();
        assert!(change(&path, write).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "volume = \n");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_remains_a_link() {
        let dir = TempDir::new();
        let (real, link) = (dir.join("mine.toml"), dir.join("config.toml"));
        fs::write(&real, "").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        change(&link, |document| set(document, None, "a", Some(1.into()))).unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "a = 1\n");
    }
}
