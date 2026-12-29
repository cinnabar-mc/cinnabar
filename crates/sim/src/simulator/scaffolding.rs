use crate::{
    Aabb, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery, CollisionWorld,
    ProvenancedCollider, WorldQueryError,
};

use serde::{Deserialize, Serialize};

use super::{
    MovementEnvironment, MovementInput, PlayerState, TickResult, environment::SampledEnvironment,
};

/// How far below a scaffolding top the feet may sit and still stand on it.
const TOP_TOLERANCE: f32 = 1.0e-6;
/// Vertical speed of both the held-jump ascent and the descent through a climbable block.
pub(super) const CLIMB_SPEED: f64 = 0.15_f32 as f64;

/// Block-climber flags of the body footprint, measured after every tick's
/// move from the layer at the feet and the layer below it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ClimberContact {
    /// Scaffolding at the feet layer (`InScaffolding`).
    pub inside: bool,
    /// Scaffolding at the layer below the feet (`OverScaffolding`).
    pub over: bool,
    /// A climbable block at the feet layer (`InAscendingBlock`).
    pub ascending: bool,
    /// A climbable block at the layer below the feet (`OverDescendingBlock`),
    /// which a descent request sinks through.
    pub over_descending: bool,
    /// The first climbable block found below the feet is powder snow, which
    /// keeps the fall distance the climber otherwise clears.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub over_descending_snow: bool,
}

impl ClimberContact {
    /// Whether the descent action sinks through this contact's descending block.
    pub(super) fn descends(self, input: &MovementInput) -> bool {
        descends_through_block(input, self.over_descending)
    }

    /// Whether any of the four contact flags is set.
    fn any(self) -> bool {
        self.inside || self.over || self.ascending || self.over_descending
    }

    /// Publishes the four contact flags as measured.
    fn publish(self, environment: &mut MovementEnvironment) {
        environment.in_scaffolding = self.inside;
        environment.over_scaffolding = self.over;
        environment.in_ascending_block = self.ascending;
        environment.over_descending_block = self.over_descending;
        environment.climber_unsampled = false;
    }
}

/// Vanilla's descent action: the input mode's descent request over a
/// climbable block (`OverDescendingBlock`) sinks through it, including while
/// riding. Inputs without a captured request use the sneak state.
#[must_use]
pub fn descends_through_block(input: &MovementInput, over_descending_block: bool) -> bool {
    input.descent_request.unwrap_or(input.sneaking) && over_descending_block
}

/// Runs the block climber after the tick's move, as vanilla does, and retains
/// its contact for the next tick's descent action, climb jump and gravity.
/// `start` is the contact the tick began with; an immobile tick's descent
/// action reads it. Cells without usable facts count as neither scaffolding
/// nor support. As an untraced recovery policy, unavailable origins and failed
/// scans other than missing block data publish the retained contact; a spectator, or such a tick without
/// retained contact, is unsampled. Identity conflicts still reject the tick,
/// including conflicts discovered after movement.
pub(super) fn finish_tick(
    world: &(impl CollisionWorld + ?Sized),
    state: &mut PlayerState,
    input: &MovementInput,
    start: Option<ClimberContact>,
    result: &mut TickResult,
) -> Result<(), WorldQueryError> {
    result.environment.climber_unsampled = true;
    if input.terrain_wait {
        return Ok(());
    }
    if input.spectator {
        state.climber = None;
        state.on_climbable = false;
        return Ok(());
    }
    // The climber reads the resolved collision faces, not a box rebuilt
    // around the rounded feet.
    let measured = measure(
        world,
        state.position,
        state.collision_box(state.hitbox_height(*input)),
        input,
        &mut result.world_identity,
    )?;
    if input.immobile {
        result.environment.descending_through_block = start
            .or(measured.map(|(contact, _)| contact))
            .is_some_and(|contact| contact.descends(input));
    }
    if let Some((contact, feet_climbable)) = measured {
        state.climber = Some(contact);
        state.on_climbable = feet_climbable;
    }
    if let Some(contact) = state.climber {
        contact.publish(&mut result.environment);
        // Climbing contact clears the fall distance, except over powder snow.
        if contact.any() && !contact.over_descending_snow {
            state.fall_distance = 0.0;
        }
    }
    Ok(())
}

