use assets::ItemVisualRoute;
use assets::facts::entity::NativeEntityClass;
use protocol::ActorMetadataValue;
use protocol_ids::ActorDataKey;

use super::{ActorSnapshot, ActorStore};

pub(super) const INVALID_LEASH_HOLDER_ID: i64 = -1;

// Provisional presentation constants; each needs independent measurement.
const BLOCK_ENTITY_CENTER_HEIGHT: f32 = 0.49;
const TNT_FLASH_PERIOD_TICKS: i32 = 5;
const TNT_SWELL_TICKS: f32 = 10.0;
const TNT_SWELL_SCALE: f32 = 0.3;
const ROD_TIP_HEIGHT: f32 = 1.0;
const ROD_TIP_FORWARD: f32 = 0.6;
const ROD_TIP_RIGHT: f32 = 0.35;
const LEASH_ATTACH_HEIGHT: f32 = 0.7;

#[derive(Debug, Clone, PartialEq)]
pub enum BlockEntityKind {
    /// A falling block; the network block id comes from the display-block metadata.
    Falling { block_runtime_id: i32 },
    /// Primed TNT; the block visual resolves from the item registry.
    PrimedTnt { visual: ItemVisualRoute },
}

/// A block-model entity ready to draw with its retained world geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockEntityView {
    pub runtime_id: u64,
    pub kind: BlockEntityKind,
    /// World centre of the block.
    pub center: [f32; 3],
    /// What 32-bit rounding took from `center`, for drawing only.
    pub center_remainder: [f32; 3],
    /// Uniform scale, above 1 while primed TNT swells.
    pub scale: f32,
    /// White flash active this frame.
    pub flash: bool,
}

/// Retained block geometry whose visibility can change with a terrain upload.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockEntityCandidate {
    pub unique_id: i64,
    pub view: BlockEntityView,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RopeKind {
    FishingLine,
    Lead,
}

/// A rope between two world points; sag and width are the renderer's concern.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RopeView {
    pub kind: RopeKind,
    /// Runtime id of the actor holding a fishing rod; leads do not have an owner.
    pub owner_runtime_id: Option<u64>,
    /// Runtime id and interpolated feet of the actor a lead holds, whose light shades the lead.
    pub leashed: Option<(u64, [f32; 3])>,
    pub from: [f32; 3],
    pub to: [f32; 3],
}

fn interpolated(actor: &ActorSnapshot, alpha: f32) -> [f32; 3] {
    std::array::from_fn(|axis| {
        actor.previous_pose.position[axis]
            + (actor.position[axis] - actor.previous_pose.position[axis]) * alpha
    })
}

pub(super) fn metadata_i64(actor: &ActorSnapshot, key: u32) -> Option<i64> {
    match actor.metadata.get(&key)? {
        ActorMetadataValue::Long(value) => Some(*value),
        ActorMetadataValue::Int(value) => Some(i64::from(*value)),
        _ => None,
    }
}

/// Swell scale and flash for primed TNT with `fuse` ticks remaining (fractional between ticks).
#[must_use]
pub fn tnt_presentation(fuse: f32) -> (f32, bool) {
    let remaining = fuse.max(0.0);
    let swell = (1.0 - remaining / TNT_SWELL_TICKS).clamp(0.0, 1.0);
    let scale = 1.0 + swell.powi(4) * TNT_SWELL_SCALE;
    let flash = (remaining.floor() as i32 / TNT_FLASH_PERIOD_TICKS) % 2 == 0;
    (scale, flash)
}

impl ActorStore {
    /// Reports whether an owned fishing hook is currently tracked for a player.
    pub(crate) fn has_fishing_hook(&self, owner_unique_id: i64) -> bool {
        self.effect_members
            .ropes
            .iter()
            .filter_map(|runtime| self.actors.get(runtime))
            .any(|actor| {
                actor.entity_fact.native_class == NativeEntityClass::FishingHook
                    && metadata_i64(actor, ActorDataKey::Owner.wire_value())
                        == Some(owner_unique_id)
            })
    }

