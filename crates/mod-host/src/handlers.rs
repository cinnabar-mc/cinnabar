//! Granted, import-free event handlers.
use crate::{InboundContext, InboundHolding, ModHost, SoundContext, TeleportContext};
impl ModHost {
    /// Whether this running component may cancel sound playback requests.
    pub fn has_sound_handler(&self) -> bool {
        self.instance.has_sound_handler()
    }
    /// Whether this running component may replace local-player MovePlayer rotations.
    pub fn has_teleport_handler(&self) -> bool {
        self.instance.has_teleport_handler()
    }
    /// The sound after this handler; failures leave the incoming context to the caller.
    pub fn handle_sound(&mut self, ctx: SoundContext) -> anyhow::Result<SoundContext> {
        self.instance.handle_sound(ctx)
    }
    /// The move after this handler; failures leave the incoming context to the caller.
    pub fn handle_teleport(&mut self, ctx: TeleportContext) -> anyhow::Result<TeleportContext> {
        self.instance.handle_teleport(ctx)
    }
    /// How long this component may hold server events, while it handles them.
    pub fn inbound_holding(&self) -> Option<InboundHolding> {
        self.instance.inbound_holding()
    }
    /// The event after this handler, with its own clock; failures hold nothing.
    pub fn handle_inbound(&mut self, ctx: InboundContext) -> anyhow::Result<InboundContext> {
        self.instance.handle_inbound(ctx)
    }
    /// Consumes a committed request to release every held event.
    pub fn take_inbound_release(&mut self) -> bool {
        self.instance.take_inbound_release()
    }
    /// Reports how many events this component now holds.
    pub fn observe_inbound_held(&mut self, held: u32) {
        self.instance.observe_inbound_held(held);
    }
}
