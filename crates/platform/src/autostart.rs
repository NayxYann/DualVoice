//! Start DualVoice when the user logs in.

use auto_launch::AutoLaunchBuilder;

/// Argument given at login, so the window stays hidden.
pub const MINIMIZED_ARG: &str = "--minimized";

fn launcher() -> Option<auto_launch::AutoLaunch> {
    // Inside an AppImage the real executable path changes at each launch:
    // the AppImage file itself is what must be started.
    let path = std::env::var("APPIMAGE")
        .ok()
        .filter(|path| !path.is_empty())
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        })?;
    AutoLaunchBuilder::new()
        .set_app_name("DualVoice")
        .set_app_path(&path)
        .set_args(&[MINIMIZED_ARG])
        .build()
        .ok()
}

/// Whether DualVoice is registered to start at login.
pub fn is_enabled() -> bool {
    launcher()
        .and_then(|l| l.is_enabled().ok())
        .unwrap_or(false)
}

/// Registers or removes the login entry.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let launcher = launcher().ok_or("cannot find the program path")?;
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    result.map_err(|e| e.to_string())
}
