//! Block-inside effects: the stuck-block move slowdown, standing on slime or
//! honey, and the post-move honey and bubble-column velocity changes.

use crate::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, CollisionWorld, PlayerState, SurfaceResponse, Vec3,
    WorldCollisionIdentity, WorldQueryError,
};

use super::{
    MovementInput, MovementMode,
    environment::{self, SampledEnvironment, StuckContact},
};

pub(super) const COBWEB: [f32; 3] = [0.25, 0.05, 0.25];
const WEAVING_COBWEB: [f32; 3] = [0.5, 0.25, 0.5];
/// Height below the feet at which a body looks for the block it stands on.
const STAND_ON_DEPTH: f32 = 0.2;
/// Standing on slime or honey damps horizontal velocity below this vertical speed.
const STAND_ON_MAX_VERTICAL: f32 = 0.1;
/// Restitution ignores descents below the ordinary gravity step.
const MIN_REBOUND_SPEED: f32 = 0.080_000_12;
const BED_RESTITUTION: f32 = 0.75;
pub(super) const HONEY_HORIZONTAL: f32 = 0.4;
pub(super) const HONEY_MIN_VERTICAL: f32 = -0.12;
/// Per-cell bubble-column impulse: (step, limit) at the surface, then inside the column.
pub(super) const BUBBLE_UP: [(f32, f32); 2] = [(0.1, 1.8), (0.06, 0.7)];
pub(super) const BUBBLE_DOWN: [(f32, f32); 2] = [(-0.03, -0.9), (-0.03, -0.3)];

/// The contact that slows this tick's move: what the last tick left, or `sampled` after none.
pub(super) fn entry_contact(
    left: Option<StuckContact>,
    sampled: StuckContact,
    input: &MovementInput,
) -> StuckContact {
    left.unwrap_or_else(|| held_contact(sampled, input))
}

/// The contact a tick leaves for the next move. Creative flight sheds it by the travel of the tick
/// that touched the blocks, so the tick that starts a flight still leaves it behind.
fn held_contact(contact: StuckContact, input: &MovementInput) -> StuckContact {
    if input.travel() == MovementMode::Flying && input.creative_flight {
        StuckContact::default()
    } else {
        contact
    }
}

/// This tick's move multiplier from the blocks the body is stuck in.
pub(super) fn stuck_multiplier(contact: StuckContact, input: &MovementInput) -> Option<[f32; 3]> {
    if input.no_clip {
        return None;
    }
    let other = contact.other();
    if !contact.cobweb {
        return other;
    }
    // Weaving eases a web alone, never one shared with powder snow or a berry bush.
    if input.effects.weaving && other.is_none() {
        return Some(WEAVING_COBWEB);
    }
    Some(environment::merge_stuck(other, COBWEB))
}

/// Scales the move request; the caller zeroes velocity once the move resolves.
pub(super) fn slow_request(velocity: &mut Vec3, multiplier: [f32; 3]) {
    velocity.x = f64::from(velocity.x as f32 * multiplier[0]);
    velocity.y = f64::from(velocity.y as f32 * multiplier[1]);
    velocity.z = f64::from(velocity.z as f32 * multiplier[2]);
}

/// The block a downward collision landed on.
pub(super) fn landing_surface(
    world: &impl CollisionWorld,
    support: Option<[i32; 3]>,
    sampled: &mut SampledEnvironment,
    identity: &mut WorldCollisionIdentity,
) -> Result<SurfaceResponse, WorldQueryError> {
    let Some(block) = support else {
        return Ok(SurfaceResponse::None);
    };
    let support = environment::sample_primary(world, block, &mut sampled.block_samples)?;
    identity.merge_in_place(&support.identity)?;
    Ok(support.value.surface_response)
}

/// Vertical velocity a collision at `impact_speed` leaves, before drag and gravity. The block and
/// the actor's own bounciness compete, and the higher rebound wins. Honey cancels both.
pub(super) fn rebound(surface: SurfaceResponse, impact_speed: f64, input: &MovementInput) -> f64 {
    let descent = impact_speed as f32;
    if input.sneaking || (descent < 0.0 && descent > -MIN_REBOUND_SPEED) {
        return 0.0;
    }
    let reflected = input
        .vertical_physics
        .reflected(impact_speed, input.sneaking);
    if descent >= 0.0 {
        return reflected;
    }
    match surface {
        SurfaceResponse::Slime | SurfaceResponse::MovedSlime => reflected.max(-impact_speed),
        SurfaceResponse::Bed => reflected.max(f64::from(-BED_RESTITUTION * descent)),
        SurfaceResponse::Honey => reflected.min(0.0),
        _ => reflected,
    }
}

