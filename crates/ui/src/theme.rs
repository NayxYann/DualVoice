//! Themes: a mode (light, dark, system) x a color (blue, green, pink, gray, custom).
//! The same design system as PlayNow, so both applications look alike.
//!
//! The color does not only change the accent: backgrounds, panels and cards are
//! tinted so the whole application changes mood. "Custom" builds the entire
//! palette from a single color chosen by the user.

use eframe::egui::{self, Color32, CornerRadius, Stroke};
use serde::{Deserialize, Serialize};
use std::sync::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeColor {
    Blue,
    Green,
    Pink,
    #[default]
    Gray,
    /// Palette built from `Settings::custom_color`.
    Custom,
}

impl ThemeColor {
    pub const ALL: [ThemeColor; 5] = [
        ThemeColor::Blue,
        ThemeColor::Green,
        ThemeColor::Pink,
        ThemeColor::Gray,
        ThemeColor::Custom,
    ];
}

/// Every color used by the interface.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// Window background.
    pub bg: Color32,
    /// Bars (top, side).
    pub panel: Color32,
    /// Cards and thumbnails.
    pub card: Color32,
    /// Setting blocks, banners, windows.
    pub section: Color32,
    pub accent: Color32,
    /// Text drawn on the accent (buttons, badges).
    pub on_accent: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub green: Color32,
    pub orange: Color32,
    pub red: Color32,
    /// Input fields.
    pub field: Color32,
    /// Buttons at rest / hovered.
    pub button: Color32,
    pub button_hover: Color32,
    /// Corner radius of cards and blocks.
    pub radius: u8,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub fn palette(color: ThemeColor, dark: bool, custom: Color32) -> Palette {
    // State colors shared by every theme.
    let (green, orange, red) = if dark {
        (rgb(60, 200, 120), rgb(255, 170, 60), rgb(255, 120, 110))
    } else {
        (rgb(22, 150, 80), rgb(205, 110, 0), rgb(205, 50, 45))
    };
    let base_dark = |bg, panel, card, section, accent, button, button_hover| Palette {
        dark: true,
        bg,
        panel,
        card,
        section,
        accent,
        on_accent: Color32::WHITE,
        text: rgb(230, 233, 240),
        muted: rgb(140, 147, 163),
        green,
        orange,
        red,
        field: rgb(12, 14, 19),
        button,
        button_hover,
        radius: 10,
    };
    let base_light = |bg, panel, card, section, accent, button, button_hover| Palette {
        dark: false,
        bg,
        panel,
        card,
        section,
        accent,
        on_accent: Color32::WHITE,
        text: rgb(24, 27, 34),
        muted: rgb(98, 105, 120),
        green,
        orange,
        red,
        field: Color32::WHITE,
        button,
        button_hover,
        radius: 10,
    };

    match (color, dark) {
        (ThemeColor::Blue, true) => base_dark(
            rgb(16, 18, 24),
            rgb(22, 25, 33),
            rgb(32, 36, 47),
            rgb(26, 29, 38),
            rgb(88, 166, 255),
            rgb(36, 40, 52),
            rgb(46, 52, 68),
        ),
        (ThemeColor::Blue, false) => base_light(
            rgb(243, 246, 251),
            rgb(231, 236, 245),
            rgb(216, 224, 237),
            rgb(255, 255, 255),
            rgb(30, 110, 230),
            rgb(222, 229, 241),
            rgb(208, 218, 235),
        ),
        (ThemeColor::Green, true) => Palette {
            // Light green: dark text on the accent to stay readable.
            on_accent: rgb(8, 28, 18),
            ..base_dark(
                rgb(13, 20, 17),
                rgb(18, 27, 23),
                rgb(27, 40, 34),
                rgb(22, 33, 28),
                rgb(62, 207, 142),
                rgb(30, 45, 38),
                rgb(38, 58, 48),
            )
        },
        (ThemeColor::Green, false) => base_light(
            rgb(242, 248, 245),
            rgb(228, 240, 233),
            rgb(210, 229, 218),
            rgb(255, 255, 255),
            rgb(18, 145, 88),
            rgb(219, 235, 226),
            rgb(204, 226, 213),
        ),
        (ThemeColor::Pink, true) => base_dark(
            rgb(21, 14, 19),
            rgb(29, 19, 26),
            rgb(44, 29, 39),
            rgb(35, 23, 31),
            rgb(255, 105, 180),
            rgb(48, 32, 43),
            rgb(62, 40, 55),
        ),
        (ThemeColor::Pink, false) => base_light(
            rgb(251, 243, 247),
            rgb(244, 229, 238),
            rgb(235, 212, 226),
            rgb(255, 255, 255),
            rgb(210, 45, 125),
            rgb(240, 222, 233),
            rgb(232, 206, 222),
        ),
        (ThemeColor::Gray, true) => {
            let mut p = base_dark(
                rgb(17, 17, 17),
                rgb(25, 25, 25),
                rgb(38, 38, 38),
                rgb(30, 30, 30),
                rgb(185, 185, 185),
                rgb(40, 40, 40),
                rgb(54, 54, 54),
            );
            p.on_accent = rgb(17, 17, 17);
            p.muted = rgb(140, 140, 140);
            p.text = rgb(232, 232, 232);
            p
        }
        (ThemeColor::Gray, false) => {
            let mut p = base_light(
                rgb(245, 245, 245),
                rgb(234, 234, 234),
                rgb(220, 220, 220),
                rgb(255, 255, 255),
                rgb(80, 80, 80),
                rgb(226, 226, 226),
                rgb(212, 212, 212),
            );
            p.muted = rgb(105, 105, 105);
            p
        }
        (ThemeColor::Custom, dark) => generated(custom, dark),
    }
}

