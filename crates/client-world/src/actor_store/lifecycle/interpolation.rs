//! Actor tick state and frame-rate animation publication.

use super::*;
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};
use std::sync::{Arc, LazyLock};

/// Shared identity for riders whose mount is a player.
static PLAYER_IDENTIFIER: LazyLock<Arc<str>> = LazyLock::new(|| {
    Arc::from(
        assets::facts::entity::NativeEntityClass::Player
            .identifier()
            .expect("pinned player identity"),
    )
});

/// Equipment and appearance shared by motion and the admitted rig's full tick context.
#[derive(Clone, Copy)]
struct HeldLookups<'a> {
    lifetime: ActorLifetimeId,
    ridden: Option<i64>,
    skin: Option<&'a render_api::StandardSkin>,
    right: Option<&'a crate::ActorEquipmentSnapshot>,
    left: Option<&'a crate::ActorEquipmentSnapshot>,
    attack: Option<&'a protocol::ItemAttackTiming>,
}

impl LocalHands {
    /// Slot changes clear the cache. A registry replacement invalidates unchanged IDs too.
    fn slot_items(
        &mut self,
        items: &crate::item::ItemStateStore,
    ) -> std::sync::Arc<actor_animation::SlotItems> {
        use std::sync::Arc;
        let registry = items.presentation_generation();
        if let Some((generation, slots)) = &self.local_slot_items
            && Arc::ptr_eq(generation, registry)
        {
            return Arc::clone(slots);
        }
        let slots = Arc::new(slot_items(items, &self.local_slot_ids));
        self.local_slot_items = Some((Arc::clone(registry), Arc::clone(&slots)));
        slots
    }
}

impl ActorStore {
    /// Whether the current server pack reads primary block tags from actor scripts.
    pub(crate) fn needs_actor_block_tags(&self) -> bool {
        self.animation.needs_block_tags()
    }

    /// Supplies an immutable primary block view for the next actor evaluation.
    pub(crate) fn set_actor_block_tags(
        &mut self,
        tags: Option<std::sync::Arc<dyn actor_animation::ActorBlockTags>>,
    ) {
        self.animation.set_block_tags(tags);
    }

    /// Local torso and leg ticks follow this simulation identity rather than the remote actor clock.
    pub(crate) fn set_local_motion_authority(
        &mut self,
        runtime_id: u64,
        authority: Option<(SessionGeneration, PositionAuthorityGeneration)>,
    ) {
        self.animation
            .set_local_motion_authority(runtime_id, authority);
    }

    /// Corrects local torso and leg motion after this frame's interaction admissions.
    pub(crate) fn sync_local_swing_motion(
        &mut self,
        runtime_id: u64,
        authority: (SessionGeneration, PositionAuthorityGeneration),
        samples: impl IntoIterator<Item = actor_animation::LocalSwingMotionSample>,
    ) {
        self.local_feed.local_view_dirty |= self
            .animation
            .sync_local_swing_motion(runtime_id, authority, samples);
    }

    /// Changed committed local swing samples refresh the local rig even between actor ticks.
    pub(crate) fn sync_local_swing(
        &mut self,
        runtime_id: u64,
        progress: actor_animation::LocalSwingProgress,
    ) {
        self.local_feed.local_view_dirty |= self.animation.sync_local_swing(runtime_id, progress);
    }

    /// Advances explicit simulation ticks, retaining the legacy per-tick evaluation contract.
    pub(crate) fn advance_interpolation_ticks(&mut self, ticks: u32) {
        self.advance_interpolation(ticks, false);
    }

    /// Advances all tick state and evaluates visuals for the last two ticks of the interval.
    pub(crate) fn advance_interpolation_frame(&mut self, ticks: u32) {
        self.advance_interpolation(ticks, true);
    }

    /// Evaluates visuals again only when the local view changed since the last advance.
    pub(crate) fn refresh_local_view(&mut self) {
        if self.local_feed.local_view_dirty {
            self.advance_interpolation_frame(0);
        }
    }

