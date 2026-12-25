//! Sound handling and playback limits shared by the host and guests.

/// Maximum new sound requests offered to sound handlers in one audio frame.
pub const MAX_HANDLED_SOUNDS: usize = 256;
/// Guest fuel shared by all sound handlers in one audio frame.
pub const TOTAL_SOUND_HANDLER_FUEL: u64 = 400_000;
/// Bytes in a sound definition name for playback or filtering.
pub const MAX_SOUND_NAME_BYTES: usize = 128;

/// Playback attempts per mod per frame, including rejected calls.
pub const MAX_SOUNDS_PER_FRAME: usize = 4;
/// Playback requests admitted across all mods per audio frame.
pub const TOTAL_SOUNDS_PER_FRAME: usize = 16;
pub const MAX_PLAYED_SOUND_VOLUME: f32 = 1.0;
pub const MIN_PLAYED_SOUND_PITCH: f32 = 0.5;
pub const MAX_PLAYED_SOUND_PITCH: f32 = 2.0;