    /// The tracked actor `hook` caught, or `None` when `hook` is not a fishing hook.
    fn caught_actor(&self, hook: &ActorSnapshot) -> Option<&ActorSnapshot> {
        if hook.entity_fact.native_class != NativeEntityClass::FishingHook {
            return None;
        }
        metadata_i64(hook, ActorDataKey::Target.wire_value())
            .and_then(|id| self.actor_by_unique(id))
    }

    /// Whether [`Self::hold_caught_fishing_hooks`] places this actor on one it caught.
    pub(super) fn holds_fishing_hook(&self, runtime_id: u64) -> bool {
        self.actors
            .get(&runtime_id)
            .and_then(|hook| self.caught_actor(hook))
            .is_some_and(|caught| {
                !caught.is_spectator(self.facts.world_default_game_mode)
                    && caught.bounding_box().is_some()
            })
    }

    /// Holds each fishing hook that caught an actor at the top of that actor's box, turned as
    /// the actor is. A caught spectator removes the hook, and once the actor is gone the hook
    /// follows its own movement again.
    pub(super) fn hold_caught_fishing_hooks(&mut self) {
        let world_default = self.facts.world_default_game_mode;
        let holds = self
            .effect_members
            .ropes
            .iter()
            .filter_map(|runtime| {
                let hook = self.actors.get(runtime)?;
                let caught = self.caught_actor(hook)?;
                if caught.is_spectator(world_default) {
                    return Some((*runtime, None));
                }
                let (_, top) = caught.bounding_box()?;
                let [x, _, z] = caught.position;
                let feet = [x, top[1] - hook.network_position_offset(), z];
                Some((*runtime, Some((feet, caught.pitch, caught.yaw))))
            })
            .collect::<Vec<_>>();
        for (runtime, hold) in holds {
            let Some((feet, pitch, yaw)) = hold else {
                self.retire_actor(self.latest_sequence, runtime);
                continue;
            };
            if let Some(hook) = self.actors.get_mut(&runtime) {
                let mut state = hook.motion_state();
                state.hold(feet, pitch, yaw);
                hook.apply_motion_state(state);
                self.effect_members.collidable.update(hook);
            }
        }
    }

    /// Replaces `candidates` with every block actor's view and terrain-interlock visibility.
    pub(crate) fn block_entity_candidates_into(
        &self,
        partial_tick: f32,
        candidates: &mut Vec<BlockEntityCandidate>,
    ) {
        self.block_entity_candidates_at_into(partial_tick, web_time::Instant::now(), candidates);
    }

    fn block_entity_candidates_at_into(
        &self,
        partial_tick: f32,
        now: web_time::Instant,
        candidates: &mut Vec<BlockEntityCandidate>,
    ) {
        let alpha = partial_tick.clamp(0.0, 1.0);
        candidates.clear();
        candidates.extend(
            self.effect_members
                .blocks
                .iter()
                .filter_map(|runtime| self.actors.get(runtime))
                .filter_map(|actor| {
                    Some(BlockEntityCandidate {
                        unique_id: actor.unique_id,
                        view: self.block_entity_view(actor, alpha)?,
                        visible: actor.status.terrain_interlock.visible_at(now),
                    })
                }),
        );
    }

    /// [`Self::block_entity_candidates_into`] at `now`, as a new list.
    #[cfg(test)]
    pub(super) fn block_entity_candidates_at(
        &self,
        partial_tick: f32,
        now: web_time::Instant,
    ) -> Vec<BlockEntityCandidate> {
        let mut candidates = Vec::new();
        self.block_entity_candidates_at_into(partial_tick, now, &mut candidates);
        candidates
    }

    /// Falling blocks and primed TNT with interpolated centres.
    pub(crate) fn block_entities(&self, partial_tick: f32) -> Vec<BlockEntityView> {
        self.block_entities_at(partial_tick, web_time::Instant::now())
    }

