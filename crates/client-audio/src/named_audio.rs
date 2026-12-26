//! The sound output that the audio engine, capture and server media mix into.

mod backend;
#[cfg(target_arch = "wasm32")]
pub use backend::BrowserAudio;
pub use backend::{AudioDevice, CAPTURE_CHANNELS, CaptureMixer};