    /// Stages remote motion for vehicle and collision queries without advancing live actors.
    pub(crate) fn predict_remote_motion(&mut self, ticks: u32) {
        self.picks_ahead = ticks > 0;
        if !self.picks_ahead {
            return;
        }
        let local = self.remote_state_excluded_runtime_id;
        self.pick_states.clear();
        self.pick_states.extend(
            self.actors
                .iter()
                .filter(|(runtime_id, _)| local != Some(**runtime_id))
                .map(|(runtime_id, actor)| movement_interpolation::PickState {
                    runtime_id: *runtime_id,
                    previous_yaw: actor.yaw,
                    previous_position: actor.position,
                    state: actor.motion_state(),
                }),
        );
        self.pick_states
            .sort_unstable_by_key(|pick| pick.runtime_id);
        // The live loop's per-tick order: every actor's motion, then seating.
        for _ in 0..ticks {
            for pick in &mut self.pick_states {
                pick.previous_yaw = pick.state.pose.yaw;
                pick.previous_position = pick.state.pose.position;
                pick.state.tick();
            }
            self.hold_local_vehicle_pick();
            self.seat_pick_riders();
        }
    }

    /// The staged pose used to verify motion prediction before live actors advance.
    #[cfg(test)]
    pub(crate) fn pick_pose(&self, runtime_id: u64) -> Option<ActorPose> {
        if !self.picks_ahead {
            return None;
        }
        self.pick_state(runtime_id).map(|state| state.pose)
    }

    pub(in crate::actor_store) fn pick_state(
        &self,
        runtime_id: u64,
    ) -> Option<&movement_interpolation::MotionState> {
        self.pick(runtime_id).map(|pick| &pick.state)
    }

    /// Staged remote motion before this frame advances the live actors.
    pub(in crate::actor_store) fn pick_ahead(
        &self,
        runtime_id: u64,
    ) -> Option<&movement_interpolation::PickState> {
        self.picks_ahead.then(|| self.pick(runtime_id)).flatten()
    }

    fn pick(&self, runtime_id: u64) -> Option<&movement_interpolation::PickState> {
        self.pick_states
            .binary_search_by_key(&runtime_id, |pick| pick.runtime_id)
            .ok()
            .map(|index| &self.pick_states[index])
    }

    /// Advances motion and returns its bulk stamp before actor-specific updates such as seating.
    fn step_motion(&mut self) -> u64 {
        for actor in self.actors.values_mut() {
            actor.previous_pose = actor.current_pose();
            // Vanilla's interpolation tick clears velocity
            // before decrementing any positive interpolation count, including its last tick.
            if actor.interpolation_ticks_remaining > 0 {
                actor.status.native_velocity = [0.0; 3];
            }
            if !actor.motion_settled() {
                let mut state = actor.motion_state();
                state.tick();
                actor.apply_motion_state(state);
            }
            if actor.is_horse() {
                let standing = actor.flag(protocol_ids::ActorFlag::Standing.wire_value());
                actor.status.rearing =
                    actor_animation::step_rearing(actor.status.rearing, standing);
            }
            let reshaped = actor.advance_shulker();
            if reshaped
                || actor.position.map(f32::to_bits)
                    != actor.previous_pose.position.map(f32::to_bits)
            {
                self.effect_members.collidable.update(actor);
            }
            actor.advance_creeper_swell();
            actor.tick_status();
            actor.advance_loyalty_return();
            actor.tick_boat_hurt();
            actor.finish_player_death(self.facts.world_default_game_mode);
            let using_item = actor.is_using_item();
            actor.status.advance_kinetic_hit(using_item);
        }
        self.actors.store_revision()
    }

