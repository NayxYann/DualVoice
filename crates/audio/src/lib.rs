//! Audio for DualVoice: devices, capture, playback, Opus and noise suppression.
//!
//! [`chain`] holds the processing, which has no device dependency and is fully
//! tested; [`engine`] connects it to the sound cards through `cpal`.

#![forbid(unsafe_code)]

pub mod chain;
pub mod codec;
pub mod denoise;
pub mod devices;
pub mod engine;
pub mod resample;

pub use chain::{Controls, EncodedFrame, MAX_VOLUME_PERCENT};
pub use devices::{DeviceInfo, list_inputs, list_outputs};
pub use engine::{AudioEvent, Engine, EngineError};
