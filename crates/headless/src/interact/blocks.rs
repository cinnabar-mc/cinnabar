//! One use press on the block or actor in reach.

use super::{AimScene, Interactions, PRESS, Scene, aim::Target};
use anyhow::{Result, bail};
use gameplay::{
    block_use::{
        LocalUse, PlacementTarget, RepeatClock, UseFacts, UsePlan, UsePose, UseScene,
        held_block_store_id, use_packets, uses_liquid_pick,
    },
    interaction_authority::FrozenBlockObservation,
    melee::ActorHit,
    mining::{FrozenMiningSelection, hand_interaction_selection, verified_selection},
    movement::UnsentSampleView,
};
use protocol::BatchSendError;
use semantic_input::Action;
use sim::PaletteWorld;

/// The press being resolved and the completed tick it follows.
struct Press {
    state: UnsentSampleView,
    clock: RepeatClock,
}

impl Press {
    /// The tick this press precedes.
    fn tick(&self) -> u64 {
        self.state.tick.saturating_add(1)
    }
}

/// The held item, once its slot is known and nothing about it waits for transport.
fn use_selection(scene: &Scene<'_>) -> Option<FrozenMiningSelection> {
    let player = &scene.items.player;
    hand_interaction_selection(player).and(verified_selection(player))
}

impl Interactions {
    /// Resolves a waiting use press, and ends the previous one once its button is up.
    pub(super) fn use_block(&mut self, scene: &mut Scene<'_>) -> Result<()> {
        let phase = scene.actions.phases[Action::Use as usize];
        let attack = scene.actions.phases[Action::Attack as usize];
        self.blocks
            .synchronize(scene.motion.ticker.interaction_authority_identity());
        if phase.pressed {
            self.blocks.forget_press_resolution();
        }
        let facts = &scene.items.player.facts;
        let mode = facts.player_game_mode();
        let usable = !scene.screen_open()
            && facts
                .game_mode_capabilities()
                .is_some_and(|caps| caps.can_use_blocks());
        if !usable {
            self.blocks.clear_press();
            self.stop_use(scene, false)?;
            return Ok(());
        }
        let vetoed = self.vetoed(scene);
        let pressed = phase.pressed && !vetoed;
        if attack.held {
            self.blocks.clear_press();
        }
        let ends_use = self.blocks.last_success_destination().is_some()
            && (attack.held || pressed || !phase.held);
        if (self.blocks.stopping() || ends_use) && !self.stop_use(scene, pressed && !attack.held)? {
            return Ok(());
        }
        let ready = scene.motion.ticker.accepts_block_interactions();
        if !self
            .blocks
            .observe_use(phase.held, pressed, attack.held, ready)
        {
            return Ok(());
        }
        if vetoed {
            self.blocks.clear_press();
            return Ok(());
        }
        // An attack made with the use resolves first and may hold it off.
        if attack.pressed || self.melee.press_pending() {
            return Ok(());
        }
        let (Some(selection), Some(state), Some(aim)) = (
            use_selection(scene),
            scene.motion.ticker.build_action_state(),
            self.aim,
        ) else {
            return Ok(());
        };
        self.blocks.selection_changed(&selection);
        if self.melee.blocks_use_at(scene.now_millis()) {
            self.blocks.clear_press();
            return Ok(());
        }
        let press = Press {
            state,
            clock: RepeatClock::for_state(scene.now, &state, mode),
        };
        if self.blocks.due(false, press.tick(), press.clock).is_none() {
            return Ok(());
        }
        let view = AimScene::of(scene);
        let hit = match aim.resolve(&view) {
            Target::Actor(hit) => return self.use_actor(scene, &press, selection, hit),
            Target::Block(hit) => Some(*hit),
            Target::Miss => aim.ledge(&view, false),
        };
        let hit = if picks_liquid(scene, &selection) {
            // Vanilla reaches the liquid only when the ordinary hit's own use fails.
            hit.filter(|hit| takes_use(scene, &press, &selection, hit.runtime_id))
                .or_else(|| aim.liquid(&view))
        } else {
            hit
        };
        match hit {
            Some(hit) => {
                let observed = aim.freeze(scene, selection, hit);
                self.click_block(scene, &press, observed)
            }
            None => {
                self.record(&press, LocalUse::Nothing, false);
                Ok(())
            }
        }
    }

