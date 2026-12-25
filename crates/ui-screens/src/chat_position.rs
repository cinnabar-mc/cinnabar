//! The chat placement and input preferences the built-in pack reads as context flags.

use json_ui::Context;

use launcher::menu::settings_options::chat::{CHAT_INPUTS, CHAT_POSITIONS};

/// `context` with the chat at the top or bottom of the screen.
pub fn placed(context: Context, top: bool) -> Context {
    context.with_flag(CHAT_POSITIONS[1].name, top)
}

/// `context` with the open chat drawn as vanilla Bedrock's full chat screen rather than Java's
/// input line.
pub fn with_input(context: Context, bedrock: bool) -> Context {
    context.with_flag(CHAT_INPUTS[1].name, bedrock)
}
