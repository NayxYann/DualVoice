//! Colors and styling.

use eframe::egui::{self, Color32, CornerRadius, Stroke};

use crate::settings::Accent;

/// Applies the theme to the whole interface.
pub fn apply(ctx: &egui::Context, dark: bool, accent: Accent) {
    let [r, g, b] = accent.rgb();
    let accent = Color32::from_rgb(r, g, b);
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.selection.bg_fill = accent;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.hyperlink_color = accent;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);
    let round = CornerRadius::same(8);
    visuals.widgets.noninteractive.corner_radius = round;
    visuals.widgets.inactive.corner_radius = round;
    visuals.widgets.hovered.corner_radius = round;
    visuals.widgets.active.corner_radius = round;
    visuals.window_corner_radius = CornerRadius::same(12);
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
    });
}

/// The accent as an egui color.
pub fn accent_color(accent: Accent) -> Color32 {
    let [r, g, b] = accent.rgb();
    Color32::from_rgb(r, g, b)
}
