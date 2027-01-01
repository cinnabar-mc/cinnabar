//! Granted, import-free event handlers.
use crate::{ChatMessageContext, ChatSendContext, ModHost, SoundContext, TeleportContext};

impl ChatMessageContext {
    /// Checks every UTF-8 byte limit before copying a received line into guest storage.
    pub fn accepts(context: &ChatMessageContext) -> bool {
        context.text.len() <= mod_api::MAX_CHAT_MESSAGE_BYTES
            && context
                .source
                .as_ref()
                .is_none_or(|name| name.len() <= mod_api::MAX_CHAT_MESSAGE_BYTES)
            && context.sender.as_ref().is_none_or(|sender| {
                sender.name.len() <= mod_api::MAX_CHAT_MESSAGE_BYTES
                    && sender
                        .head
                        .as_ref()
                        .is_none_or(|head| head.len() <= mod_api::MAX_CHAT_MESSAGE_BYTES)
            })
    }
}

impl ModHost {
    /// Whether this running component may cancel sound playback requests.
    pub fn has_sound_handler(&self) -> bool {
        self.instance.has_sound_handler()
    }
    /// Whether this running component may replace local-player MovePlayer rotations.
    pub fn has_teleport_handler(&self) -> bool {
        self.instance.has_teleport_handler()
    }
    /// Whether this running component may cancel the player's submitted chat lines.
    pub fn has_chat_send_handler(&self) -> bool {
        self.instance.has_chat_send_handler()
    }
    /// Whether this running component may rewrite or cancel received chat rows.
    pub fn has_chat_message_handler(&self) -> bool {
        self.instance.has_chat_message_handler()
    }
    /// The sound after this handler; failures leave the incoming context to the caller.
    pub fn handle_sound(&mut self, ctx: SoundContext) -> anyhow::Result<SoundContext> {
        self.instance.handle_sound(ctx)
    }
    /// The move after this handler; failures leave the incoming context to the caller.
    pub fn handle_teleport(&mut self, ctx: TeleportContext) -> anyhow::Result<TeleportContext> {
        self.instance.handle_teleport(ctx)
    }
    /// The line after this handler; failures leave the incoming context to the caller. Only
    /// a line the player wrote can name an output folder.
    pub fn handle_chat_send(
        &mut self,
        ctx: ChatSendContext,
        player_authored: bool,
    ) -> anyhow::Result<ChatSendContext> {
        self.instance.handle_chat_send(ctx, player_authored)
    }
    /// The row after this handler; failures leave the incoming context to the caller.
    pub fn handle_chat_message(
        &mut self,
        ctx: ChatMessageContext,
    ) -> anyhow::Result<ChatMessageContext> {
        self.instance.handle_chat_message(ctx)
    }
    /// Consumes the error of a handler call that stopped this component since the last frame.
    pub fn take_handler_error(&mut self) -> Option<String> {
        self.instance.take_handler_error()
    }
}
