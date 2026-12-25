//! Mod decisions on received chat, before the UI keeps a row.

use client_ui::ui_runtime::event_apply::ChatDecision;
use mod_host::{ChatLineKind, ChatMessageContext};
use ui::ChatMessageKind;

use super::ModRuntime;

impl ModRuntime {
    /// Returns a filter only if a granted handler can run in this frame.
    pub(crate) fn chat_message_handler(
        &mut self,
    ) -> Option<impl FnMut(ChatMessageKind, Option<&str>, &str) -> ChatDecision + '_> {
        if self.suspended || !self.hosts.has_chat_message_handlers() {
            return None;
        }
        Some(move |kind, source: Option<&str>, text: &str| {
            if !ChatMessageContext::accepts(source, text) {
                return ChatDecision::Keep;
            }
            let handled = self.hosts.handle_chat_message(ChatMessageContext {
                kind: match kind {
                    ChatMessageKind::Chat => ChatLineKind::Chat,
                    ChatMessageKind::System => ChatLineKind::System,
                    ChatMessageKind::Whisper => ChatLineKind::Whisper,
                    ChatMessageKind::Announcement => ChatLineKind::Announcement,
                    ChatMessageKind::Translation => ChatLineKind::Translation,
                },
                source: source.map(str::to_owned),
                text: text.to_owned(),
                cancelled: false,
            });
            if handled.cancelled {
                ChatDecision::Cancel
            } else {
                ChatDecision::Replace(handled.text)
            }
        })
    }
}
