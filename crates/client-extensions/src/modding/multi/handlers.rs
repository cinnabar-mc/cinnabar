//! Event handlers of every loaded mod: sounds, teleports, and sent and received chat.

use super::ModHosts;
use mod_host::ModHost;

impl ModHosts {
    /// Offers each sound to every sound handler, sound by sound within this audio frame's shared
    /// allowance, and returns whether each still plays.
    pub fn handle_sounds(&mut self, sounds: Vec<mod_host::SoundContext>) -> Vec<bool> {
        let mut fuel = mod_api::TOTAL_SOUND_HANDLER_FUEL;
        sounds
            .into_iter()
            .map(|sound| {
                let handled = run_handlers(
                    &mut self.hosts,
                    &mut fuel,
                    mod_api::HANDLER_CALL_FUEL,
                    sound,
                    ModHost::has_sound_handler,
                    ModHost::handle_sound,
                );
                !handled.cancelled
            })
            .collect()
    }

    /// Avoids constructing sound contexts when no active component handles sounds.
    pub fn has_sound_handlers(&self) -> bool {
        self.hosts.iter().any(ModHost::has_sound_handler)
    }

    /// Offers one local-player move to every teleport handler within this frame's shared
    /// allowance and returns the move to apply.
    pub fn handle_teleport(&mut self, ctx: mod_host::TeleportContext) -> mod_host::TeleportContext {
        run_handlers(
            &mut self.hosts,
            &mut self.teleport_fuel,
            mod_api::HANDLER_CALL_FUEL,
            ctx,
            ModHost::has_teleport_handler,
            ModHost::handle_teleport,
        )
    }

    /// Avoids constructing teleport contexts when no active component handles moves.
    pub fn has_teleport_handlers(&self) -> bool {
        self.hosts.iter().any(ModHost::has_teleport_handler)
    }

    /// Offers one submitted chat line to every chat-send handler within the line's own shared
    /// allowance and returns whether it is still sent. Only a line the player wrote can name an
    /// output folder.
    pub fn handle_chat_send(&mut self, text: &str, player_authored: bool) -> bool {
        let line = mod_host::ChatSendContext {
            text: text.to_owned(),
            cancelled: false,
        };
        let mut fuel = mod_api::TOTAL_CHAT_SEND_HANDLER_FUEL;
        let handled = run_handlers(
            &mut self.hosts,
            &mut fuel,
            mod_api::HANDLER_CALL_FUEL,
            line,
            ModHost::has_chat_send_handler,
            |host, line| host.handle_chat_send(line, player_authored),
        );
        !handled.cancelled
    }

    /// Avoids copying submitted lines when no active component handles them.
    pub fn has_chat_send_handlers(&self) -> bool {
        self.hosts.iter().any(ModHost::has_chat_send_handler)
    }

    /// Offers one received chat row to every chat-message handler within this frame's shared
    /// allowance and returns the row to show.
    pub fn handle_chat_message(
        &mut self,
        ctx: mod_host::ChatMessageContext,
    ) -> mod_host::ChatMessageContext {
        run_handlers(
            &mut self.hosts,
            &mut self.chat_message_fuel,
            mod_api::CHAT_MESSAGE_HANDLER_CALL_FUEL,
            ctx,
            ModHost::has_chat_message_handler,
            ModHost::handle_chat_message,
        )
    }

    /// Avoids copying received rows when no active component can handle one this frame.
    pub fn has_chat_message_handlers(&self) -> bool {
        self.chat_message_fuel >= mod_api::CHAT_MESSAGE_HANDLER_CALL_FUEL
            && self.hosts.iter().any(ModHost::has_chat_message_handler)
    }
}

/// Passes `ctx` through every host `accepts` selects, in load order, each receiving the previous
/// handler's changes. A failing handler is quarantined and leaves the context as it received it;
/// handlers are skipped once `fuel`, the event's shared allowance, cannot cover `call_fuel`, one
/// full call.
fn run_handlers<C: Clone>(
    hosts: &mut [ModHost],
    fuel: &mut u64,
    call_fuel: u64,
    mut ctx: C,
    accepts: fn(&ModHost) -> bool,
    handle: impl Fn(&mut ModHost, C) -> anyhow::Result<C>,
) -> C {
    for host in hosts {
        if *fuel < call_fuel {
            break;
        }
        if !accepts(host) {
            continue;
        }
        match handle(host, ctx.clone()) {
            Ok(handled) => ctx = handled,
            // The next frame reports a stopped component's own error.
            Err(_) if !host.is_active() => {}
            Err(error) => bevy::log::warn!("Mod event handler refused its context: {error:#}"),
        }
        *fuel = fuel.saturating_sub(host.last_fuel_used());
    }
    ctx
}