    /// Keeps motion and status exact while separating frame and simulation evaluation cadence.
    fn advance_interpolation(&mut self, ticks: u32, frame: bool) {
        let refresh_view = frame && ticks == 0 && self.local_feed.local_view_dirty;
        if ticks > 0 || refresh_view {
            self.local_feed.local_view_dirty = false;
        }
        self.prepare_appearances(ticks > 0);
        if ticks > 0 {
            // Vanilla applies queued riding links at its tick; a later spawn boards anew.
            self.riding.tick_links.clear();
        }
        // The live actors now reach the positions picks were reading.
        self.picks_ahead = false;
        let prepare_frame = ticks == 0;
        let mut local_only = None;
        if prepare_frame {
            if !frame {
                return;
            }
            let local = self.remote_state_excluded_runtime_id;
            if !self.animation.needs_initial_presentation(
                &self.actors,
                self.view.animation_view.as_ref(),
                local,
                |actor| refresh_view || self.appearance_ready(actor),
            ) {
                let Some(runtime) = local.filter(|id| {
                    refresh_view && self.animation.presentation_revision(*id).is_some()
                }) else {
                    return;
                };
                let Some(actor) = self.actors.get(&runtime) else {
                    return;
                };
                local_only = Some((runtime, actor.unique_id));
            }
        }
        let mut riding = std::mem::take(&mut self.riding.scratch);
        for tick in 0..ticks.max(1) {
            let mut motion_revision = None;
            if !prepare_frame {
                if let Some(pending) = &mut self.vitals.pending_local_damage {
                    pending.tick();
                }
                motion_revision = Some(self.step_motion());
                self.show_local_vehicle_render();
                self.seat_riders();
                self.hold_caught_fishing_hooks();
            }
            if !prepare_frame {
                self.advance_pickup_visuals();
                self.advance_dragon_animation();
                self.advance_dragon_beams();
                self.advance_dragon_particles();
                self.advance_synchronized_audio();
            }
            let (session_id, dimension) = (self.session_id, self.dimension);
            let (actors, unique_to_runtime) = (&self.actors, &self.unique_to_runtime);
            let (rider_to_ridden, items) = (&self.riding.rider_to_ridden, &self.items);
            // A local player that got off on the client no longer shows riding.
            let left_rider = self.riding.local_vehicle.left_rider;
            let is_player = |rider| {
                unique_to_runtime
                    .get(&rider)
                    .and_then(|runtime| actors.get(runtime))
                    .is_some_and(|actor| matches!(actor.kind, ActorKind::Player { .. }))
            };
            riding.facings.clear();
            if let Some((_, local)) = local_only {
                rider_contexts(
                    &mut riding.riders,
                    self.riders_of(local).map(|id| (id, local)),
                    is_player,
                );
                if let Some(lock) = self.rider_view_lock(local, 1.0) {
                    riding.facings.insert(local, lock.facing());
                }
            } else {
                rider_contexts(
                    &mut riding.riders,
                    rider_to_ridden
                        .iter()
                        .filter(|(rider, _)| Some(**rider) != left_rider)
                        .map(|(&rider, &ridden)| (rider, ridden)),
                    is_player,
                );
                riding
                    .facings
                    .extend(rider_to_ridden.keys().filter_map(|rider| {
                        Some((*rider, self.rider_view_lock(*rider, 1.0)?.facing()))
                    }));
            }
            let camera_rotation = self.view.camera_rotation;
            let camera_position = self.view.camera_position;
            let world_time = self.view.world_time;
            let block_tags = self.animation.block_tags();
            let combat_visuals = self.view.combat_visuals;
            let property_registry = &self.facts.property_registry;
            let prepared = self.animation.has_skin_preparation();
            let players = if prepared {
                &self.roster.ready_appearances.profiles
            } else {
                &self.roster.players
            };
            let unlisted = (!prepared).then_some(&self.roster.unlisted_players);
            let local_first_person = self
                .remote_state_excluded_runtime_id
                .filter(|_| self.local_feed.local_first_person);
            let local_runtime = self.remote_state_excluded_runtime_id;
            let local_view_bobbing = self.local_feed.local_view_bobbing;
            let local_flying = self.local_feed.local_flying;
            let world_game_mode = self.facts.world_default_game_mode;
            let air_block_network_id = self.facts.air_block_network_id;
            let local_equipment_count = self.hands.local_equipment_count;
            let local_slot_items = self.hands.slot_items(&self.items);
            let local_hands = &self.hands.local_hands;
            let local_held_network_ids = self.hands.local_held_network_ids;
            let local_item_use = self.hands.local_item_use;
            let local_main_metadata = self.hands.local_main_metadata;
            let local_held_variants = self.hands.local_held_variants;
            let local_main_slot = self.hands.local_main_slot;
            let local_main_stack_id = self.hands.local_main_stack_id;
            let local_bedrock_swing_ticks = self.hands.local_bedrock_swing_ticks;
            let local_java_swing_ticks = self.hands.local_java_swing_ticks;
            let view = self.view.animation_view.as_ref();
            let RidingScratch { riders, facings } = &riding;
            // A negotiated registry can supply facts even for the empty-hand ID.
            let empty_fact = items.animation_fact(0);
            let empty_use = items.item_use_profile(0);
            // Every actor's motion reads these; the rest waits until the view admits its rig.
            let motion = |actor: &ActorSnapshot| {
                let lifetime = ActorLifetimeId {
                    session_id,
                    dimension,
                    runtime_id: actor.runtime_id,
                    spawn_revision: actor.spawn_revision,
                };
                let is_local = local_runtime == Some(actor.runtime_id);
                // Each hand's equipment is looked up once; every held-item field reads it.
                let right = items.get_in_hand(lifetime, protocol::ActorHandedness::Right);
                let left = items.get_in_hand(lifetime, protocol::ActorHandedness::Left);
                let held_identifier = |equipment: Option<&crate::ActorEquipmentSnapshot>| {
                    equipment
                        .filter(|equipment| equipment.item.identity.network_id != 0)
                        .and_then(|equipment| equipment.item.identifier.clone())
                };
                let main_hand = if is_local {
                    local_hands[0].clone()
                } else {
                    held_identifier(right)
                };
                let off_hand = if is_local {
                    local_hands[1].clone()
                } else {
                    held_identifier(left)
                };
                let attack = main_hand.as_deref().and_then(|id| items.attack_timing(id));
                let skin = match &actor.kind {
                    ActorKind::Player { uuid, .. } => players
                        .get(uuid)
                        .or_else(|| unlisted?.get(uuid))
                        .and_then(|profile| match &profile.skin {
                            protocol::PlayerSkin::Standard(skin) => Some(skin),
                            protocol::PlayerSkin::Packed(_)
                            | protocol::PlayerSkin::Unavailable(_) => None,
                        }),
                    ActorKind::Entity { .. } => None,
                };
                let ridden = rider_to_ridden
                    .get(&actor.unique_id)
                    .copied()
                    .filter(|_| left_rider != Some(actor.unique_id));
                let context = actor_animation::ActorTickContext {
                    combat_visuals,
                    appearance_pending: !self.roster.ready_appearances.admits(
                        actor,
                        prepared,
                        &self.roster.players,
                        &self.roster.unlisted_players,
                    ),
                    is_riding: ridden.is_some(),
                    seat_facing: facings.get(&actor.unique_id).copied(),
                    main_hand,
                    off_hand,
                    main_hand_metadata: if is_local {
                        local_main_metadata
                    } else {
                        right.map_or(0, |equipment| {
                            equipment
                                .item
                                .damage
                                .unwrap_or(equipment.item.identity.metadata)
                        })
                    },
                    held_variants: if is_local {
                        local_held_variants
                    } else {
                        [right, left].map(|equipment| {
                            equipment
                                .map(|equipment| (&equipment.item.identity).into())
                                .unwrap_or_default()
                        })
                    },
                    main_hand_stack_id: if is_local {
                        local_main_stack_id
                    } else {
                        right
                            .map(|equipment| equipment.item.identity.stack_network_id)
                            .filter(|id| *id > 0)
                    },
                    main_hand_slot: if is_local {
                        local_main_slot
                    } else {
                        right.map_or(0, |equipment| equipment.selected_slot)
                    },
                    main_hand_is_spear: attack.is_some_and(|attack| attack.is_spear),
                    bedrock_swing_ticks: if is_local {
                        local_bedrock_swing_ticks
                    } else {
                        actor.status.swing_effects.bedrock_ticks(combat_visuals)
                    },
                    java_swing_ticks: if is_local {
                        local_java_swing_ticks
                    } else {
                        actor.status.swing_effects.ticks()
                    },
                    local_item_use_ticks: match local_item_use {
                        LocalItemUse::Predicted {
                            elapsed_ticks,
                            max_ticks,
                            ..
                        } if is_local => Some(elapsed_ticks.unwrap_or(0).min(max_ticks)),
                        _ => None,
                    },
                    is_local_first_person: local_first_person == Some(actor.runtime_id),
                    is_local_player: is_local,
                    view_bobbing: is_local.then_some(local_view_bobbing),
                    is_local,
                    is_flying: is_local && local_flying,
                    camera_rotation,
                    camera_position,
                    ..Default::default()
                };
                let held = HeldLookups {
                    lifetime,
                    ridden,
                    skin,
                    right,
                    left,
                    attack,
                };
                (context, skin.and_then(|skin| skin.geometry.as_ref()), held)
            };
            let complete = |actor: &ActorSnapshot,
                            facts: actor_animation::ActorTickContext,
                            HeldLookups {
                                lifetime,
                                ridden,
                                skin,
                                right,
                                left,
                                attack,
                            }: HeldLookups<'_>| {
                let is_local = facts.is_local;
                let held_ids = if is_local {
                    local_held_network_ids
                } else {
                    [right, left].map(|equipment| {
                        equipment.map_or(0, |equipment| equipment.item.identity.network_id)
                    })
                };
                let hand_facts = |hand, id| {
                    if id == 0 {
                        (empty_fact, None, empty_use)
                    } else {
                        (
                            items.animation_fact(id),
                            items.held_custom_tags(id),
                            items.held_use_profile(lifetime, hand, Some(id)),
                        )
                    }
                };
                let (main, main_tags, main_hand_use) =
                    hand_facts(protocol::ActorHandedness::Right, held_ids[0]);
                let (off, off_tags, off_hand_use) =
                    hand_facts(protocol::ActorHandedness::Left, held_ids[1]);
                let (main_hand_max_use_ticks, hand_charged) = match local_item_use {
                    LocalItemUse::Predicted {
                        max_ticks, charged, ..
                    } if is_local => (max_ticks, charged),
                    _ => (
                        main_hand_use.ticks.unwrap_or(0),
                        [right, left]
                            .into_iter()
                            .flatten()
                            .any(|equipment| equipment.item.charged_projectile.is_some()),
                    ),
                };
                let kind_of = |unique_id: &i64| {
                    unique_to_runtime
                        .get(unique_id)
                        .and_then(|runtime_id| actors.get(runtime_id))
                        .map(|actor| &actor.kind)
                };
                let (has_rider, has_player_rider) =
                    riders.get(&actor.unique_id).copied().unwrap_or_default();
                let armor = items.armor(actor.runtime_id);
                actor_animation::ActorTickContext {
                    // The last two evaluations split the interval, so script time advances once.
                    animation_elapsed_ticks: frame.then_some(if ticks == 0 || tick + 1 == ticks {
                        ticks.min(1)
                    } else {
                        ticks - 1
                    }),
                    hand_charged,
                    held_item_facts: [main, off],
                    held_custom_tags: [main_tags, off_tags],
                    // A declared use animation component overrides the item's native one.
                    main_hand_use_animation: main
                        .use_animation
                        .or_else(|| main_hand_use.animation.fact()),
                    main_hand_max_use_ticks,
                    main_hand_consumption: main_hand_use.consumption,
                    off_hand_max_use_ticks: off_hand_use.ticks.unwrap_or(0),
                    main_hand_kinetic: attack.and_then(|attack| attack.kinetic_weapon),
                    main_hand_swing_seconds: attack
                        .and_then(|attack| attack.swing_duration_ticks)
                        .map(|ticks| ticks as f32 * simulation_clock::TICK_DURATION.as_secs_f32()),
                    ridden: ridden.as_ref().and_then(kind_of).map(|kind| match kind {
                        ActorKind::Player { .. } => Arc::clone(&PLAYER_IDENTIFIER),
                        ActorKind::Entity { identifier } => Arc::clone(identifier),
                    }),
                    has_rider,
                    has_player_rider,
                    air_block_network_id,
                    world_game_mode,
                    world_time,
                    block_tags: block_tags.clone(),
                    slot_items: is_local.then(|| std::sync::Arc::clone(&local_slot_items)),
                    armor: worn_armor(items, armor),
                    equipment_count: if is_local {
                        local_equipment_count
                    } else {
                        armor.map_or(0, |armor| armor.equipment_count())
                    },
                    properties: property_registry.for_kind(&actor.kind),
                    has_cape: skin.is_some_and(|skin| skin.cape.is_some()),
                    ..facts
                }
            };
            if prepare_frame {
                let context = |actor: &ActorSnapshot| {
                    // Only whole-context frame preparation needs to own the geometry.
                    let (mut context, geometry, held) = motion(actor);
                    context.skin_geometry = geometry.cloned();
                    complete(actor, context, held)
                };
                if let Some((runtime, _)) = local_only {
                    self.animation.refresh_local_view(actors, runtime, context);
                } else {
                    self.animation.prepare_frame(
                        actors,
                        view,
                        local_runtime,
                        refresh_view,
                        context,
                    );
                }
            } else {
                // The last two ticks evaluate, so the drawn blend spans exactly one tick.
                self.animation.advance_tick_in_parts(
                    actors,
                    view,
                    local_runtime,
                    !frame || tick + 2 >= ticks,
                    !frame || tick == 0,
                    motion_revision,
                    motion,
                    complete,
                );
                self.advance_wither_particles();
                self.advance_mob_effect_particles();
                self.actions_this_tick = 0;
            }
        }
        self.riding.scratch = riding;
    }
}

