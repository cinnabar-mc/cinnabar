//! Item use reconciled with the server-written `UsingItem` flag.
//!
//! Vanilla's start-or-stop-using-item system runs in each movement tick and
//! compares the actor flag with the item in use: a set flag with nothing in
//! use starts the selected item, which also reports `StartUsingItem`, and a
//! clear flag stops the use without a release transaction. Between movement
//! ticks the use is untouched, so a clear and set before the next tick leave
//! it running, and a button-up or focus change in between still releases it.

use super::*;
use crate::transaction_reply::RequestedItem;

/// A server write waits for its tick, then for any earlier input that could replace it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum ServerUseState {
    #[default]
    Idle,
    Start,
    Stop,
    /// The movement tick reached this stop; it applies once no real or queued release can
    /// end the use first, so it is never dropped while the use runs.
    StopAfterInput,
}

/// Releases yet to take their turn.
#[derive(Debug, Default, Clone)]
pub(super) struct WaitingReleases {
    /// A queued, unresolved button sequence could release the current use.
    pub(super) button: bool,
    /// Received server releases by packet sequence, and the hand each owes a transaction for.
    pub(super) server: std::collections::BTreeMap<u64, Option<protocol::ItemUseHand>>,
}

/// An owned release is observed once, then keeps its captured facts through admission retries.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReleaseState {
    #[default]
    Idle,
    Observed,
    Captured(u64),
}

impl ReleaseState {
    /// A retry uses the original button-up tick to evaluate the draw threshold.
    pub(super) const fn tick(self, now: u64) -> u64 {
        if let Self::Captured(tick) = self {
            tick
        } else {
            now
        }
    }

    /// Whether release facts were already captured and no longer compare the live stack count.
    pub(super) const fn is_captured(self) -> bool {
        matches!(self, Self::Captured(_))
    }
}

impl ItemUseRuntime {
    /// Notes real button ownership and retains an owned button-up until release admission.
    pub fn observe_use_button(&mut self, held: bool) {
        self.button_held = held;
        if let Some(active) = self.active.as_mut() {
            if active.button_owned && !held && self.release == ReleaseState::Idle {
                self.release = ReleaseState::Observed;
            }
            active.button_owned |= held;
        }
    }

    /// Observes one unordered snapshot once; a complete tap owns a use before button-up.
    /// Final held input stays held when another physical binding was released.
    pub fn observe_unordered_use_input(
        &mut self,
        authority: semantic_input::identity::InputAuthorityGeneration,
        frame: semantic_input::identity::InputSequence,
        phase: semantic_input::ActionPhase,
    ) {
        if self.unordered_button_frame == Some((authority, frame)) {
            return;
        }
        self.unordered_button_frame = Some((authority, frame));
        if phase.pressed {
            // A press that takes ownership of an existing use is already consumed by that use.
            let fresh = phase.held || self.active.is_none() || self.has_pending_release();
            self.observe_use_button(true);
            self.observe_press(fresh);
        }
        self.observe_use_button(phase.held);
    }

    /// Projects queued buttons without committing their ownership or release.
    /// A projected release protects a server stop only until these edges finish.
    pub fn observe_ordered_use_buttons(
        &mut self,
        held: bool,
        later: impl IntoIterator<Item = bool>,
    ) {
        self.observe_use_button(held);
        self.waiting.button = !self.has_pending_release()
            && self.active.as_ref().is_some_and(|active| {
                let mut owned = active.button_owned;
                later.into_iter().any(|held| {
                    let released = owned && !held;
                    owned |= held;
                    released
                })
            });
    }

    /// Finishes or expires the queued edges; a stop they no longer protect applies now.
    pub fn finish_ordered_use_buttons(&mut self) {
        self.waiting.button = false;
        self.settle_server_stop();
    }

    /// Applies a ticked stop unless a real or queued release still precedes it.
    /// A release that ends the use consumes the stop with its transaction.
    fn settle_server_stop(&mut self) {
        if self.server_using == ServerUseState::StopAfterInput
            && !self.waiting.button
            && !self.is_releasing(self.button_held)
        {
            self.server_using = ServerUseState::Idle;
            self.active = None;
            self.riptide_release = None;
        }
    }

    /// Whether the next movement synchronization has a local item flag to consume.
    pub const fn has_local_using_item_write(&self) -> bool {
        self.local_using.is_some()
    }

    /// Takes the item-use flag the latest local start (`true`) or end
    /// (`false`) wrote, for movement's live flag word.
    pub fn take_local_using_item(&mut self) -> Option<bool> {
        self.local_using.take()
    }

    /// Whether a server write still awaits its movement tick or earlier input.
    pub const fn has_server_using_item(&self) -> bool {
        !matches!(self.server_using, ServerUseState::Idle)
    }

