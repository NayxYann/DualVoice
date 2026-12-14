//! The application icon, drawn in code so it can follow the accent color.

/// An RGBA image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icon {
    /// Width and height in pixels.
    pub size: u32,
    /// `size * size * 4` bytes, RGBA, row by row.
    pub rgba: Vec<u8>,
}

impl Icon {
    /// A rounded badge of `accent` color holding a white microphone. When
    /// `muted`, a red slash crosses it.
    pub fn microphone(size: u32, accent: [u8; 3], muted: bool) -> Self {
        let n = size as f32;
        let mut rgba = Vec::with_capacity((size * size * 4) as usize);
        for y in 0..size {
            for x in 0..size {
                // Coordinates in [-1, 1].
                let px = (x as f32 + 0.5) / n * 2.0 - 1.0;
                let py = (y as f32 + 0.5) / n * 2.0 - 1.0;
                let mut color = [0.0f32; 4];
                let badge = coverage(sdf_round_box(px, py, 0.92, 0.32), n);
                blend(
                    &mut color,
                    [accent[0] as f32, accent[1] as f32, accent[2] as f32],
                    badge,
                );
                // Microphone capsule.
                let capsule = coverage(sdf_capsule(px, py, 0.0, -0.42, 0.0, -0.02, 0.2), n);
                // Holder: a U shape around the lower half of the capsule.
                let ring = {
                    let distance = ((px * px) + ((py + 0.02) * (py + 0.02))).sqrt();
                    let arc = (distance - 0.36).abs() - 0.045;
                    let below = if py + 0.02 > 0.0 { arc } else { f32::MAX };
                    coverage(below, n)
                };
                let stem = coverage(sdf_capsule(px, py, 0.0, 0.34, 0.0, 0.6, 0.045), n);
                let base = coverage(sdf_capsule(px, py, -0.2, 0.62, 0.2, 0.62, 0.045), n);
                for part in [capsule, ring, stem, base] {
                    blend(&mut color, [255.0, 255.0, 255.0], part * badge);
                }
                if muted {
                    let slash = coverage(sdf_capsule(px, py, -0.6, -0.6, 0.6, 0.6, 0.075), n);
                    blend(&mut color, [225.0, 40.0, 40.0], slash * badge);
                }
                rgba.extend_from_slice(&[
                    color[0] as u8,
                    color[1] as u8,
                    color[2] as u8,
                    (color[3] * 255.0) as u8,
                ]);
            }
        }
        Self { size, rgba }
    }

    /// The same pixels as ARGB32 bytes (network order), as the Linux tray wants.
    pub fn argb(&self) -> Vec<u8> {
        self.rgba
            .chunks_exact(4)
            .flat_map(|p| match *p {
                [r, g, b, a] => [a, r, g, b],
                _ => [0; 4],
            })
            .collect()
    }
}

fn blend(color: &mut [f32; 4], source: [f32; 3], alpha: f32) {
    let out_alpha = alpha + color[3] * (1.0 - alpha);
    if out_alpha <= 0.0 {
        return;
    }
    let backdrop = color[3];
    for (channel, value) in color.iter_mut().take(3).zip(source) {
        *channel = (value * alpha + *channel * backdrop * (1.0 - alpha)) / out_alpha;
    }
    color[3] = out_alpha;
}

/// Anti-aliased coverage from a signed distance in `[-1, 1]` space.
fn coverage(distance: f32, size: f32) -> f32 {
    let pixel = 2.0 / size;
    (0.5 - distance / pixel).clamp(0.0, 1.0)
}

fn sdf_round_box(x: f32, y: f32, half: f32, radius: f32) -> f32 {
    let qx = x.abs() - half + radius;
    let qy = y.abs() - half + radius;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

fn sdf_capsule(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32, radius: f32) -> f32 {
    let (pax, pay) = (x - ax, y - ay);
    let (bax, bay) = (bx - ax, by - ay);
    let length = (bax * bax + bay * bay).max(1e-9);
    let h = ((pax * bax + pay * bay) / length).clamp(0.0, 1.0);
    let (dx, dy) = (pax - bax * h, pay - bay * h);
    (dx * dx + dy * dy).sqrt() - radius
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(icon: &Icon, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * icon.size + x) * 4) as usize;
        [
            icon.rgba[at],
            icon.rgba[at + 1],
            icon.rgba[at + 2],
            icon.rgba[at + 3],
        ]
    }

    #[test]
    fn the_badge_uses_the_accent_color_and_has_transparent_corners() {
        let icon = Icon::microphone(32, [10, 120, 240], false);
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        assert_eq!(pixel(&icon, 0, 0)[3], 0, "corner is transparent");
        let edge = pixel(&icon, 3, 16);
        assert_eq!(edge[3], 255);
        assert!(edge[2] > edge[0], "blue accent: {edge:?}");
    }

    #[test]
    fn the_microphone_is_white_in_the_middle() {
        let icon = Icon::microphone(64, [10, 120, 240], false);
        assert_eq!(pixel(&icon, 32, 20), [255, 255, 255, 255]);
    }

    #[test]
    fn muted_adds_a_red_slash() {
        let on = Icon::microphone(64, [10, 120, 240], false);
        let off = Icon::microphone(64, [10, 120, 240], true);
        assert_ne!(on, off);
        let red = off
            .rgba
            .chunks_exact(4)
            .filter(|p| p[0] > 200 && p[1] < 80 && p[2] < 80 && p[3] > 200)
            .count();
        assert!(red > 20, "{red} red pixels");
    }

    #[test]
    fn argb_reorders_channels() {
        let icon = Icon {
            size: 1,
            rgba: vec![1, 2, 3, 4],
        };
        assert_eq!(icon.argb(), vec![4, 1, 2, 3]);
    }
}