    pub(super) fn block_entities_at(
        &self,
        partial_tick: f32,
        now: web_time::Instant,
    ) -> Vec<BlockEntityView> {
        let alpha = partial_tick.clamp(0.0, 1.0);
        self.effect_members
            .blocks
            .iter()
            .filter_map(|runtime| self.actors.get(runtime))
            .filter(|actor| actor.status.terrain_interlock.visible_at(now))
            .filter_map(|actor| self.block_entity_view(actor, alpha))
            .collect::<Vec<_>>()
    }

    fn block_entity_view(&self, actor: &ActorSnapshot, alpha: f32) -> Option<BlockEntityView> {
        let feet = interpolated(actor, alpha);
        let center = [feet[0], feet[1] + BLOCK_ENTITY_CENTER_HEIGHT, feet[2]];
        let center_remainder = actor.interpolated_position_remainder(alpha);
        match actor.entity_fact.native_class {
            NativeEntityClass::FallingBlock => {
                let ActorMetadataValue::Int(block) =
                    actor.metadata.get(&ActorDataKey::Variant.wire_value())?
                else {
                    return None;
                };
                Some(BlockEntityView {
                    runtime_id: actor.runtime_id,
                    kind: BlockEntityKind::Falling {
                        block_runtime_id: *block,
                    },
                    // The block's centre is its network position, half its scaled size up.
                    center: [feet[0], feet[1] + actor.network_position_offset(), feet[2]],
                    center_remainder,
                    scale: actor.render_scale(),
                    flash: false,
                })
            }
            NativeEntityClass::Tnt => {
                let fuse = match actor.metadata.get(&ActorDataKey::FuseTime.wire_value()) {
                    Some(ActorMetadataValue::Int(value)) => {
                        let elapsed = actor
                            .status
                            .age_ticks
                            .saturating_sub(actor.status.fuse_age_ticks);
                        Some(*value as f32 - (elapsed as f32 + alpha))
                    }
                    _ => None,
                };
                let (scale, flash) = fuse.map_or((1.0, false), tnt_presentation);
                Some(BlockEntityView {
                    runtime_id: actor.runtime_id,
                    kind: BlockEntityKind::PrimedTnt {
                        visual: self.items.visual_for_identifier(
                            NativeEntityClass::Tnt
                                .identifier()
                                .expect("pinned TNT identity"),
                        ),
                    },
                    center,
                    center_remainder,
                    scale,
                    flash,
                })
            }
            _ => None,
        }
    }

    /// Replaces `ropes` with fishing lines (owner rod tip to bobber) and leads (leashed mob to
    /// holder).
    pub(crate) fn ropes_into(&self, partial_tick: f32, ropes: &mut Vec<RopeView>) {
        let alpha = partial_tick.clamp(0.0, 1.0);
        ropes.clear();
        for runtime in &self.effect_members.ropes {
            let actor = &self.actors[runtime];
            if let Some(holder) = metadata_i64(actor, ActorDataKey::LeashHolder.wire_value())
                .filter(|holder| *holder != INVALID_LEASH_HOLDER_ID)
                .and_then(|holder| self.actor_by_unique(holder))
            {
                let attach = |actor: &ActorSnapshot| {
                    let position = interpolated(actor, alpha);
                    [position[0], position[1] + LEASH_ATTACH_HEIGHT, position[2]]
                };
                ropes.push(RopeView {
                    kind: RopeKind::Lead,
                    owner_runtime_id: None,
                    leashed: Some((actor.runtime_id, interpolated(actor, alpha))),
                    from: attach(actor),
                    to: attach(holder),
                });
            }
            let is_hook = actor.entity_fact.native_class == NativeEntityClass::FishingHook;
            if !is_hook {
                continue;
            }
            let Some(owner) = metadata_i64(actor, ActorDataKey::Owner.wire_value())
                .and_then(|id| self.actor_by_unique(id))
            else {
                continue;
            };
            let base = interpolated(owner, alpha);
            let yaw = owner.body_yaw.to_radians();
            let (sine, cosine) = yaw.sin_cos();
            ropes.push(RopeView {
                kind: RopeKind::FishingLine,
                owner_runtime_id: Some(owner.runtime_id),
                leashed: None,
                from: [
                    base[0] - sine * ROD_TIP_FORWARD + cosine * ROD_TIP_RIGHT,
                    base[1] + ROD_TIP_HEIGHT,
                    base[2] + cosine * ROD_TIP_FORWARD + sine * ROD_TIP_RIGHT,
                ],
                to: interpolated(actor, alpha),
            });
        }
    }