/// Damps horizontal velocity on slime or honey, unless sneaking.
fn stand_on(velocity: &mut Vec3, surface: SurfaceResponse, sneaking: bool) {
    let vertical = velocity.y as f32;
    if sneaking
        || vertical >= STAND_ON_MAX_VERTICAL
        || !matches!(surface, SurfaceResponse::Slime | SurfaceResponse::Honey)
    {
        return;
    }
    let factor = vertical.abs() * 0.2 + 0.4;
    velocity.x = f64::from(velocity.x as f32 * factor);
    velocity.z = f64::from(velocity.z as f32 * factor);
}

/// Applies the geyser lift, then bubble-column and honey velocity changes for every cell the moved
/// body is inside, in x, y, z cell order, then the damping of the block it stands
/// on, merging fresh reads into `identity`.
pub(super) fn after_move(
    world: &impl CollisionWorld,
    player: Aabb,
    next: &mut PlayerState,
    input: &MovementInput,
    sampled: &mut SampledEnvironment,
    identity: &mut WorldCollisionIdentity,
) -> Result<(), WorldQueryError> {
    if input.effects.geyser_boost && input.travel() != MovementMode::Flying {
        super::geyser::lift(world, player, &mut next.velocity);
    }
    let velocity = &mut next.velocity;
    let (low, high) = environment::inside_cells(player)?;
    let was_in_water = sampled.movement.in_water;
    let mut stuck = StuckContact::default();
    let mut honey_cells = 0;
    let mut sliding_on_honey = false;
    let mut vertical = velocity.y as f32;
    for x in low[0]..=high[0] {
        for y in low[1]..=high[1] {
            for z in low[2]..=high[2] {
                let cell = primary(world, sampled, identity, [x, y, z])?;
                stuck.merge(sampled.stuck_contact(world, [x, y, z])?);
                let impulses = match cell.surface_response {
                    SurfaceResponse::Honey => {
                        honey_cells += 1;
                        sliding_on_honey |= honey_slide(player, [x, y, z]);
                        continue;
                    }
                    SurfaceResponse::BubbleUp => BUBBLE_UP,
                    SurfaceResponse::BubbleDown => BUBBLE_DOWN,
                    _ => continue,
                };
                // Ability flight ignores bubble columns.
                if input.travel() == MovementMode::Flying
                    || !cell.flags.contains(BlockPhysicsFlags::WATER)
                {
                    continue;
                }
                let above = is_air(world, sampled, identity, [x, y + 1, z])?;
                let (step, limit) = impulses[usize::from(!above)];
                let pushed = vertical + step;
                vertical = if step > 0.0 {
                    pushed.min(limit)
                } else {
                    pushed.max(limit)
                };
                next.fall_distance = 0.0;
            }
        }
    }
    if let Some(terrain) = next.replayed_terrain {
        stuck.bush = terrain.bush;
    }
    next.terrain.bush = stuck.bush;
    let held = held_contact(stuck, input);
    if stuck_multiplier(held, input).is_some() {
        next.fall_distance = 0.0;
    }
    next.stuck = Some(held);
    velocity.y = f64::from(vertical);
    if !was_in_water {
        for _ in 0..honey_cells {
            velocity.x = f64::from(velocity.x as f32 * HONEY_HORIZONTAL);
            velocity.y = f64::from((velocity.y as f32).max(HONEY_MIN_VERTICAL));
            velocity.z = f64::from(velocity.z as f32 * HONEY_HORIZONTAL);
        }
    }
    // Honey's fall reset reads selected water, including contact reached during this move.
    let in_water = super::fall::selected_water(&sampled.movement) || sampled.entered_water;
    if sliding_on_honey && velocity.y < 0.0 && !in_water {
        next.fall_distance = 0.0;
    }
    next.terrain.stood_on = match next.replayed_terrain {
        Some(terrain) => terrain.stood_on,
        None if next.on_ground => standing_surface(world, player, sampled, identity)?,
        None => SurfaceResponse::None,
    };
    // Slime and honey slow players walking on them, not mounts.
    if next.on_ground && next.mount.is_none() {
        stand_on(&mut next.velocity, next.terrain.stood_on, input.sneaking);
    }
    Ok(())
}