    /// Reconciles a pending server `UsingItem` value with the item in use at
    /// the movement tick `frame` names, just before it simulates; returns
    /// whether a use started. A start waits while the selected stack is
    /// unverified, keeps waiting on an empty hand, and gives an item without a
    /// held use a zero-duration use.
    pub fn resolve_server_using_item(&mut self, frame: &UseFrame) -> bool {
        if self.server_using == ServerUseState::Idle {
            return false;
        }
        if matches!(
            self.server_using,
            ServerUseState::Stop | ServerUseState::StopAfterInput
        ) {
            // A release observed already, or in this frame's input, ends the use
            // with its transaction, as vanilla's input precedes its tick.
            self.server_using = ServerUseState::StopAfterInput;
            self.settle_server_stop();
            return false;
        }
        if self.active.is_some() {
            self.server_using = ServerUseState::Idle;
            return false;
        }
        // A server release waiting behind this write clears it before any tick.
        if !self.waiting.server.is_empty() {
            return false;
        }
        // Vanilla's start ignores an empty stack, so the flag stays set and
        // every movement tick retries it; an unverified stack waits. The
        // displayed stack counts, so a predicted-empty slot also waits.
        let Some(selection) = self.displayed_selection(frame) else {
            return false;
        };
        self.server_using = ServerUseState::Idle;
        let air_use = self.crossbows.air_use(frame);
        // Keep the item's use duration even when its air action is instant.
        // Items without a use duration complete on the next normal tick.
        let (max_ticks, slowdown) = match air_use {
            Some(AirUse::Hold {
                max_ticks,
                slowdown,
                ..
            }) => (max_ticks, slowdown),
            Some(AirUse::Instant { unloaded }) => (unloaded.max_ticks, unloaded.slowdown),
            _ => (0, assets::item_use::DEFAULT_USE_MOVEMENT_MODIFIER),
        };
        self.active = Some(ActiveUse {
            hand: frame.hand,
            selection,
            started_tick: frame.tick,
            max_ticks,
            slowdown,
            draw: air_use.and_then(AirUse::draw),
            release_cooldown: air_use.and_then(AirUse::release_cooldown),
            riptide: frame.riptide.is_some_and(|riptide| riptide.level > 0),
            last_progress_tick: None,
            // A button already down owns the use, so its button-up releases it.
            button_owned: self.button_held,
        });
        // Held-use maintenance resumes once this tick completes.
        self.last_frame_tick = Some(frame.tick);
        true
    }

    /// Notes the session and dimension; a change drops a pending server
    /// value from the world being left.
    pub fn observe_world(&mut self, session: SessionGeneration, dimension: i32) {
        let world = Some((session, dimension));
        if self.world.is_some() && self.world != world {
            self.server_using = ServerUseState::Idle;
            self.waiting.button = false;
        }
        self.world = world;
    }

    /// Stops an old use after actor replacement or a spectator change, before later flags.
    /// Movement already applied the flag change, so this publishes no local write.
    pub fn stop_for_server_control(&mut self) {
        self.revoke_server_releases();
        self.stop_without_release();
        // Movement already cleared the flag in packet order; a local write
        // here would overwrite a later server start's flag.
        self.local_using = None;
    }

    /// Ends the use that the server release at `sequence` finds on arrival, once. A transaction is
    /// owed when that use still held its item in `held`; it waits for the release's turn, and nothing that
    /// happens to a use meanwhile changes it.
    pub fn receive_server_release(&mut self, sequence: u64, held: &RequestedItem) {
        if self.waiting.server.contains_key(&sequence) {
            return;
        }
        // A button-up that came first already releases the use.
        let ends = !self.has_pending_release();
        let owed = self
            .active
            .as_ref()
            .filter(|active| {
                ends && held
                    .in_hand(active.hand)
                    .is_some_and(|held| !active.release_selection_changed(Some(held), true))
            })
            .map(|active| active.hand);
        if ends {
            self.stop_without_release();
        }
        self.waiting.server.insert(sequence, owed);
    }

    /// Whether a server release still owes its transaction, which any new use must follow.
    pub fn owes_server_release(&self) -> bool {
        self.waiting.server.values().any(Option::is_some)
    }

    /// Takes the turn of the server release at `sequence`, returning the hand it owes a
    /// transaction for.
    /// A use that started since it arrived keeps running.
    pub fn settle_server_release(
        &mut self,
        sequence: u64,
        physics: &mut crate::movement::LocalPhysicsController,
    ) -> Option<protocol::ItemUseHand> {
        if physics.take_server_item_use_stop() {
            // An earlier control already ended the use.
            self.stop_for_server_control();
        }
        let owed = self.waiting.server.remove(&sequence).flatten();
        if self.active.is_none() {
            // The flag clears in packet order: over an earlier server start, not a later one.
            self.server_using = ServerUseState::Idle;
            self.local_using = None;
            physics.clear_server_using_item();
        }
        owed
    }

    /// Applies a death or respawn in packet order, which ends the use before any release behind it.
    pub fn retire_for_respawn(&mut self) {
        self.revoke_server_releases();
        self.cancel_for_respawn();
    }

    /// Clears what waiting server releases owe, for an earlier control that ended the use.
    fn revoke_server_releases(&mut self) {
        self.waiting
            .server
            .values_mut()
            .for_each(|owed| *owed = None);
    }

    /// Notes whether gameplay has input focus. Vanilla's focus and chat
    /// handlers release an item in use when focus leaves gameplay, whoever
    /// started the use, so losing focus lets button-up release it.
    pub fn observe_gameplay_focus(&mut self, focused: bool) {
        if self.gameplay_focused
            && !focused
            && let Some(active) = self.active.as_mut()
        {
            active.button_owned = true;
        }
        self.gameplay_focused = focused;
    }
}