/// Measures climber contact and feet-cell climbability at `feet`, merging the
/// reads into `identity`. Unreadable terrain leaves both unmeasured; identity
/// conflicts propagate.
fn measure(
    world: &(impl CollisionWorld + ?Sized),
    feet: crate::Vec3,
    player: Aabb,
    input: &MovementInput,
    identity: &mut crate::WorldCollisionIdentity,
) -> Result<Option<(ClimberContact, bool)>, WorldQueryError> {
    let mut sampled = SampledEnvironment::unsampled(identity.clone());
    let measured = match world.ensure_movement_origin(feet) {
        Ok(())
        | Err(WorldQueryError::UnloadedChunk(_) | WorldQueryError::UnknownRuntimeId { .. }) => {
            sample_climber(world, player, input.can_stand_on_snow, &mut sampled).and_then(
                |contact| {
                    let feet_climbable =
                        feet_climbable(world, feet, player, input.can_stand_on_snow, &mut sampled)?;
                    Ok((contact, feet_climbable))
                },
            )
        }
        Err(error) => Err(error),
    };
    match measured {
        Ok(measured) => {
            *identity = sampled.identity;
            Ok(Some(measured))
        }
        Err(
            error @ (WorldQueryError::RegistryIdentityMismatch
            | WorldQueryError::ChunkRevisionConflict { .. }),
        ) => Err(error),
        Err(_) => Ok(None),
    }
}

/// Checks only the cell under the actor's position at the feet of its collision box.
/// A cell without usable facts counts as unclimbable.
fn feet_climbable(
    world: &(impl CollisionWorld + ?Sized),
    feet: crate::Vec3,
    player: Aabb,
    can_stand_on_snow: bool,
    sampled: &mut SampledEnvironment,
) -> Result<bool, WorldQueryError> {
    let floor = |value: f64| (value as f32).floor() as i32;
    let cell = [floor(feet.x), layers(player).0, floor(feet.z)];
    Ok(readable(primary(world, sampled, cell))?
        .is_some_and(|facts| facts.flags.climbable_for(can_stand_on_snow)))
}

/// Scaffolding and climbable-block facts of one footprint layer.
#[derive(Debug, Clone, Copy, Default)]
struct LayerContact {
    scaffolding: bool,
    climbable: bool,
    /// The first climbable block found is powder snow.
    snow: bool,
}

/// Feet layer and the layer below it, from the box's float feet height.
fn layers(player: Aabb) -> (i32, i32) {
    let feet = player.min.y as f32;
    (feet.floor() as i32, (feet - 1.0).floor() as i32)
}

/// Scans the footprint at the feet layer and the layer below it, as the block
/// climber does every tick. A climbable block is scaffolding that rests on a
/// block other than air or water, or powder snow for a wearer who can stand on
/// it. A cell without usable facts counts as neither; fresh reads merge into
/// the tick identity, and identity conflicts fail the scan.
pub(super) fn sample_climber(
    world: &(impl CollisionWorld + ?Sized),
    player: Aabb,
    can_stand_on_snow: bool,
    sampled: &mut SampledEnvironment,
) -> Result<ClimberContact, WorldQueryError> {
    let (feet, below) = layers(player);
    let at_feet = scan_layer(world, player, feet, Some(can_stand_on_snow), sampled)?;
    let under = scan_layer(world, player, below, Some(can_stand_on_snow), sampled)?;
    Ok(ClimberContact {
        inside: at_feet.scaffolding,
        over: under.scaffolding,
        ascending: at_feet.climbable,
        over_descending: under.climbable,
        over_descending_snow: under.snow,
    })
}

/// Whether scaffolding occupies the feet layer, without the climbable-block
/// reads that only the movement tick needs.
pub(super) fn sample_feet_scaffolding(
    world: &(impl CollisionWorld + ?Sized),
    player: Aabb,
    sampled: &mut SampledEnvironment,
) -> Result<bool, WorldQueryError> {
    let (feet, _) = layers(player);
    Ok(scan_layer(world, player, feet, None, sampled)?.scaffolding)
}

