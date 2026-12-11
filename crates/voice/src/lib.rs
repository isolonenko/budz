//! Voice engine: capture → echo cancellation / noise suppression / gain →
//! voice-activity gate → Opus, and packets → jitter buffer → decode → mix → playback.
//!
//! No networking here: the engine emits encoded packets and accepts packets
//! per peer. Everything is pure Rust (cpal, sonora, opus-pure).

mod engine;
mod jitter;
mod packet;
mod resample;

pub use engine::{Engine, EngineConfig, InputMode, Levels, PeerLevel, default_devices, devices};
pub use packet::{FRAME_MS, Packet, SAMPLE_RATE};

/// Peers are identified by their 32-byte public key.
pub type PeerId = [u8; 32];
