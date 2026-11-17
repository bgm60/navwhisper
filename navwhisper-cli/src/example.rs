//! The example settings file, and `--write-example-config`.
//!
//! The text is the repository's `navtex.example.toml`, built into the program,
//! so the file the program writes, the file in the repository and the
//! README's description cannot differ. The tests load every profile in it.

use std::io::Write;

/// The example settings file, exactly as it is written.
pub const TEXT: &str = include_str!("../../navtex.example.toml");

/// The name used when `--write-example-config` is given no file name. It is
/// also the default for `--config`.
pub const DEFAULT_NAME: &str = "navtex.toml";

/// Writes the example settings to `path`, as UTF-8 text.
///
/// An existing file is never replaced: it is an error, and the file is left
/// as it was. (The file is made with `create_new`, so even a file that
/// appears while this runs is safe.)
pub fn write(path: &str) -> Result<(), String> {
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(format!(
                "{path} already exists, so it was left as it is. Give another name \
                 (--write-example-config other.toml), or delete the old file first"
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("cannot write {path}: the folder does not exist ({e})"));
        }
        Err(e) => return Err(format!("cannot write {path}: {e}")),
    };
    file.write_all(TEXT.as_bytes()).and_then(|()| file.sync_all()).map_err(|e| format!("cannot write {path}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn path(dir: &TempDir, name: &str) -> String {
        dir.path().join(name).to_str().unwrap().to_string()
    }

    #[test]
    fn the_file_is_written_exactly_as_the_built_in_text() {
        let dir = TempDir::new();
        let target = path(&dir, "navtex.toml");
        write(&target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), TEXT.as_bytes());
    }

    #[test]
    fn the_text_is_plain_ascii_without_a_byte_order_mark() {
        // So that every editor, and Windows PowerShell, reads it the same way.
        assert!(TEXT.is_ascii());
        assert!(!TEXT.starts_with('\u{feff}'));
        assert!(!TEXT.is_empty());
    }

    #[test]
    fn an_existing_file_is_never_overwritten() {
        let dir = TempDir::new();
        let target = path(&dir, "navtex.toml");
        std::fs::write(&target, "my own settings").unwrap();
        let error = write(&target).unwrap_err();
        assert!(error.contains("already exists") && error.contains("left as it is"), "{error}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "my own settings");
    }

    #[test]
    fn a_missing_folder_is_an_error_and_nothing_is_made() {
        let dir = TempDir::new();
        let target = path(&dir, "no-such-folder/navtex.toml");
        let error = write(&target).unwrap_err();
        assert!(error.contains("the folder does not exist"), "{error}");
        assert!(!dir.path().join("no-such-folder").exists());
    }

    #[test]
    fn every_profile_in_the_example_loads_and_the_one_the_message_names_is_there() {
        let table: toml::Table = TEXT.parse().unwrap();
        let names: Vec<&String> = table.keys().collect();
        assert!(names.len() >= 3, "{names:?}");
        for name in names {
            let loaded = crate::config::parse_profile(TEXT, "example", name).unwrap_or_else(|e| panic!("[{name}]: {e}"));
            assert!(loaded.warnings.is_empty(), "[{name}]: {:?}", loaded.warnings);
        }
        assert!(table.contains_key("live"), "the message after writing tells the user to run the live profile");
    }
}