/// Relative luminance (WCAG).
pub fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

/// Contrast ratio (WCAG) between two colors.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Blends `a` toward `b` (t = 0 gives a, t = 1 gives b).
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// A complete palette built from a single color: backgrounds are neutral grays
/// lightly tinted, and the accent is adjusted to stay readable.
pub fn generated(color: Color32, dark: bool) -> Palette {
    let (green, orange, red) = if dark {
        (rgb(60, 200, 120), rgb(255, 170, 60), rgb(255, 120, 110))
    } else {
        (rgb(22, 150, 80), rgb(205, 110, 0), rgb(205, 50, 45))
    };
    if dark {
        let bg = mix(rgb(15, 16, 19), color, 0.06);
        // Accent light enough to stand out on the dark background.
        let mut accent = color;
        while contrast(accent, bg) < 4.0 && luminance(accent) < 0.95 {
            accent = mix(accent, Color32::WHITE, 0.08);
        }
        Palette {
            dark: true,
            bg,
            panel: mix(rgb(21, 22, 26), color, 0.08),
            card: mix(rgb(33, 35, 41), color, 0.12),
            section: mix(rgb(26, 27, 32), color, 0.09),
            accent,
            on_accent: if contrast(Color32::WHITE, accent) >= 3.0 {
                Color32::WHITE
            } else {
                rgb(14, 15, 18)
            },
            text: rgb(232, 234, 238),
            muted: rgb(146, 151, 162),
            green,
            orange,
            red,
            field: mix(rgb(11, 12, 15), color, 0.04),
            button: mix(rgb(38, 40, 47), color, 0.12),
            button_hover: mix(rgb(50, 53, 62), color, 0.18),
            radius: 10,
        }
    } else {
        // Accent dark enough to stand out on white.
        let mut accent = color;
        while contrast(accent, Color32::WHITE) < 3.5 && luminance(accent) > 0.02 {
            accent = mix(accent, Color32::BLACK, 0.08);
        }
        Palette {
            dark: false,
            bg: mix(rgb(245, 245, 247), color, 0.04),
            panel: mix(rgb(234, 235, 238), color, 0.07),
            card: mix(rgb(219, 221, 226), color, 0.10),
            section: Color32::WHITE,
            accent,
            on_accent: if contrast(Color32::WHITE, accent) >= 3.0 {
                Color32::WHITE
            } else {
                rgb(14, 15, 18)
            },
            text: rgb(24, 26, 32),
            muted: rgb(96, 101, 114),
            green,
            orange,
            red,
            field: Color32::WHITE,
            button: mix(rgb(226, 227, 231), color, 0.10),
            button_hover: mix(rgb(212, 214, 220), color, 0.16),
            radius: 10,
        }
    }
}