/// Scans every footprint column of one layer until both facts are known.
/// `climber` carries the snow-standing capability when climbable blocks are
/// wanted; scaffolding support is read only for scaffold cells.
fn scan_layer(
    world: &(impl CollisionWorld + ?Sized),
    player: Aabb,
    y: i32,
    climber: Option<bool>,
    sampled: &mut SampledEnvironment,
) -> Result<LayerContact, WorldQueryError> {
    let floor = |value: f64| (value as f32).floor() as i32;
    let mut contact = LayerContact::default();
    for x in floor(player.min.x)..=floor(player.max.x) {
        for z in floor(player.min.z)..=floor(player.max.z) {
            let Some(facts) = readable(primary(world, sampled, [x, y, z]))? else {
                continue;
            };
            let flags = facts.flags;
            let scaffolding = flags.contains(BlockPhysicsFlags::SCAFFOLDING);
            contact.scaffolding |= scaffolding;
            if let Some(can_stand_on_snow) = climber
                && !contact.climbable
            {
                contact.snow = can_stand_on_snow && flags.contains(BlockPhysicsFlags::POWDER_SNOW);
                contact.climbable = contact.snow
                    || (scaffolding
                        && readable(rests_on_support(world, sampled, [x, y - 1, z]))?
                            .unwrap_or(false));
            }
            if contact.scaffolding && (contact.climbable || climber.is_none()) {
                return Ok(contact);
            }
        }
    }
    Ok(contact)
}

/// Treats a cell without usable facts (an unknown runtime ID or an unloaded
/// chunk) as absent; identity conflicts and other failures still propagate.
fn readable<T>(result: Result<T, WorldQueryError>) -> Result<Option<T>, WorldQueryError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(WorldQueryError::UnknownRuntimeId { .. } | WorldQueryError::UnloadedChunk(_)) => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Reads a primary block through this tick's cache, merging a fresh read's identity.
pub(super) fn primary(
    world: &(impl CollisionWorld + ?Sized),
    sampled: &mut SampledEnvironment,
    block: [i32; 3],
) -> Result<crate::BlockPhysicsFacts, WorldQueryError> {
    let (facts, fresh) = sampled.primary(world, block)?;
    if let Some(fresh) = fresh {
        sampled.identity.merge_in_place(&fresh)?;
    }
    Ok(facts)
}

/// Whether the block under a scaffold is anything but air or (flowing) water.
fn rests_on_support(
    world: &(impl CollisionWorld + ?Sized),
    sampled: &mut SampledEnvironment,
    block: [i32; 3],
) -> Result<bool, WorldQueryError> {
    let facts = primary(world, sampled, block)?;
    let water = facts.flags.contains(BlockPhysicsFlags::WATER)
        && !matches!(
            facts.surface_response,
            crate::SurfaceResponse::BubbleUp | crate::SurfaceResponse::BubbleDown
        );
    let air = match world.primary_is_air(block)? {
        Some(air) => {
            sampled.identity.merge_in_place(&air.identity)?;
            air.value
        }
        // Without material identity, air is the bare passable fact set.
        None => facts.flags == BlockPhysicsFlags::PASSABLE,
    };
    Ok(!air && !water)
}

