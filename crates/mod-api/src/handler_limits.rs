//! Limits of the action filter and the optional event handlers.

/// Maximum new sound requests offered to sound handlers in one audio frame.
pub const MAX_HANDLED_SOUNDS: usize = 256;
/// Guest fuel shared by all sound handlers in one audio frame.
pub const TOTAL_SOUND_HANDLER_FUEL: u64 = 400_000;
/// Maximum bytes in one handled sound definition name.
pub const MAX_SOUND_NAME_BYTES: usize = 128;
/// Guest fuel shared by all teleport handlers in one frame.
pub const TOTAL_TELEPORT_HANDLER_FUEL: u64 = 400_000;
/// Guest fuel shared by all inbound handlers in one frame. Events it cannot cover stay queued.
pub const TOTAL_INBOUND_HANDLER_FUEL: u64 = 2_000_000;
/// Maximum time one mod may hold a server event back.
pub const MAX_INBOUND_HOLD_MS: u32 = 10_000;
/// Maximum server events held back at once; one more releases them all.
pub const MAX_HELD_INBOUND_EVENTS: usize = 8_192;
/// Guest fuel for one synchronous action-filter call, independent of frame callbacks.
pub const ACTION_FILTER_FUEL: u64 = 200_000;
/// Guest fuel for one event-handler call; a handler is skipped when its event family's
/// remaining shared allowance is smaller.
pub const HANDLER_CALL_FUEL: u64 = 50_000;