/// Worn stacks in helmet, chestplate, leggings, boots, body order.
fn worn_armor(
    items: &crate::item::ItemStateStore,
    snapshot: Option<&crate::item::ActorArmorSnapshot>,
) -> [Option<actor_animation::WornArmor>; 5] {
    let piece = |piece: &crate::item::ActorArmorPiece| {
        Some(actor_animation::WornArmor {
            item: piece.item.identifier.clone()?,
            fact: items.animation_fact(piece.item.identity.network_id),
            dye_rgb: piece.dye_rgb,
        })
    };
    snapshot.map_or_else(Default::default, |armor| armor.pieces().map(piece))
}

#[cfg(test)]
thread_local! {
    static SLOT_ITEM_REBUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Names what the local player's own slots hold.
fn slot_items(
    items: &crate::item::ItemStateStore,
    ids: &crate::LocalSlotIds,
) -> actor_animation::SlotItems {
    #[cfg(test)]
    SLOT_ITEM_REBUILDS.set(SLOT_ITEM_REBUILDS.get() + 1);
    let name = |id: i32| {
        (id != 0)
            .then(|| items.identifier_for_network_id(id))
            .flatten()
    };
    actor_animation::SlotItems {
        armor: ids.armor.map(name),
        hotbar: ids.hotbar.map(name),
        inventory: ids.inventory.map(name),
    }
}

/// Replaces `contexts` with the rider flags used by each ridden actor's animation context.
fn rider_contexts(
    contexts: &mut HashMap<i64, (bool, bool)>,
    links: impl Iterator<Item = (i64, i64)>,
    mut is_player: impl FnMut(i64) -> bool,
) {
    contexts.clear();
    for (rider, ridden) in links {
        let flags = contexts.entry(ridden).or_insert((false, false));
        flags.0 = true;
        flags.1 |= is_player(rider);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_stamp_distinguishes_bulk_ticks_from_later_actor_updates() {
        use crate::actor_store::tests::{network_move, spawn};

        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, spawn(1, 11));
        store.apply(1, 2, spawn(2, 22));
        let motion = store.step_motion();
        assert_eq!(store.actors.revision(1), Some(motion));
        assert_eq!(store.actors.revision(2), Some(motion));
        store.apply(1, 3, network_move(1, 9.0, false));
        assert_ne!(store.actors.revision(1), Some(motion));
        assert_eq!(store.actors.revision(2), Some(motion));
    }

    #[test]
    fn slot_names_rebuild_once_per_slot_or_registry_change() {
        use crate::actor_store::local_tests::local_feed;
        use protocol::test_support::items::named_empty_item_registry;

        let mut store = ActorStore::new(1, 0);
        store.exclude_remote_state_for(1);
        let mut feed = local_feed(0.0, 0.0);
        feed.slot_network_ids.armor[0] = store.item_network_id("minecraft:iron_helmet").unwrap();
        feed.slot_network_ids.hotbar[3] = store.item_network_id("minecraft:iron_sword").unwrap();
        feed.slot_network_ids.inventory[7] = store.item_network_id("minecraft:apple").unwrap();

        let check = |store: &mut ActorStore, feed: &LocalPlayerFeed| {
            let expected = slot_items(&store.items, &feed.slot_network_ids);
            let before = SLOT_ITEM_REBUILDS.get();
            store.sync_local_player(1, 1, feed);
            let slots = store.hands.slot_items(&store.items);
            assert_eq!(*slots, expected);
            for _ in 0..4 {
                store.sync_local_player(1, 1, feed);
                let again = store.hands.slot_items(&store.items);
                assert!(std::sync::Arc::ptr_eq(&slots, &again));
            }
            assert_eq!(SLOT_ITEM_REBUILDS.get(), before + 1);
            slots
        };
        let first = check(&mut store, &feed);
        assert_eq!(first.armor[0].as_deref(), Some("minecraft:iron_helmet"));
        assert_eq!(first.hotbar[3].as_deref(), Some("minecraft:iron_sword"));
        assert_eq!(first.inventory[7].as_deref(), Some("minecraft:apple"));

        let bread = store.item_network_id("minecraft:bread").unwrap();
        feed.slot_network_ids.inventory[7] = bread;
        let changed = check(&mut store, &feed);
        assert_eq!(changed.inventory[7].as_deref(), Some("minecraft:bread"));

        let registry = named_empty_item_registry("fixture:loaf", bread.try_into().unwrap(), false);
        assert!(store.seed_item_registry(registry));
        let remapped = check(&mut store, &feed);
        assert_eq!(remapped.inventory[7].as_deref(), Some("fixture:loaf"));

        store.items.clear();
        assert_eq!(
            *check(&mut store, &feed),
            actor_animation::SlotItems::default()
        );
    }

    #[test]
    fn review_riding_contexts_visit_each_link_once_and_retain_missing_riders() {
        let visits = std::cell::Cell::new(0);
        let links = [(1, 20), (99, 30)]
            .into_iter()
            .inspect(|_| visits.set(visits.get() + 1));
        let mut flags = HashMap::from([(7, (true, true))]);
        rider_contexts(&mut flags, links, |rider| rider == 1);
        assert_eq!(flags.get(&7), None, "last tick's riders are gone");
        assert_eq!(flags.get(&20), Some(&(true, true)));
        assert_eq!(flags.get(&30), Some(&(true, false)));
        assert_eq!(visits.get(), 2);
    }
}
