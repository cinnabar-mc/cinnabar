//! Mod decisions on received chat, before the UI keeps a row.

use client_ui::ui_runtime::event_apply::{ChatDecision, ChatSender};
use mod_host::{ChatLineKind, ChatMessageContext};
use ui::ChatMessageKind;

use super::ModRuntime;

impl ModRuntime {
    /// Returns a filter only if a granted handler can run in this frame.
    pub(crate) fn chat_message_handler(
        &mut self,
    ) -> Option<
        impl FnMut(ChatMessageKind, Option<&str>, Option<&ChatSender>, &str) -> ChatDecision + '_,
    > {
        if self.suspended || !self.hosts.has_chat_message_handlers() {
            return None;
        }
        Some(
            move |kind, source: Option<&str>, sender: Option<&ChatSender>, text: &str| {
                let context = ChatMessageContext {
                    kind: match kind {
                        ChatMessageKind::Chat => ChatLineKind::Chat,
                        ChatMessageKind::System => ChatLineKind::System,
                        ChatMessageKind::Whisper => ChatLineKind::Whisper,
                        ChatMessageKind::Announcement => ChatLineKind::Announcement,
                        ChatMessageKind::Translation => ChatLineKind::Translation,
                    },
                    source: source.map(str::to_owned),
                    sender: sender.map(|sender| mod_host::ChatSender {
                        name: sender.name.to_string(),
                        head: sender.head.as_ref().map(|head| head.to_string()),
                    }),
                    text: text.to_owned(),
                    cancelled: false,
                };
                if !ChatMessageContext::accepts(&context) {
                    return ChatDecision::Keep;
                }
                let handled = self.hosts.handle_chat_message(context);
                if handled.cancelled {
                    ChatDecision::Cancel
                } else {
                    ChatDecision::Replace(handled.text)
                }
            },
        )
    }
}
