//! DualVoice core: everything that does not need a window or a sound card.
//!
//! This crate is tested headlessly on every platform in CI. It must never
//! panic on untrusted network input.
#![forbid(unsafe_code)]

mod hex;
pub mod identity;
pub mod jitter;
pub mod link;
pub mod replay;
pub mod session;
pub mod startup;
pub mod trust;
pub mod wire;

/// Product name shown in the UI and used in file and directory names.
pub const APP_NAME: &str = "DualVoice";

/// UDP port used for LAN discovery announcements.
pub const DISCOVERY_PORT: u16 = 39471;
/// UDP port used for voice traffic.
pub const AUDIO_PORT: u16 = 39472;

/// Internal audio sample rate in Hz.
pub const SAMPLE_RATE: u32 = 48_000;
/// Samples per 10 ms mono frame at [`SAMPLE_RATE`].
pub const FRAME_SAMPLES: usize = 480;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_ten_milliseconds() {
        assert_eq!(FRAME_SAMPLES as u32 * 1000 / SAMPLE_RATE, 10);
    }
}
