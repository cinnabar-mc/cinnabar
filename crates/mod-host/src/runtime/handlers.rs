//! Import-free event handlers: each call receives a context and returns it changed.
use super::*;
use crate::{ChatMessageContext, ChatSendContext, SoundContext, TeleportContext, TeleportRotation};

/// What one handler call may spend.
struct CallLimits {
    fuel: u64,
    /// Bytes the host copies from the returned context, which costs the guest no fuel.
    result_bytes: usize,
}

/// Limits of events whose contexts are small.
const EVENT_LIMITS: CallLimits = CallLimits {
    fuel: mod_api::HANDLER_CALL_FUEL,
    result_bytes: mod_api::MAX_HANDLER_RESULT_BYTES,
};
/// The server chooses how long a received row is, so a mod must afford the largest one offered.
const CHAT_MESSAGE_LIMITS: CallLimits = CallLimits {
    fuel: mod_api::CHAT_MESSAGE_HANDLER_CALL_FUEL,
    result_bytes: mod_api::MAX_CHAT_MESSAGE_RESULT_BYTES,
};

// A context returned unchanged always fits, even re-encoded as UTF-16.
const _: () = assert!(
    mod_api::MAX_HANDLER_RESULT_BYTES >= 2 * ui::MAX_CHAT_INPUT_BYTES
        && mod_api::MAX_HANDLER_RESULT_BYTES >= 2 * mod_api::MAX_SOUND_NAME_BYTES
        && mod_api::MAX_CHAT_MESSAGE_RESULT_BYTES >= 2 * 4 * mod_api::MAX_CHAT_MESSAGE_BYTES
);

impl Instance {
    /// Only running, audio-authorized components exporting `handle-sound` receive sounds.
    pub(crate) fn has_sound_handler(&self) -> bool {
        self.status == InstanceStatus::Running
            && self.store.data().grants.audio
            && self.exports.has_sound_handler()
    }

    /// Only running, camera-authorized components exporting `handle-teleport` receive moves.
    pub(crate) fn has_teleport_handler(&self) -> bool {
        self.status == InstanceStatus::Running
            && self.store.data().grants.camera
            && self.exports.has_teleport_handler()
    }

    /// Only running, chat-authorized components exporting `handle-chat-send` receive lines.
    pub(crate) fn has_chat_send_handler(&self) -> bool {
        self.status == InstanceStatus::Running
            && self.store.data().grants.chat
            && self.exports.has_chat_send_handler()
    }

    /// Only running, chat-authorized components exporting `handle-chat-message` receive rows.
    pub(crate) fn has_chat_message_handler(&self) -> bool {
        self.status == InstanceStatus::Running
            && self.store.data().grants.chat
            && self.exports.has_chat_message_handler()
    }

    /// Returns the incoming sound with only `cancelled` taken from the handler; once
    /// cancelled, a sound stays cancelled.
    pub(crate) fn handle_sound(&mut self, ctx: SoundContext) -> Result<SoundContext> {
        self.last_fuel = 0;
        anyhow::ensure!(self.has_sound_handler(), "sound handler authority denied");
        anyhow::ensure!(
            ctx.name.len() <= mod_api::MAX_SOUND_NAME_BYTES
                && ctx
                    .position
                    .as_ref()
                    .is_none_or(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite()),
            "invalid sound context"
        );
        let returned = self.run_handler(EVENT_LIMITS, |exports, store| {
            exports.handle_sound(store, ctx.clone())
        })?;
        Ok(SoundContext {
            cancelled: ctx.cancelled || returned.cancelled,
            ..ctx
        })
    }

    /// Returns the incoming move with only `rotation` taken from the handler; a replacement
    /// must be finite with pitch within 90 degrees, while the incoming rotation always passes.
    pub(crate) fn handle_teleport(&mut self, ctx: TeleportContext) -> Result<TeleportContext> {
        self.last_fuel = 0;
        anyhow::ensure!(
            self.has_teleport_handler(),
            "teleport handler authority denied"
        );
        let returned = self.run_handler(EVENT_LIMITS, |exports, store| {
            exports.handle_teleport(store, ctx)
        })?;
        // The server's rotation may lie outside the replacement bounds; passing it through
        // unchanged is never the component's fault.
        if returned.rotation != ctx.rotation && !valid_rotation(&returned.rotation) {
            return Err(self.stop_handler(anyhow::anyhow!(
                "teleport rotation is not finite or its pitch exceeds 90 degrees"
            )));
        }
        Ok(TeleportContext {
            rotation: returned.rotation,
            ..ctx
        })
    }

