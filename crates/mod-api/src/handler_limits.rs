//! Event-handler limits shared by native and guest code.

/// Guest fuel for one event-handler call; a handler is skipped when its event family's
/// remaining shared allowance is smaller.
pub const HANDLER_CALL_FUEL: u64 = 50_000;
/// Most bytes one handler's returned context may hold. Copying it costs the guest no fuel.
pub const MAX_HANDLER_RESULT_BYTES: usize = 4 * 1024;
/// Maximum new sound requests offered to sound handlers in one audio frame.
pub const MAX_HANDLED_SOUNDS: usize = 256;
/// Guest fuel shared by all sound handlers in one audio frame.
pub const TOTAL_SOUND_HANDLER_FUEL: u64 = 400_000;
/// Maximum bytes in one handled sound definition name.
pub const MAX_SOUND_NAME_BYTES: usize = 128;
/// Guest fuel shared by all teleport handlers in one frame.
pub const TOTAL_TELEPORT_HANDLER_FUEL: u64 = 400_000;
/// Guest fuel shared by all chat-send handlers for one submitted line.
pub const TOTAL_CHAT_SEND_HANDLER_FUEL: u64 = 400_000;
