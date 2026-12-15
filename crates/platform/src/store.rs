//! Small text files saved safely.
//!
//! A file is written to a temporary name and renamed over the target, so a
//! crash or a full disk never leaves a half-written settings file. Files that
//! hold secrets are created readable by their owner only.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// Reads a text file, or `None` if it does not exist or cannot be read.
pub fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

/// Writes `text` to `path` atomically. With `private`, only the owner can read it.
pub fn write(path: &Path, text: &str, private: bool) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    {
        let mut file = create(&temp, private)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&temp, path)
}

#[cfg(unix)]
fn create(path: &Path, private: bool) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    if private {
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(not(unix))]
fn create(path: &Path, _private: bool) -> io::Result<File> {
    // The folder under %APPDATA% is only accessible to the user by default.
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dualvoice-test-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_then_read_and_overwrite() {
        let dir = temp_dir("rw");
        let path = dir.join("a.txt");
        assert_eq!(read(&path), None);
        write(&path, "one", false).unwrap();
        assert_eq!(read(&path).as_deref(), Some("one"));
        write(&path, "two", false).unwrap();
        assert_eq!(read(&path).as_deref(), Some("two"));
        assert!(!path.with_extension("tmp").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("private");
        let path = dir.join("key");
        write(&path, "secret", true).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        fs::remove_dir_all(dir).unwrap();
    }
}
