//! Embedded fonts: Inter (text) and a subset of Lucide (line icons), as in PlayNow.
//!
//! Icons are private-use characters (U+E000...) written straight into the text.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId};
use std::sync::Arc;

const INTER: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");
const LUCIDE: &[u8] = include_bytes!("../assets/fonts/lucide-subset.ttf");

/// Name of the semi-bold family (titles).
const SEMIBOLD: &str = "semibold";

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("Inter".into(), Arc::new(FontData::from_static(INTER)));
    fonts.font_data.insert(
        "Inter-SemiBold".into(),
        Arc::new(FontData::from_static(INTER_SEMIBOLD)),
    );
    // Lucide icons look a little small at equal size: enlarge them slightly and
    // lower them so they sit centered on the text line.
    fonts.font_data.insert(
        "Lucide".into(),
        Arc::new(FontData::from_static(LUCIDE).tweak(egui::FontTweak {
            scale: 1.1,
            y_offset_factor: 0.12,
            ..Default::default()
        })),
    );

    let defaults = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut regular = vec!["Inter".to_string(), "Lucide".to_string()];
    regular.extend(defaults.iter().cloned());
    let mut semibold = vec!["Inter-SemiBold".to_string(), "Lucide".to_string()];
    semibold.extend(defaults);

    fonts.families.insert(FontFamily::Proportional, regular);
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), semibold);
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.push("Lucide".into());
    }
    ctx.set_fonts(fonts);
}

/// Semi-bold font at the given size.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Semi-bold family, for `RichText::family`.
pub fn semibold_family() -> FontFamily {
    FontFamily::Name(SEMIBOLD.into())
}
