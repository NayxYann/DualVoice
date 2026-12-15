//! Operating-system integration: files, single instance, autostart, tray icon.
//!
//! Everything the application needs from Windows or Linux behind one API, so
//! the interface code is identical on both.

// Only the Windows message loop in `tray` uses unsafe code.
#![deny(unsafe_code)]

pub mod autostart;
pub mod icon;
pub mod paths;
pub mod single;
pub mod store;
pub mod tray;
pub mod window;

pub use icon::Icon;
pub use single::{Instance, SingleInstance};
pub use tray::{Tray, TrayEvent, TrayLabels, TrayState};
pub use window::NativeWindow;
