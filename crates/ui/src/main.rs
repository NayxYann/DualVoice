// Keep the console window hidden in release builds on Windows.
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

fn main() {
    println!("{} {}", dualvoice_core::APP_NAME, env!("CARGO_PKG_VERSION"));
}
