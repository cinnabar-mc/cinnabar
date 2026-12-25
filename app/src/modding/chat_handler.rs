//! Offers incoming received chat rows to granted chat handlers before display.

use std::sync::Arc;

use client_extensions::modding::multi::ModHosts;
use client_ui::ui_runtime::ChatRowIntercept;
use mod_host::{ChatLineKind, ChatMessageContext};
use ui::{ChatMessage, ChatMessageKind};

/// The interception the committed-UI drain installs while chat handlers run; rows larger than
/// `MAX_CHAT_MESSAGE_BYTES` pass through unhandled.
pub(crate) fn intercept(hosts: &mut ModHosts) -> Box<ChatRowIntercept<'_>> {
    Box::new(move |row| intercept_row(hosts, row))
}

/// Runs the handler chain on one retained row; `false` suppresses it.
fn intercept_row(hosts: &mut ModHosts, row: &mut ChatMessage) -> bool {
    if row.message.len() > mod_api::MAX_CHAT_MESSAGE_BYTES {
        return true;
    }
    let ctx = ChatMessageContext {
        kind: match row.kind {
            ChatMessageKind::Chat => ChatLineKind::Chat,
            ChatMessageKind::System => ChatLineKind::System,
            ChatMessageKind::Whisper => ChatLineKind::Whisper,
            ChatMessageKind::Announcement => ChatLineKind::Announcement,
            ChatMessageKind::Translation => ChatLineKind::Translation,
        },
        source: row.source.as_ref().map(|source| source.to_string()),
        text: row.message.to_string(),
        suppressed: false,
    };
    let handled = hosts.handle_chat_message(ctx);
    if handled.suppressed {
        return false;
    }
    if handled.text != row.message.as_ref() {
        row.message = Arc::from(handled.text);
    }
    true
}
