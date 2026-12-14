//! User settings, saved as JSON.

use serde::{Deserialize, Serialize};

use crate::i18n::Lang;

/// Accent colors offered in the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    Blue,
    Green,
    Violet,
    Orange,
    Rose,
    Teal,
}

impl Accent {
    /// Every accent, in display order.
    pub const ALL: [Accent; 6] = [
        Accent::Blue,
        Accent::Green,
        Accent::Violet,
        Accent::Orange,
        Accent::Rose,
        Accent::Teal,
    ];

    /// The color as RGB.
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Accent::Blue => [59, 130, 246],
            Accent::Green => [34, 170, 100],
            Accent::Violet => [139, 92, 246],
            Accent::Orange => [234, 120, 30],
            Accent::Rose => [225, 70, 130],
            Accent::Teal => [20, 160, 170],
        }
    }
}

/// Everything the user can change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Interface language; `None` follows the system.
    pub language: Option<Lang>,
    /// Dark theme.
    pub dark: bool,
    /// Accent color.
    pub accent: Accent,
    /// Name shown to the other machines.
    pub name: String,
    /// Favorite machines, by name, in order of preference.
    pub favorites: Vec<String>,
    /// Chosen microphone (`None` = system default).
    pub input: Option<String>,
    /// Chosen speakers (`None` = system default).
    pub output: Option<String>,
    /// Volume of the remote voice, 0 to 200.
    pub volume_percent: u32,
    /// Noise suppression on.
    pub denoise: bool,
    /// Noise suppression intensity, 0 to 100.
    pub denoise_percent: u32,
    /// Start DualVoice when the user logs in.
    pub launch_at_login: bool,
    /// Connect to the first available favorite when DualVoice starts.
    pub connect_favorites_at_startup: bool,
    /// Stay in the tray when started at login.
    pub start_minimized: bool,
    /// The close button hides the window instead of quitting.
    pub close_to_tray: bool,
    /// Last address typed in "connect by IP".
    pub manual_address: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            dark: true,
            accent: Accent::Blue,
            name: default_name(),
            favorites: Vec::new(),
            input: None,
            output: None,
            volume_percent: 100,
            denoise: true,
            denoise_percent: 100,
            launch_at_login: false,
            connect_favorites_at_startup: false,
            start_minimized: true,
            close_to_tray: true,
            manual_address: String::new(),
        }
    }
}

/// The computer's name, cleaned up to be a valid machine name.
pub fn default_name() -> String {
    let raw = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .unwrap_or_default();
    clean_name(&raw).unwrap_or_else(|| "DualVoice".to_string())
}

/// Trims a name and checks it is valid on the wire (1 to 32 printable characters).
pub fn clean_name(raw: &str) -> Option<String> {
    let name: String = raw
        .trim()
        .chars()
        .take(dualvoice_core::wire::MAX_NAME_CHARS)
        .collect();
    dualvoice_core::wire::validate_name(&name).ok()?;
    Some(name)
}

impl Settings {
    /// Parses a settings file. Anything unreadable gives the defaults, and
    /// out-of-range values are corrected.
    pub fn from_json(text: &str) -> Self {
        let mut settings: Settings = serde_json::from_str(text).unwrap_or_default();
        settings.sanitize();
        settings
    }

    /// The JSON to write to disk.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Brings every field back into its valid range.
    pub fn sanitize(&mut self) {
        self.volume_percent = self.volume_percent.min(200);
        self.denoise_percent = self.denoise_percent.min(100);
        if clean_name(&self.name).is_none() {
            self.name = default_name();
        }
        self.favorites
            .retain(|favorite| clean_name(favorite).is_some());
        let mut seen = Vec::new();
        self.favorites.retain(|favorite| {
            let fresh = !seen.contains(favorite);
            seen.push(favorite.clone());
            fresh
        });
        self.manual_address.truncate(64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let settings = Settings {
            favorites: vec!["Salon".to_string(), "Bureau".to_string()],
            language: Some(Lang::Fr),
            accent: Accent::Rose,
            input: Some("alsa:abc".to_string()),
            ..Settings::default()
        };
        assert_eq!(Settings::from_json(&settings.to_json()), settings);
    }

    #[test]
    fn garbage_gives_defaults_and_missing_fields_are_filled() {
        assert_eq!(Settings::from_json("not json").volume_percent, 100);
        assert_eq!(Settings::from_json("").favorites, Vec::<String>::new());
        let partial = Settings::from_json(r#"{"dark": false, "future_field": 1}"#);
        assert!(!partial.dark);
        assert!(partial.close_to_tray);
    }

    #[test]
    fn values_are_corrected() {
        let settings = Settings::from_json(
            r#"{"volume_percent": 9999, "denoise_percent": 500, "name": "\u0007bad", "favorites": ["A", "A", "", "B"]}"#,
        );
        assert_eq!(settings.volume_percent, 200);
        assert_eq!(settings.denoise_percent, 100);
        assert!(clean_name(&settings.name).is_some());
        assert_eq!(settings.favorites, vec!["A".to_string(), "B".to_string()]);
    }

    #[test]
    fn names_are_validated_and_cut() {
        assert_eq!(clean_name("  Salon  ").as_deref(), Some("Salon"));
        assert_eq!(clean_name(""), None);
        assert_eq!(
            clean_name("x".repeat(80).as_str()).map(|n| n.chars().count()),
            Some(32)
        );
    }
}
