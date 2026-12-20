//! Holding server events back: the committed policy and this callback's requests.
use super::{MAX_IMPORT_WRITES, State, cinnabar};
use crate::{InboundActor, InboundHeld, InboundHolding, ObservedActor};
use anyhow::{Result, bail};

#[derive(Default)]
pub(super) struct InboundState {
    holding: Option<InboundHolding>,
    pending_holding: Option<Option<InboundHolding>>,
    release: bool,
    pending_release: bool,
    held: u32,
    actors: Vec<(u64, InboundActor)>,
    calls: u32,
}

impl InboundState {
    /// Keeps readable values for an isolated callback, with nothing staged.
    pub(super) fn transaction(&self) -> Self {
        Self {
            holding: self.holding,
            held: self.held,
            ..Self::default()
        }
    }

    /// Stages an isolated callback's requests, unless its frame has passed.
    pub(super) fn accept(&mut self, transaction: Self, current_frame: bool) {
        if current_frame {
            self.pending_holding = transaction.pending_holding;
            self.pending_release = transaction.pending_release;
        }
    }

    /// Drops uncommitted requests and renews the call allowance.
    pub(super) fn begin_callback(&mut self) {
        self.pending_holding = None;
        self.pending_release = false;
        self.calls = 0;
    }

    /// Publishes a successful frame callback's requests.
    pub(super) fn commit(&mut self) {
        if let Some(holding) = self.pending_holding.take() {
            self.holding = holding;
        }
        self.release |= std::mem::take(&mut self.pending_release);
    }

    pub(super) fn holding(&self) -> Option<InboundHolding> {
        self.holding
    }

    pub(super) fn take_release(&mut self) -> bool {
        std::mem::take(&mut self.release)
    }

    pub(super) fn observe_held(&mut self, held: u32) {
        self.held = held;
    }

    /// Keeps the facts an event context reports about its actor until the next frame.
    pub(super) fn observe_actors(&mut self, actors: &[ObservedActor]) {
        self.actors.clear();
        self.actors.extend(actors.iter().map(|observed| {
            let actor = &observed.actor;
            let (width, height) = actor.boxes.first().map_or((0., 0.), |bounds| {
                (bounds.max.0 - bounds.min.0, bounds.max.1 - bounds.min.1)
            });
            let presented = InboundActor {
                player: actor.player,
                position: actor.position,
                yaw: actor.yaw,
                hurt: actor.hurt,
                width,
                height,
            };
            (actor.runtime_id, presented)
        }));
    }

    pub(super) fn presented(&self, runtime_id: u64) -> Option<InboundActor> {
        self.actors
            .iter()
            .find(|(id, _)| *id == runtime_id)
            .map(|(_, actor)| *actor)
    }
}

impl State {
    /// Charges one inbound import and checks its grant.
    fn inbound_call(&mut self) -> Result<Result<(), String>> {
        self.inbound.calls += 1;
        if self.inbound.calls > MAX_IMPORT_WRITES {
            bail!("inbound handling import budget exhausted");
        }
        Ok(if self.grants.packet_delay {
            Ok(())
        } else {
            Err("packet delay capability denied".into())
        })
    }

    /// Milliseconds on the clock shared by `handle-inbound` and `read-held`.
    pub(super) fn inbound_elapsed_ms(&self) -> u64 {
        u64::try_from(self.events.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl cinnabar::extension::inbound_handling::Host for State {
    fn set_holding(&mut self, holding: Option<InboundHolding>) -> Result<Result<(), String>> {
        if let Err(denied) = self.inbound_call()? {
            return Ok(Err(denied));
        }
        if holding
            .is_some_and(|holding| !(1..=mod_api::MAX_INBOUND_HOLD_MS).contains(&holding.delay_ms))
        {
            return Ok(Err("inbound hold is outside the capability limit".into()));
        }
        self.inbound.pending_holding = Some(holding);
        Ok(Ok(()))
    }

    fn read_held(&mut self) -> Result<Result<InboundHeld, String>> {
        if let Err(denied) = self.inbound_call()? {
            return Ok(Err(denied));
        }
        Ok(Ok(InboundHeld {
            elapsed_ms: self.inbound_elapsed_ms(),
            held: self.inbound.held,
        }))
    }

    fn release_held(&mut self) -> Result<Result<(), String>> {
        if let Err(denied) = self.inbound_call()? {
            return Ok(Err(denied));
        }
        self.inbound.pending_release = true;
        Ok(Ok(()))
    }
}