static CURRENT: RwLock<Option<Palette>> = RwLock::new(None);

/// The accent as RGB, for the tray and window icons (system mode counts as dark).
pub fn accent_rgb(color: ThemeColor, mode: ThemeMode, custom: Color32) -> [u8; 3] {
    let accent = palette(color, mode != ThemeMode::Light, custom).accent;
    [accent.r(), accent.g(), accent.b()]
}

/// The active palette.
pub fn p() -> Palette {
    CURRENT
        .read()
        .ok()
        .and_then(|g| *g)
        .unwrap_or_else(|| palette(ThemeColor::Gray, true, Color32::GRAY))
}

/// The "System" mode resolved to light or dark.
pub fn resolve_dark(ctx: &egui::Context, mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => ctx.system_theme().is_none_or(|t| t == egui::Theme::Dark),
    }
}

/// Applies the theme to egui (widget colors, windows, menus).
pub fn apply(ctx: &egui::Context, color: ThemeColor, dark: bool, custom: Color32) {
    let pal = palette(color, dark, custom);
    if let Ok(mut g) = CURRENT.write() {
        *g = Some(pal);
    }

    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let r = CornerRadius::same(pal.radius.min(8));
    v.panel_fill = pal.panel;
    v.window_fill = pal.section;
    v.faint_bg_color = pal.card;
    v.extreme_bg_color = pal.field;
    v.window_corner_radius = CornerRadius::same(pal.radius.saturating_add(2));
    v.menu_corner_radius = r;
    v.window_stroke = Stroke::new(1.0_f32, pal.card);
    v.selection.bg_fill = pal.accent.gamma_multiply(if dark { 0.55 } else { 0.35 });
    v.selection.stroke = Stroke::new(1.0_f32, pal.accent);
    v.hyperlink_color = pal.accent;
    v.override_text_color = Some(pal.text);

    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.bg_fill = pal.section;
    v.widgets.noninteractive.weak_bg_fill = pal.section;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.card);
    v.widgets.inactive.weak_bg_fill = pal.button;
    v.widgets.inactive.bg_fill = pal.button;
    v.widgets.hovered.weak_bg_fill = pal.button_hover;
    v.widgets.hovered.bg_fill = pal.button_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.6));
    v.widgets.active.weak_bg_fill = pal.accent.gamma_multiply(0.8);
    v.widgets.active.bg_fill = pal.accent;
    v.widgets.open.weak_bg_fill = pal.button_hover;

    let theme = if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);
    ctx.set_visuals_of(theme, v);
    ctx.style_mut(|s| {
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(p: &Palette, name: &str) {
        for bg in [p.bg, p.panel, p.section, p.card] {
            assert!(contrast(p.text, bg) >= 4.5, "{name}: text");
            assert!(contrast(p.muted, bg) >= 3.0, "{name}: secondary text");
        }
        assert!(
            contrast(p.on_accent, p.accent) >= 2.5,
            "{name}: text on accent"
        );
        assert!(contrast(p.accent, p.bg) >= 2.0, "{name}: visible accent");
    }

    /// Text stays readable on every background in every theme (WCAG AA).
    #[test]
    fn contrast_is_sufficient() {
        for c in ThemeColor::ALL {
            for dark in [true, false] {
                check(
                    &palette(c, dark, rgb(138, 99, 255)),
                    &format!("{c:?} dark={dark}"),
                );
            }
        }
    }

    /// Even an extreme custom color leaves the interface readable.
    #[test]
    fn custom_colors_stay_readable() {
        let mut seed = 12345u32;
        let mut next = || {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            (seed >> 16) as u8
        };
        let mut couleurs = vec![
            Color32::BLACK,
            Color32::WHITE,
            rgb(255, 255, 0),
            rgb(0, 0, 255),
        ];
        for _ in 0..200 {
            couleurs.push(rgb(next(), next(), next()));
        }
        for c in couleurs {
            for dark in [true, false] {
                check(&generated(c, dark), &format!("{c:?} dark={dark}"));
            }
        }
    }
}
