//! Writes the application icon as raw RGBA to standard output.
//! Usage: `cargo run -p dualvoice-platform --example icon_dump -- 256 > icon.rgba`
//! (the release assets were made with ImageMagick: `convert -size 256x256 -depth 8 rgba:icon.rgba icon.png`).

use std::io::Write;

use dualvoice_platform::Icon;

fn main() {
    let size: u32 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(256);
    let icon = Icon::microphone(size, [59, 130, 246], false);
    let _ = std::io::stdout().write_all(&icon.rgba);
}
