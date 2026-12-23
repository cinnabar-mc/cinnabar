//! One use press on the block or actor in reach.

use super::{Aim, AimScene, Interactions, PRESS, Scene, aim::Target};
use anyhow::{Result, bail};
use assets::entity::offered_use::OfferedUse;
use client_session::BatchSendError;
use gameplay::{
    block_use::{
        LocalUse, PlacementContext, PlacementTarget, RepeatClock, UsePose, UseSurroundings,
        block_takes_use_press, held_block_store_id, paired_item_block, predicted_placement,
        predicted_toggle, use_packets,
    },
    interaction_authority::FrozenBlockObservation,
    melee::ActorHit,
    mining::{FrozenMiningSelection, hand_interaction_selection, verified_selection},
    movement::UnsentSampleView,
    placement_state::PlacementInput,
};
use semantic_input::Action;
use sim::PaletteWorld;

/// The press being resolved and the completed tick it follows.
struct Press {
    aim: Aim,
    state: UnsentSampleView,
    clock: RepeatClock,
}

impl Press {
    /// The tick this press precedes.
    fn tick(&self) -> u64 {
        self.state.tick.saturating_add(1)
    }
}

/// What a use on a block does, resolved before anything is sent.
struct Plan {
    outcome: LocalUse,
    takes_press: bool,
    destination: [i32; 3],
    cells: Vec<([i32; 3], u32)>,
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
        let usable = !scene.items.is_open()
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
            aim,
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
            Target::Miss => aim.ledge(&view),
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
        scene: &Scene<'_>,
        press: &Press,
        selection: FrozenMiningSelection,
        hit: ActorHit,
    ) -> Result<()> {
        let Some(actor) = scene.world.actor(hit.runtime_id) else {
            return Ok(());
        };
        // Which actors offer a use needs entity packs; without them every mob counts as one,
        // so the held item's own use does not follow.
        let outcome = LocalUse::for_actor(&actor.kind, false, OfferedUse::Unresolved);
        let packet = protocol::use_actor_packet(protocol::ActorUseRequest {
            actor_runtime_id: hit.runtime_id,
            action: protocol::ActorUseAction::Interact,
            selected_slot: selection.slot,
            selected_item: selection.item,
            player_position: press.state.position,
            hit_position: hit.point,
        })
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        match scene.net.send_inventory_packets(vec![packet]) {
            Ok(()) => self.record(press, outcome, outcome == LocalUse::Interact),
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
        let server = observed.selection.clone();
        let revision = scene
            .items
            .player
            .inventory
            .ledger()
            .authoritative_slot_revision(server.slot)
            .unwrap_or(0);
        observed.selection = self.blocks.inventory.selection(&server, revision);
        let Some(plan) = self.plan(scene, press, &observed) else {
            return Ok(());
        };
        if plan.outcome == LocalUse::Nothing
            && let Some(identifier) = unmodeled_use(scene, &observed)
        {
            self.refuse("use", &identifier);
            self.record(press, LocalUse::Nothing, true);
            return Ok(());
        }
        let creative = !press.clock.survival;
        let change = if plan.outcome == LocalUse::Place && !creative {
            let Some(request) = protocol::next_legacy_request_id() else {
                return Ok(());
            };
            Some(
                self.blocks
                    .inventory
                    .prepare_change(&observed.selection, request),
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
            press.state.position,
            PRESS,
            plan.outcome,
            start,
            change.clone(),
            scene.world.local_player_runtime_id(),
            |tick| self.swings.try_swing_before_tick(tick, effects),
            tick,
        );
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
            plan.outcome == LocalUse::Place,
            press.state.sneaking,
            observed.target.hit_world,
        );
        let emptied = change.as_ref().is_some_and(|change| change.to.is_empty());
        let profile = scene
            .world
            .item_use_profile(observed.selection.item.network_id());
        if plan.outcome == LocalUse::Place
            && !emptied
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
                .settle_use_slot_change(server.slot, revision, &change);
            self.blocks.inventory.commit(server, revision, change);
        }
        for (position, block) in plan.cells {
            scene.predict_block(position, 0, block)?;
        }
        Ok(())
    }

    /// Resolves whether the click interacts, places or does nothing, and the cells it changes.
    fn plan(
        &self,
        scene: &Scene<'_>,
        press: &Press,
        observed: &FrozenBlockObservation,
    ) -> Option<Plan> {
        let (world, collisions) = (&*scene.world, scene.collisions);
        let (target, item) = (&observed.target, &observed.selection.item);
        let mode = world.network_id_mode();
        let dimension = world.current_dimension();
        let range = world.dimension_range(dimension)?;
        let bottom = range.base_sub_chunk_y * 16;
        let palette = PaletteWorld::new(
            world.terrain(),
            collisions.registry(mode),
            dimension,
            Default::default(),
        );
        let surroundings = UseSurroundings::observe(
            world,
            collisions,
            &palette,
            observed,
            UsePose {
                position: press.state.position,
                sneaking: press.state.sneaking,
                sneak_profile: scene.motion.physics.sneak_profile(),
            },
        );
        let abilities = scene.items.player.facts.game_mode_capabilities()?;
        let held =
            world.held_edit_item(item, protocol::ItemBlockList::CanPlaceOn, target.runtime_id);
        // Marker authority follows the cell an edit fills, not the clicked block.
        let caps_at = |cell| {
            let markers = gameplay::edit_markers::resolve(collisions, mode, &palette, cell, bottom);
            abilities.for_edit(held, markers)
        };
        let (cell, _) = surroundings.destination(target.position, target.face);
        let mut outcome = LocalUse::resolve(
            item,
            target.position,
            target.face,
            &surroundings,
            &caps_at(cell),
        )
        .or_cake(&surroundings, item.count() > 0);
        let ready = world
            .item_use_profile(item.network_id())
            .cooldown
            .is_none_or(|cooldown| self.item_use.cooldown_ready(cooldown, press.tick()));
        if !ready && outcome != LocalUse::Interact {
            outcome = LocalUse::Nothing;
        }
        let [pitch, yaw] = scene.motion.rotation;
        let placement =
            (ready && abilities.can_build && outcome != LocalUse::Interact && item.count() > 0)
                .then(|| held_block_store_id(world, item.block_runtime_id()))
                .flatten()
                .and_then(|block| {
                    predicted_placement(
                        collisions,
                        mode,
                        block,
                        &palette,
                        &PlacementContext {
                            clicked: target.position,
                            input: PlacementInput {
                                face: target.face,
                                click_position: target.relative_hit,
                                yaw,
                                pitch,
                            },
                            surroundings: &surroundings,
                            build_height: bottom..bottom + range.sub_chunk_count as i32 * 16,
                        },
                    )
                });
        let mut cells = Vec::new();
        let mut destination = cell;
        if let Some(placement) = placement {
            if caps_at(placement.position).can_build {
                outcome = LocalUse::Place;
                destination = placement.position;
                cells.push((placement.position, placement.block));
                cells.extend(placement.additional);
            } else {
                outcome = LocalUse::Nothing;
            }
        }
        if outcome == LocalUse::Interact {
            cells.extend(predicted_toggle(
                collisions,
                mode,
                &palette,
                target.position,
                target.runtime_id,
                yaw,
            ));
        }
        Some(Plan {
            outcome,
            takes_press: block_takes_use_press(surroundings.clicked, press.state.sneaking),
            destination,
            cells,
        })
    }
}

/// The held item when its use on a block needs a prediction only the graphical client makes:
/// buckets and bottles, seeds, brushes, doors and beds.
fn unmodeled_use(scene: &Scene<'_>, observed: &FrozenBlockObservation) -> Option<String> {
    let item = &observed.selection.item;
    let identifier = scene.world.item_identifier(item.network_id())?;
    let plants = scene
        .items
        .player
        .inventory
        .ledger()
        .negotiated_item_entry(item.network_id())
        .and_then(|entry| entry.components.as_ref())
        .is_some_and(|components| components.seed.is_some());
    let places_pair = item.block_runtime_id() == 0
        && paired_item_block(scene.collisions, scene.world.network_id_mode(), &identifier)
            .is_some();
    let unmodeled = plants
        || places_pair
        || identifier.as_ref() == assets::facts::BRUSH_IDENTIFIER
        || assets::facts::VesselKind::from_identifier(&identifier, item.metadata()).is_some();
    unmodeled.then(|| identifier.to_string())
}