    /// [`Self::ropes_into`] as a new list.
    #[cfg(test)]
    pub(crate) fn ropes(&self, partial_tick: f32) -> Vec<RopeView> {
        let mut ropes = Vec::new();
        self.ropes_into(partial_tick, &mut ropes);
        ropes
    }

    pub(super) fn actor_by_unique(&self, unique_id: i64) -> Option<&ActorSnapshot> {
        self.actors.get(self.unique_to_runtime.get(&unique_id)?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use protocol::{
        ActorEvent, ActorKind, ActorMetadata, ActorMetadataUpdateEvent, ActorMetadataValue,
        ActorMoveEvent, ActorPositionOrigin, ActorRemoveEvent, GameModeUpdate, PlayerGameMode,
    };
    use protocol_ids::ActorDataKey;

    use super::*;

    const HOOK: u64 = 2;
    const CAUGHT: u64 = 3;
    const CAUGHT_UNIQUE_ID: i64 = 30;

    /// A hook in flight and a half-block-tall actor it has not caught yet, spawned by `target`.
    fn store_with_hook_and_target(
        target: impl FnOnce(protocol::ActorSpawnEvent) -> ActorEvent,
    ) -> ActorStore {
        let mut store = ActorStore::new(1, 0);
        let ActorEvent::Spawn(mut hook) = super::super::tests::spawn(HOOK, 20) else {
            unreachable!()
        };
        hook.kind = ActorKind::Entity {
            identifier: "minecraft:fishing_hook".into(),
        };
        hook.position = [0.0, 64.0, 0.0];
        store.apply(1, 1, ActorEvent::Spawn(hook));
        let ActorEvent::Spawn(mut caught) = super::super::tests::spawn(CAUGHT, CAUGHT_UNIQUE_ID)
        else {
            unreachable!()
        };
        caught.position = [4.0, 60.0, -2.0];
        caught.yaw = 90.0;
        caught.metadata = Arc::from([ActorMetadata {
            key: ActorDataKey::Height.wire_value(),
            value: ActorMetadataValue::Float(0.5),
        }]);
        store.apply(1, 2, target(caught));
        store
    }

    /// Points the hook's `key` metadata at the actor with `unique_id`.
    fn link_hook(store: &mut ActorStore, sequence: u64, key: ActorDataKey, unique_id: i64) {
        store.apply(
            1,
            sequence,
            ActorEvent::Metadata(ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: HOOK,
                metadata: Arc::from([ActorMetadata {
                    key: key.wire_value(),
                    value: ActorMetadataValue::Long(unique_id),
                }]),
                properties: Arc::from([]),
                tick: 0,
            }),
        );
    }

    fn catch(store: &mut ActorStore, sequence: u64) {
        link_hook(store, sequence, ActorDataKey::Target, CAUGHT_UNIQUE_ID);
    }

    fn move_to(
        store: &mut ActorStore,
        sequence: u64,
        runtime_id: u64,
        position: [f32; 3],
        teleported: bool,
    ) {
        store.apply(
            1,
            sequence,
            ActorEvent::Move(ActorMoveEvent {
                dimension: 0,
                runtime_id,
                position: position.map(Some),
                position_origin: ActorPositionOrigin::Feet,
                pitch: None,
                yaw: None,
                head_yaw: None,
                on_ground: None,
                teleported,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: Default::default(),
            }),
        );
    }

    #[test]
    fn a_fishing_hook_stays_on_top_of_the_moving_actor_it_caught() {
        let mut store = store_with_hook_and_target(ActorEvent::Spawn);
        store.advance_interpolation_ticks(1);
        assert_eq!(store.get(HOOK).unwrap().position, [0.0, 64.0, 0.0]);

        catch(&mut store, 3);
        store.advance_interpolation_ticks(1);
        let hook = store.get(HOOK).unwrap();
        assert_eq!(hook.previous_pose.position, [0.0, 64.0, 0.0]);
        assert_eq!(hook.position, [4.0, 60.5, -2.0]);
        assert_eq!(hook.yaw, 90.0);

        // The server's own hook position does not pull the hook off the actor.
        move_to(&mut store, 4, CAUGHT, [10.0, 63.0, 1.0], false);
        move_to(&mut store, 5, HOOK, [4.0, 60.4, -2.0], false);
        for _ in 0..3 {
            store.advance_interpolation_ticks(1);
            let [x, y, z] = store.get(CAUGHT).unwrap().position;
            assert_eq!(store.get(HOOK).unwrap().position, [x, y + 0.5, z]);
        }
        assert_eq!(store.get(HOOK).unwrap().position, [10.0, 63.5, 1.0]);
    }

    #[test]
    fn a_server_teleport_moves_neither_a_caught_fishing_hook_nor_its_line() {
        const HELD: [f32; 3] = [4.0, 60.5, -2.0];
        const SERVER: [f32; 3] = [20.0, 70.0, 5.0];
        let mut store = store_with_hook_and_target(ActorEvent::Spawn);
        store.apply(1, 3, super::super::tests::spawn(4, 40));
        link_hook(&mut store, 4, ActorDataKey::Owner, 40);
        catch(&mut store, 5);
        store.advance_interpolation_ticks(2);

        move_to(&mut store, 6, HOOK, SERVER, true);
        for tick in 0..2 {
            let hook = store.get(HOOK).unwrap();
            assert_eq!(hook.previous_pose.position, HELD, "tick {tick}");
            assert_eq!(hook.position, HELD, "tick {tick}");
            let ropes = store.ropes(0.5);
            assert_eq!(ropes.len(), 1, "tick {tick}");
            assert_eq!(ropes[0].to, HELD, "tick {tick}");
            store.advance_interpolation_ticks(1);
        }

        // Once released, the hook goes to the position the server sent meanwhile.
        store.apply(
            1,
            7,
            ActorEvent::Remove(ActorRemoveEvent {
                dimension: 0,
                unique_id: CAUGHT_UNIQUE_ID,
            }),
        );
        store.advance_interpolation_ticks(1);
        assert_eq!(store.get(HOOK).unwrap().position, SERVER);
    }

    #[test]
    fn a_fishing_hook_moves_on_from_where_the_actor_it_caught_disappeared() {
        let mut store = store_with_hook_and_target(ActorEvent::Spawn);
        catch(&mut store, 3);
        store.advance_interpolation_ticks(1);
        store.apply(
            1,
            4,
            ActorEvent::Remove(ActorRemoveEvent {
                dimension: 0,
                unique_id: CAUGHT_UNIQUE_ID,
            }),
        );
        store.advance_interpolation_ticks(2);
        assert_eq!(store.get(HOOK).unwrap().position, [4.0, 60.5, -2.0]);

        move_to(&mut store, 5, HOOK, [4.0, 57.5, -2.0], false);
        store.advance_interpolation_ticks(3);
        assert_eq!(store.get(HOOK).unwrap().position, [4.0, 57.5, -2.0]);
    }

    #[test]
    fn catching_a_spectator_removes_the_fishing_hook() {
        for (mode, kept) in [
            (PlayerGameMode::Survival, true),
            (PlayerGameMode::Spectator, false),
        ] {
            let mut store = store_with_hook_and_target(|mut spawn| {
                spawn.kind = ActorKind::Player {
                    uuid: [3; 16],
                    username: "caught".into(),
                };
                ActorEvent::PlayerSpawn {
                    spawn,
                    game_mode: GameModeUpdate::Explicit(mode),
                }
            });
            catch(&mut store, 3);
            store.advance_interpolation_ticks(1);
            assert_eq!(store.get(HOOK).is_some(), kept, "{mode:?}");
        }
    }

    #[test]
    fn tnt_flashes_in_alternating_bands_and_swells_only_at_the_end() {
        assert_eq!(tnt_presentation(80.0).0, 1.0);
        assert!(tnt_presentation(80.0).1 != tnt_presentation(75.0).1);
        assert!(tnt_presentation(2.0).0 > 1.0);
        assert!(tnt_presentation(2.0).0 <= 1.0 + TNT_SWELL_SCALE);
        assert_eq!(tnt_presentation(-3.0), tnt_presentation(0.0));
    }

    #[test]
    fn fishing_line_starts_from_the_players_right_hand() {
        let mut store = ActorStore::new(1, 0);
        let ActorEvent::Spawn(mut owner) = super::super::tests::spawn(1, 10) else {
            unreachable!()
        };
        owner.kind = ActorKind::Player {
            uuid: [1; 16],
            username: "owner".into(),
        };
        owner.position = [0.0; 3];
        owner.body_yaw = 0.0;
        store.apply(1, 1, ActorEvent::Spawn(owner));

        let ActorEvent::Spawn(mut hook) = super::super::tests::spawn(2, 20) else {
            unreachable!()
        };
        hook.kind = ActorKind::Entity {
            identifier: "minecraft:fishing_hook".into(),
        };
        hook.position = [0.0; 3];
        hook.metadata = Arc::from([ActorMetadata {
            key: ActorDataKey::Owner.wire_value(),
            value: ActorMetadataValue::Long(10),
        }]);
        store.apply(1, 2, ActorEvent::Spawn(hook));

        let ropes = store.ropes(0.0);
        assert_eq!(ropes.len(), 1);
        assert_eq!(ropes[0].kind, RopeKind::FishingLine);
        assert_eq!(ropes[0].owner_runtime_id, Some(1));
        assert_eq!(
            ropes[0].from,
            [ROD_TIP_RIGHT, ROD_TIP_HEIGHT, ROD_TIP_FORWARD]
        );
        assert_eq!(ropes[0].leashed, None);
    }

    #[test]
    fn lead_names_the_leashed_actor_and_its_feet() {
        let mut store = ActorStore::new(1, 0);
        let ActorEvent::Spawn(mut holder) = super::super::tests::spawn(1, 10) else {
            unreachable!()
        };
        holder.position = [4.0, 0.0, 0.0];
        store.apply(1, 1, ActorEvent::Spawn(holder));
        let ActorEvent::Spawn(mut leashed) = super::super::tests::spawn(2, 20) else {
            unreachable!()
        };
        leashed.position = [1.0, 2.0, 3.0];
        leashed.metadata = Arc::from([ActorMetadata {
            key: ActorDataKey::LeashHolder.wire_value(),
            value: ActorMetadataValue::Long(10),
        }]);
        store.apply(1, 2, ActorEvent::Spawn(leashed));

        let ropes = store.ropes(0.0);
        assert_eq!(ropes.len(), 1);
        assert_eq!(ropes[0].kind, RopeKind::Lead);
        assert_eq!(ropes[0].leashed, Some((2, [1.0, 2.0, 3.0])));
        assert_eq!(ropes[0].from, [1.0, 2.0 + LEASH_ATTACH_HEIGHT, 3.0]);
    }
}

#[cfg(test)]
mod allocation_tests {
    use super::*;

    #[test]
    fn rope_views_allocate_nothing_without_matching_actors() {
        let mut store = ActorStore::new(1, 0);
        for runtime in 1..=512 {
            store.apply(
                1,
                runtime,
                super::super::tests::spawn(runtime, runtime as i64),
            );
        }
        let (ropes, allocations) = test_alloc::count(|| store.ropes(0.5));
        assert!(ropes.is_empty());
        assert_eq!(allocations, 0);
        println!("512 unrelated actors: rope-view allocations={allocations}");
    }
}