    fn record(&mut self, press: &Press, outcome: LocalUse, takes_press: bool) {
        self.blocks.record(
            PRESS,
            press.clock.now,
            press.tick(),
            outcome,
            takes_press,
            press.clock,
        );
    }

    /// Sends the stop a finished use owes, returning whether nothing is owed any more.
    fn stop_use(&mut self, scene: &Scene<'_>, repress: bool) -> Result<bool> {
        let packets = self
            .blocks
            .stop_packets(scene.world.local_player_runtime_id(), repress);
        let admitted = match scene.net.send_inventory_packets(packets) {
            Ok(()) => true,
            Err(BatchSendError::Full) => false,
            Err(error) => bail!("{error:?}"),
        };
        Ok(self.blocks.admit_stop(admitted))
    }

    fn use_actor(
        &mut self,
        scene: &mut Scene<'_>,
        press: &Press,
        selection: FrozenMiningSelection,
        hit: ActorHit,
    ) -> Result<()> {
        let Some(actor) = scene.world.actor(hit.runtime_id) else {
            return Ok(());
        };
        let (hand, selected_item, decision) = gameplay::item_use::selection::actor_selection(
            &scene.items.player,
            scene.world,
            actor,
            &selection,
        );
        let packet = protocol::use_actor_packet_in_hand(
            protocol::ActorUseRequest {
                actor_runtime_id: hit.runtime_id,
                action: protocol::ActorUseAction::Interact,
                selected_slot: selection.slot,
                selected_item,
                player_position: press.state.position,
                hit_position: hit.point,
            },
            hand,
        )
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        match scene.net.send_inventory_packets(vec![packet]) {
            Ok(()) => {
                scene.world.commit_actor_use(decision);
                let outcome = decision.outcome;
                self.record(press, LocalUse::for_actor(outcome), outcome.takes_press());
            }
            Err(BatchSendError::Full) => {}
            Err(error) => bail!("{error:?}"),
        }
        Ok(())
    }

    /// Sends one click on a block and shows its predicted result.
    fn click_block(
        &mut self,
        scene: &mut Scene<'_>,
        press: &Press,
        mut observed: FrozenBlockObservation,
    ) -> Result<()> {
        let mut server = observed.selection.clone();
        let mut revision = scene
            .items
            .player
            .inventory
            .ledger()
            .authoritative_slot_revision(server.slot)
            .unwrap_or(0);
        observed.selection = self.blocks.inventory.selection(&server, revision);
        let Some(mut plan) = self.plan(scene, press, &observed) else {
            return Ok(());
        };
        let mut hand = protocol::ItemUseHand::Mainhand;
        let mut main_miss = None;
        if let Some((secondary, epoch)) =
            plan.fallback_hand(&scene.items.player, scene.world, &observed.selection)
        {
            let mut other = observed.clone();
            other.selection = self.blocks.inventory.offhand_selection(&secondary, epoch);
            if let Some(fallback) = self.plan(scene, press, &other)
                && fallback.handles_press()
            {
                main_miss = Some(observed.selection);
                observed = other;
                plan = fallback;
                server = secondary;
                revision = epoch;
                hand = protocol::ItemUseHand::Offhand;
            }
        }
        let change = if plan.outcome == LocalUse::Place && press.clock.survival {
            let Some(request) = protocol::next_legacy_request_id() else {
                return Ok(());
            };
            plan.slot_change(
                &self.blocks.inventory,
                scene.world,
                &observed.selection,
                request,
            )
        } else {
            None
        };
        let Some(wire_block) = scene.world.block_network_id(observed.target.runtime_id) else {
            return Ok(());
        };
        let tick = press.tick();
        let target = PlacementTarget {
            position: observed.target.position,
            face: observed.target.face,
        };
        if !self
            .blocks
            .may_attempt(tick, plan.outcome, target, &self.swings)
        {
            return Ok(());
        }
        let before = self.swings.clone();
        let effects = scene
            .motion
            .effects
            .mining_tick(tick, scene.motion.ticker.completed_tick())
            .0;
        let start = self
            .blocks
            .last_success_destination()
            .is_none()
            .then_some(plan.destination);
        let packets = use_packets(
            (&observed, wire_block),
            main_miss.as_ref(),
            press.state.position,
            PRESS,
            plan.outcome,
            start,
            change.clone(),
            scene.world.local_player_runtime_id(),
            |tick| self.swings.try_swing_before_tick(tick, effects),
            tick,
        );
        if packets.is_empty() {
            return Ok(());
        }
        let result = scene.net.send_inventory_packets(packets);
        if result == Err(BatchSendError::Closed) {
            bail!("network worker stopped");
        }
        if !self.blocks.admit(
            PRESS,
            press.clock.now,
            tick,
            plan.outcome,
            plan.takes_press,
            press.clock,
            result.is_ok(),
        ) {
            self.blocks.refuse_transport(tick, plan.outcome, true);
            let attempted = std::mem::replace(&mut self.swings, before);
            self.swings.defer_unadmitted_attempt(&attempted);
            return Ok(());
        }
        self.blocks.intention.record(
            false,
            plan.destination,
            plan.outcome,
            plan.has_build_intention(scene.collisions, scene.world.network_id_mode()),
            press.state.sneaking,
            observed.target.hit_world,
        );
        let profile = scene
            .world
            .item_use_profile(observed.selection.item.network_id());
        // The use starts before its tick simulates, so that tick moves at the use's speed.
        if plan.outcome == LocalUse::UseItem
            && self.item_use.start_use_on(
                hand,
                observed.selection.clone(),
                profile.ticks.unwrap_or_default(),
                profile.movement,
                tick,
            )
        {
            scene.motion.ticker.mark_started_using_item(tick);
        }
        if plan.starts_cooldown(change.as_ref())
            && let Some(cooldown) = profile.cooldown
        {
            self.item_use.start_cooldown(cooldown, tick);
        }
        if let Some(change) = change {
            scene
                .items
                .player
                .inventory
                .ledger_mut()
                .settle_hand_change(hand, server.slot, revision, &change);
            self.blocks
                .inventory
                .commit_hand(hand, server, revision, change);
        }
        for (position, layer, block) in plan.cells.into_iter().flatten() {
            scene.predict_block(position, layer, block)?;
        }
        Ok(())
    }