    /// Returns the incoming line with only `cancelled` taken from the handler; once
    /// cancelled, a line stays cancelled. The component that cancels a line the player wrote
    /// may open the folder it names.
    pub(crate) fn handle_chat_send(
        &mut self,
        ctx: ChatSendContext,
        player_authored: bool,
    ) -> Result<ChatSendContext> {
        self.last_fuel = 0;
        anyhow::ensure!(
            self.has_chat_send_handler(),
            "chat-send handler authority denied"
        );
        let returned = self.run_handler(EVENT_LIMITS, |exports, store| {
            exports.handle_chat_send(store, ctx.clone())
        })?;
        if returned.cancelled && !ctx.cancelled {
            let state = self.store.data_mut();
            let commands = if player_authored {
                &state.grants.files[..]
            } else {
                &[]
            };
            state.files.name_folder(&ctx.text, commands);
        }
        Ok(ChatSendContext {
            cancelled: ctx.cancelled || returned.cancelled,
            ..ctx
        })
    }

    /// Returns the incoming row with only `text` and `cancelled` taken from the handler; once
    /// cancelled, a row stays cancelled.
    pub(crate) fn handle_chat_message(
        &mut self,
        ctx: ChatMessageContext,
    ) -> Result<ChatMessageContext> {
        self.last_fuel = 0;
        anyhow::ensure!(
            self.has_chat_message_handler(),
            "chat-message handler authority denied"
        );
        anyhow::ensure!(
            ChatMessageContext::accepts(&ctx),
            "oversized chat message context"
        );
        let returned = self.run_handler(CHAT_MESSAGE_LIMITS, |exports, store| {
            exports.handle_chat_message(store, ctx.clone())
        })?;
        if returned.text.len() > mod_api::MAX_CHAT_MESSAGE_BYTES
            || returned.sender.as_ref().is_some_and(|sender| {
                sender.name.len() > mod_api::MAX_CHAT_MESSAGE_BYTES
                    || sender
                        .head
                        .as_ref()
                        .is_some_and(|head| head.len() > mod_api::MAX_CHAT_MESSAGE_BYTES)
            })
        {
            return Err(self.stop_handler(anyhow::anyhow!(
                "chat message context exceeds {} bytes",
                mod_api::MAX_CHAT_MESSAGE_BYTES
            )));
        }
        Ok(ChatMessageContext {
            text: returned.text,
            cancelled: ctx.cancelled || returned.cancelled,
            ..ctx
        })
    }

    /// Consumes the error of a handler call that stopped this component.
    pub(crate) fn take_handler_error(&mut self) -> Option<String> {
        self.handler_error.take()
    }

    /// Quarantines the component and keeps the reason for the next frame, since handlers run
    /// between frames.
    fn stop_handler(&mut self, error: anyhow::Error) -> anyhow::Error {
        self.quarantine();
        self.handler_error = Some(format!("{error:#}"));
        error
    }

    /// Runs one handler call within its limits, refusing host imports; a trap or an oversized
    /// result quarantines the component.
    fn run_handler<R>(
        &mut self,
        CallLimits { fuel, result_bytes }: CallLimits,
        call: impl FnOnce(&exports::Exports, &mut Store<State>) -> Result<R>,
    ) -> Result<R> {
        let guest = self.store.guest_mut();
        crate::execution::arm(guest, fuel, false)?;
        guest.set_hostcall_fuel(result_bytes);
        guest.call_hook(|_, hook| {
            anyhow::ensure!(
                !matches!(hook, wasmtime::CallHook::CallingHost),
                "event handlers cannot call host imports"
            );
            Ok(())
        });
        let timing = self.callback_timing();
        let result = call(&self.exports, self.store.guest_mut());
        self.charge_callback_time(timing);
        let guest = self.store.guest_mut();
        guest.call_hook(|_, _| Ok(()));
        self.last_fuel = fuel - guest.get_fuel().unwrap_or(0).min(fuel);
        result.map_err(|error| self.stop_handler(error))
    }
}

/// A finite Bedrock rotation whose pitch stays within straight up and straight down.
fn valid_rotation(rotation: &TeleportRotation) -> bool {
    rotation.yaw.is_finite() && rotation.pitch.is_finite() && rotation.pitch.abs() <= 90.0
}

impl cinnabar::extension::sound_handling::Host for State {}
impl cinnabar::extension::teleport_handling::Host for State {}
impl cinnabar::extension::chat_handling::Host for State {}