/// The response of the block the moved body stands on: the cell at the lowest corner of the
/// highest shape the body reaches just below its feet, or of the nearest among equally high ones.
/// Landing picks its block by another rule, see [`landing_surface`].
fn standing_surface(
    world: &impl CollisionWorld,
    player: Aabb,
    sampled: &mut SampledEnvironment,
    identity: &mut WorldCollisionIdentity,
) -> Result<SurfaceResponse, WorldQueryError> {
    let depth = f64::from(player.min.y as f32 - STAND_ON_DEPTH);
    let reach = Aabb::new(
        Vec3::new(player.min.x, depth, player.min.z),
        Vec3::new(player.max.x, depth, player.max.z),
    );
    // Only slime and honey respond, so the shapes matter only beside one of them. A cell the body
    // merely borders may be unloaded.
    let last = |edge: f64| f64::from((edge as f32).ceil()) - 1.0;
    let low = environment::block_at(reach.min)?;
    let high = environment::block_at(Vec3::new(last(reach.max.x), depth, last(reach.max.z)))?;
    let mut responds = false;
    for x in low[0]..=high[0] {
        for z in low[2]..=high[2] {
            let cell = primary(world, sampled, identity, [x, low[1], z])?;
            responds |= matches!(
                cell.surface_response,
                SurfaceResponse::Slime | SurfaceResponse::Honey
            );
        }
    }
    if !responds {
        return Ok(SurfaceResponse::None);
    }
    let shapes = world.collision_boxes(reach)?;
    identity.merge_in_place(&shapes.identity)?;
    let centre = |low: f64, high: f64| (high as f32 - low as f32) * 0.5 + low as f32;
    let distance = |shape: &Aabb| {
        [0, 1, 2]
            .map(|axis| {
                let offset = centre(reach.min[axis], reach.max[axis])
                    - centre(shape.min[axis], shape.max[axis]);
                offset * offset
            })
            .into_iter()
            .sum::<f32>()
    };
    let highest = shapes
        .value
        .into_iter()
        .filter(|shape| shape.intersects(reach))
        .map(|shape| (shape.max.y as f32, distance(&shape), shape))
        .reduce(|best, next| {
            if next.0 > best.0 || (next.0 == best.0 && next.1 < best.1) {
                next
            } else {
                best
            }
        });
    let Some((_, _, shape)) = highest else {
        return Ok(SurfaceResponse::None);
    };
    Ok(primary(world, sampled, identity, environment::block_at(shape.min)?)?.surface_response)
}

/// Whether the player's position is low enough and beyond a honey block's edge to slide.
fn honey_slide(player: Aabb, block: [i32; 3]) -> bool {
    let center_x = (player.min.x as f32 + player.max.x as f32) * 0.5;
    let center_z = (player.min.z as f32 + player.max.z as f32) * 0.5;
    let edge = (player.max.x as f32 - player.min.x as f32) * 0.5 + 0.43125_f32;
    player.min.y as f32 <= block[1] as f32 + 0.9375
        && ((block[0] as f32 + 0.5 - center_x).abs() > edge
            || (block[2] as f32 + 0.5 - center_z).abs() > edge)
}

/// Reads a primary block through the tick cache, merging a fresh read's identity.
pub(super) fn primary(
    world: &impl CollisionWorld,
    sampled: &mut SampledEnvironment,
    identity: &mut WorldCollisionIdentity,
    block: [i32; 3],
) -> Result<BlockPhysicsFacts, WorldQueryError> {
    let (facts, fresh) = sampled.primary(world, block)?;
    if let Some(fresh) = fresh {
        identity.merge_in_place(&fresh)?;
    }
    Ok(facts)
}

/// Air material, falling back to the bare passable fact set without material identity.
fn is_air(
    world: &impl CollisionWorld,
    sampled: &mut SampledEnvironment,
    identity: &mut WorldCollisionIdentity,
    block: [i32; 3],
) -> Result<bool, WorldQueryError> {
    let facts = primary(world, sampled, identity, block)?;
    Ok(match world.primary_is_air(block)? {
        Some(air) => {
            identity.merge_in_place(&air.identity)?;
            air.value
        }
        None => facts.flags == BlockPhysicsFlags::PASSABLE,
    })
}