/// The contextual collision a player's next move resolves against when its
/// `player` box starts where it is now: the same scaffolding and powder-snow
/// rules as the tick's own move. The descent action reads the retained climber
/// contact, or a fresh measurement of `player` when none is retained, and
/// powder snow reads the retained fall distance, which a descent clears.
/// Vanilla's closest-space push reads the mover's contextual shapes the same
/// way, so a body inside scaffolding or sinking powder snow overlaps nothing.
pub fn mover_collision_boxes_with_provenance(
    world: &(impl CollisionWorld + ?Sized),
    state: &PlayerState,
    input: &MovementInput,
    player: Aabb,
    query: Aabb,
) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
    let mut identity = crate::WorldCollisionIdentity::new(world.registry_identity(), [])?;
    let contact = match state.climber {
        Some(contact) => contact,
        None => {
            let mut sampled = SampledEnvironment::unsampled(identity);
            let contact = sample_climber(world, player, input.can_stand_on_snow, &mut sampled)?;
            identity = sampled.identity;
            contact
        }
    };
    let descending = contact.descends(input);
    let fall_distance = if descending { 0.0 } else { state.fall_distance };
    let mut colliders = ScaffoldingView::new(world, player, descending)
        .with_powder_snow(fall_distance, input.can_stand_on_snow)
        .collision_boxes_with_provenance(query)?;
    colliders.identity = identity.merge(&colliders.identity)?;
    Ok(colliders)
}

/// A mover's contextual collision: scaffolding is solid only under the feet
/// of a player not descending through it, a falling block only under the feet,
/// and powder snow collides as [`super::powder_snow::collision_shape`] decides.
pub(super) struct ScaffoldingView<'a, W: ?Sized> {
    inner: &'a W,
    player: Aabb,
    descending: bool,
    powder_snow: super::powder_snow::PowderSnowStance,
}

impl<'a, W: CollisionWorld + ?Sized> ScaffoldingView<'a, W> {
    /// Retains the pre-move box used by the native contextual collision query.
    /// Powder snow stays passable until [`Self::with_powder_snow`] supplies
    /// the mover's fall distance and snow-standing capability.
    pub(super) const fn new(inner: &'a W, player: Aabb, descending: bool) -> Self {
        Self {
            inner,
            player,
            descending,
            powder_snow: super::powder_snow::PowderSnowStance {
                feet_y: player.min.y,
                descending,
                fall_distance: 0.0,
                can_stand_on_snow: false,
            },
        }
    }

    /// Adds the mover facts powder snow's collision reads.
    pub(super) const fn with_powder_snow(
        mut self,
        fall_distance: f32,
        can_stand_on_snow: bool,
    ) -> Self {
        self.powder_snow.fall_distance = fall_distance;
        self.powder_snow.can_stand_on_snow = can_stand_on_snow;
        self
    }
}

