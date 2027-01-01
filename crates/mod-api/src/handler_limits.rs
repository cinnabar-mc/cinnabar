//! Event-handler limits shared by native and guest code.

/// Guest fuel for one event-handler call; a handler is skipped when its event family's
/// remaining shared allowance is smaller.
pub const HANDLER_CALL_FUEL: u64 = 50_000;
/// Most bytes one handler's returned context may hold. Copying it costs the guest no fuel.
pub const MAX_HANDLER_RESULT_BYTES: usize = 4 * 1024;
/// Guest fuel shared by all teleport handlers in one frame.
pub const TOTAL_TELEPORT_HANDLER_FUEL: u64 = 400_000;
/// Guest fuel shared by all chat-send handlers for one submitted line.
pub const TOTAL_CHAT_SEND_HANDLER_FUEL: u64 = 400_000;
/// Most UTF-8 bytes in each of a received chat row's sender and text, and in replacement text.
pub const MAX_CHAT_MESSAGE_BYTES: usize = 8 * 1024;
/// Guest fuel for one chat-message handler call: enough for one simple scan of the longest text,
/// but not of an equally long sender too.
pub const CHAT_MESSAGE_HANDLER_CALL_FUEL: u64 = 200_000;
/// Most bytes one chat-message handler's returned context may hold: the largest source, sender
/// name and head, and text, even re-encoded as UTF-16.
pub const MAX_CHAT_MESSAGE_RESULT_BYTES: usize = 2 * (4 * MAX_CHAT_MESSAGE_BYTES);
/// Guest fuel shared by all chat-message handlers in one frame.
pub const TOTAL_CHAT_MESSAGE_HANDLER_FUEL: u64 = 4 * CHAT_MESSAGE_HANDLER_CALL_FUEL;
