//! Where DualVoice keeps its files.

use std::path::PathBuf;

use directories::ProjectDirs;

/// Folder for settings, identity and trusted machines, created on demand.
///
/// Windows: `%APPDATA%\DualVoice\config`. Linux: `~/.config/dualvoice`.
pub fn config_dir() -> Option<PathBuf> {
    let dirs = ProjectDirs::from("", "", "DualVoice")?;
    let path = dirs.config_dir().to_path_buf();
    std::fs::create_dir_all(&path).ok()?;
    Some(path)
}

/// Folder for logs and other data that can be deleted safely.
pub fn data_dir() -> Option<PathBuf> {
    let dirs = ProjectDirs::from("", "", "DualVoice")?;
    let path = dirs.data_local_dir().to_path_buf();
    std::fs::create_dir_all(&path).ok()?;
    Some(path)
}
