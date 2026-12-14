//! DualVoice networking: LAN discovery and the call runtime.
//!
//! Sockets and threads live here; the protocol itself is in `dualvoice-core`
//! and the sound in `dualvoice-audio`.

#![forbid(unsafe_code)]

pub mod discovery;
pub mod runtime;

pub use discovery::{PeerInfo, PeerTable};
pub use runtime::{Audio, AudioBackend, Command, Runtime, RuntimeConfig, SoundCards, UiEvent};
