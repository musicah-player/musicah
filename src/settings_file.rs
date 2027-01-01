//! Changes made from the interface to `config.toml`. Only the value that
//! changes is touched: comments and order remain those of the user.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use toml_edit::{Decor, DocumentMut, Item, Table, Value};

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
        (_, None) => remove(document, section, name),
    }
}

/// Takes a setting away, but not the comments above it: they go to what follows.
fn remove(document: &mut DocumentMut, section: Option<&str>, name: &str) {
    let table = match section {
        None => Some(document.as_table_mut()),
        Some(section) => document.get_mut(section).and_then(Item::as_table_mut),
    };
    let Some(table) = table else { return };
    let comments = table.key(name).and_then(|key| comments(key.leaf_decor()));
    let next = name_after(table, name);
    if table.remove(name).is_none() {
        return;
    }
    let empty = table.is_empty() && comments_of(table).is_none();
    if let (Some(comments), Some(next)) = (&comments, &next) {
        return put_before(table, next, comments);
    }
    let Some(section) = section else {
        if let Some(comments) = comments {
            put_at_the_end(document, &comments);
        }
        return;
    };
    let next = name_after(document, section);
    if empty {
        document.remove(section);
    }
    match (comments, next) {
        (None, _) => {}
        (Some(comments), Some(next)) => put_before(document, &next, &comments),
        (Some(comments), None) => put_at_the_end(document, &comments),
    }
}

fn comments(decor: &Decor) -> Option<String> {
    let text = decor.prefix()?.as_str()?;
    text.contains('#').then(|| text.to_owned())
}

fn comments_of(table: &Table) -> Option<String> {
    comments(table.decor())
}

fn name_after(table: &Table, name: &str) -> Option<String> {
    let mut names = table.iter().map(|(name, _)| name);
    names.find(|other| *other == name)?;
    names.next().map(str::to_owned)
}

fn put_before(table: &mut Table, name: &str, comments: &str) {
    let decor = match table.get_mut(name) {
        Some(Item::Table(section)) => section.decor_mut(),
        _ => match table.key_mut(name) {
            Some(mut key) => return prepend(key.leaf_decor_mut(), comments),
            None => return,
        },
    };
    prepend(decor, comments);
}

fn prepend(decor: &mut Decor, comments: &str) {
    let own = decor.prefix().and_then(|prefix| prefix.as_str());
    let both = comments.to_owned() + own.unwrap_or_default();
    decor.set_prefix(both);
}

fn put_at_the_end(document: &mut DocumentMut, comments: &str) {
    let end = document.trailing().as_str().unwrap_or_default();
    document.set_trailing(comments.to_owned() + end);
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
    fn a_setting_taken_away_leaves_its_comments() {
        let without = |text: &str, section: Option<&str>, name: &str| {
            let mut document: DocumentMut = text.parse().unwrap();
            set(&mut document, section, name, None);
            document.to_string()
        };
        assert_eq!(
            without(
                "# mine\n\n# device\naudio_device = \"USB\"\nvolume = 1\n",
                None,
                "audio_device"
            ),
            "# mine\n\n# device\nvolume = 1\n"
        );
        assert_eq!(
            without(
                "# mine\nvolume = 1\n\n[keys]\nnext = \"n\"\n",
                None,
                "volume"
            ),
            "# mine\n\n[keys]\nnext = \"n\"\n"
        );
        assert_eq!(without("# mine\nvolume = 1\n", None, "volume"), "# mine\n");
        let keys = "volume = 1\n\n[keys]\n# forward\nnext = \"n\"\n";
        assert_eq!(
            without(keys, Some("keys"), "next"),
            "volume = 1\n# forward\n"
        );
        let keys = "# my keys\n[keys]\nnext = \"n\"\n\n[normalization]\nenabled = true\n";
        assert_eq!(
            without(keys, Some("keys"), "next"),
            "# my keys\n[keys]\n\n[normalization]\nenabled = true\n"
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