impl<W: CollisionWorld + ?Sized> CollisionWorld for ScaffoldingView<'_, W> {
    fn registry_identity(&self) -> crate::CollisionRegistryIdentity {
        self.inner.registry_identity()
    }

    /// Preserves the underlying terrain availability requirement for movement origins.
    fn ensure_movement_origin(&self, feet: crate::Vec3) -> Result<(), WorldQueryError> {
        self.inner.ensure_movement_origin(feet)
    }

    fn begin_tick(&self, tick: u64) {
        self.inner.begin_tick(tick);
    }

    fn moved_slime(
        &self,
        query: Aabb,
    ) -> Result<Option<CollisionQuery<Vec<Aabb>>>, WorldQueryError> {
        self.inner.moved_slime(query)
    }

    fn is_near_absent_column(&self, volume: Aabb) -> bool {
        self.inner.is_near_absent_column(volume)
    }

    fn actor_ejection_limit(&self, mover: crate::ActorMover, body: Aabb) -> [f32; 3] {
        self.inner.actor_ejection_limit(mover, body)
    }

    fn actor_boxes(&self, mover: crate::ActorMover, query: Aabb) -> Vec<Aabb> {
        self.inner.actor_boxes(mover, query)
    }

    fn is_one_way(&self, runtime_id: u64) -> bool {
        self.inner.is_one_way(runtime_id)
    }

    fn raises_occupant(&self, runtime_id: u64) -> bool {
        self.inner.raises_occupant(runtime_id)
    }

    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let colliders = self.collision_boxes_with_provenance(query)?;
        Ok(CollisionQuery {
            value: colliders
                .value
                .into_iter()
                .map(|collider| collider.aabb)
                .collect(),
            identity: colliders.identity,
        })
    }

    /// Keeps source cells attached to the contextual collision shapes.
    fn collision_boxes_with_provenance(
        &self,
        query: Aabb,
    ) -> Result<CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
        let colliders = self.inner.collision_boxes_for_mover(query)?;
        let crate::MoverColliders {
            colliders: candidates,
            powder_snow,
            falling_blocks,
        } = colliders.value;
        let mut kept = Vec::with_capacity(candidates.len() + powder_snow.len());
        let mut identity = colliders.identity;
        for collider in candidates {
            let bounds = collider.aabb;
            let solid_top = !self.descending
                && self.player.min.y as f32 >= bounds.max.y as f32 - TOP_TOLERANCE
                && self.player.max.x > bounds.min.x
                && self.player.min.x < bounds.max.x
                && self.player.max.z > bounds.min.z
                && self.player.min.z < bounds.max.z;
            if !solid_top && let Some(block) = collider.block {
                let has_scaffolding = match collider.cell_has_scaffolding {
                    Some(value) => value,
                    None => {
                        let sample = self.inner.block_physics(block)?;
                        identity.merge_in_place(&sample.identity)?;
                        sample
                            .layers
                            .iter()
                            .any(|facts| facts.flags.contains(BlockPhysicsFlags::SCAFFOLDING))
                    }
                };
                if has_scaffolding {
                    continue;
                }
            }
            kept.push(collider);
        }
        for block in powder_snow {
            if let Some(aabb) = super::powder_snow::collision_shape(block, self.powder_snow)
                && aabb.intersects(query)
            {
                kept.push(ProvenancedCollider {
                    aabb,
                    block: Some(block),
                    runtime_id: None,
                    cell_has_scaffolding: Some(false),
                });
            }
        }
        kept.extend(
            falling_blocks
                .into_iter()
                .filter(|bounds| bounds.max.y as f32 <= self.player.min.y as f32)
                .map(|aabb| ProvenancedCollider {
                    aabb,
                    block: None,
                    runtime_id: None,
                    cell_has_scaffolding: Some(false),
                }),
        );
        Ok(CollisionQuery {
            value: kept,
            identity,
        })
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        self.inner.block_physics(block)
    }

    fn primary_is_air(
        &self,
        block: [i32; 3],
    ) -> Result<Option<CollisionQuery<bool>>, WorldQueryError> {
        self.inner.primary_is_air(block)
    }
}

#[cfg(test)]
#[path = "scaffolding_tests.rs"]
mod tests;

#[cfg(test)]
mod review_tests {
    use super::*;
    struct Conflicting;
    impl CollisionWorld for Conflicting {
        fn collision_boxes(
            &self,
            _query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Ok(CollisionQuery::synthetic(vec![]))
        }
        fn collision_boxes_with_provenance(
            &self,
            _query: Aabb,
        ) -> Result<CollisionQuery<Vec<crate::ProvenancedCollider>>, WorldQueryError> {
            Ok(CollisionQuery::synthetic(vec![
                crate::ProvenancedCollider {
                    aabb: Aabb::new(crate::Vec3::ZERO, crate::Vec3::ONE),
                    block: Some([0; 3]),
                    runtime_id: None,
                    cell_has_scaffolding: None,
                },
            ]))
        }
        fn block_physics(&self, _block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
            let mut identity = CollisionQuery::synthetic(()).identity;
            identity.registry.preg_sha256 = [1; 32];
            Ok(BlockPhysicsSample {
                identity,
                layers: Box::new([crate::BlockPhysicsFacts {
                    friction: 0.6,
                    horizontal_speed_factor: 1.0,
                    vertical_speed_factor: 1.0,
                    fluid_height_blocks: 0.0,
                    flags: BlockPhysicsFlags::SCAFFOLDING,
                    surface_response: crate::SurfaceResponse::None,
                }]),
            })
        }
    }
    #[test]
    fn review_scaffolding_classification_must_share_collision_identity() {
        let player = Aabb::player_at(crate::Vec3::new(0.5, 0.0, 0.5));
        let view = ScaffoldingView::new(&Conflicting, player, true);
        assert!(matches!(
            view.collision_boxes(player),
            Err(WorldQueryError::RegistryIdentityMismatch)
        ));
    }
}