    /// Resolves the click through the plan the graphical client uses.
    fn plan(
        &self,
        scene: &Scene<'_>,
        press: &Press,
        observed: &FrozenBlockObservation,
    ) -> Option<UsePlan> {
        let world = &*scene.world;
        let player = &scene.items.player;
        let item = &observed.selection.item;
        let ready = world
            .item_use_profile(item.network_id())
            .cooldown
            .is_none_or(|cooldown| self.item_use.cooldown_ready(cooldown, press.tick()));
        let seed = player
            .inventory
            .ledger()
            .negotiated_item_entry(item.network_id())
            .and_then(|entry| entry.components.as_ref()?.seed.as_deref());
        let facts = UseFacts::for_press(
            player,
            item,
            UsePose {
                position: press.state.position,
                sneaking: press.state.sneaking,
                sneak_profile: scene.motion.physics.sneak_profile(),
            },
            scene.motion.rotation,
            ready,
            seed,
        )?;
        let palette = PaletteWorld::new(
            world.terrain(),
            scene.collisions.registry(world.network_id_mode()),
            world.current_dimension(),
            Default::default(),
        );
        UseScene {
            world,
            collisions: scene.collisions,
            palette: &palette,
        }
        .plan(observed, &facts)
    }
}

/// Whether the held item, such as a bucket or lily pad, can target a liquid.
fn picks_liquid(scene: &Scene<'_>, selection: &FrozenMiningSelection) -> bool {
    let identifier = scene.world.item_identifier(selection.item.network_id());
    uses_liquid_pick(&selection.item, identifier.as_deref())
}

/// Whether `clicked`'s own use succeeds before the held item's.
fn takes_use(
    scene: &Scene<'_>,
    press: &Press,
    selection: &FrozenMiningSelection,
    clicked: u32,
) -> bool {
    let (world, collisions) = (&*scene.world, scene.collisions);
    let mode = world.network_id_mode();
    let held = held_block_store_id(world, selection.item.block_runtime_id())
        .map(|block| collisions.block_facts(mode, block));
    let facts = &scene.items.player.facts;
    facts.game_mode_capabilities().is_some_and(|caps| {
        LocalUse::block_takes_use(
            &selection.item,
            collisions.block_facts(mode, clicked),
            collisions.block_canonical_state(mode, clicked),
            held.unwrap_or_default(),
            press.state.sneaking,
            &caps,
        )
    })
}
