//! Vanilla liquid drag, jump ascent and swimming pitch steering.

use crate::{
    Aabb, BlockPhysicsFlags, CollisionQuery, CollisionWorld, Vec3, WorldCollisionIdentity,
    WorldQueryError, math::minecraft_sin,
};

use super::{
    DEPTH_STRIDER_MAX_LEVEL, DEPTH_STRIDER_TARGET_DRAG, MovementInput, MovementMode, WATER_DRAG,
};

/// Head-water sensing at the pose-adjusted eye anchor. Unlike the swimming steering guard,
/// this also reads water sharing the block with a plant and tests the liquid level against
/// the eye, preserving the sampled world identity.
pub fn sample_water_head(
    world: &(impl CollisionWorld + ?Sized),
    feet: Vec3,
    height: f64,
) -> Result<CollisionQuery<bool>, WorldQueryError> {
    let point = Vec3::new(
        f64::from(feet.x as f32),
        f64::from(feet.y as f32 + height as f32),
        f64::from(feet.z as f32),
    );
    submerged(world, point, &[BlockPhysicsFlags::WATER])
}

/// Whether `point` lies below the surface of the water or lava filling its block, as vanilla
/// tests an actor's breathing point.
pub fn sample_liquid_submersion(
    world: &(impl CollisionWorld + ?Sized),
    point: Vec3,
) -> Result<CollisionQuery<bool>, WorldQueryError> {
    submerged(
        world,
        point,
        &[BlockPhysicsFlags::WATER, BlockPhysicsFlags::LAVA],
    )
}

/// [`sample_liquid_submersion`] without collision provenance or allocation.
/// An unknown layer fails the query.
pub fn sample_actor_liquid_submersion(
    world: &(impl CollisionWorld + ?Sized),
    point: Vec3,
) -> Result<bool, WorldQueryError> {
    let block = super::environment::block_at(point)?;
    // Selects the same layer as `BlockPhysicsSample::liquid`.
    let mut liquid = None;
    let mut layer = 0;
    world.visit_block_materials(block, &mut |facts| {
        if layer == 0 || (layer == 1 && facts.is_liquid()) {
            liquid = Some(facts);
        }
        layer += 1;
    })?;
    Ok(crate::fluid::material_submersion(
        liquid.expect("material queries include the primary layer"),
        point,
        block,
        &[BlockPhysicsFlags::WATER, BlockPhysicsFlags::LAVA],
    ))
}

/// Compares the point with the block's liquid level / 9, offset one level down.
fn submerged(
    world: &(impl CollisionWorld + ?Sized),
    point: Vec3,
    liquids: &[BlockPhysicsFlags],
) -> Result<CollisionQuery<bool>, WorldQueryError> {
    let block = super::environment::block_at(point)?;
    let sample = world.block_physics(block)?;
    let in_liquid = crate::fluid::material_submersion(*sample.liquid(), point, block, liquids);
    Ok(CollisionQuery {
        value: in_liquid,
        identity: sample.identity,
    })
}

/// The swim-amount blend advances before the jump step each tick. Crawl flag
/// 114 also advances the blend.
pub(super) fn advance_swim_amount(previous: f32, previous_pose_active: bool) -> f32 {
    if previous_pose_active {
        (previous + 0.1_f32).min(1.0)
    } else {
        (previous - 0.1_f32).max(0.0)
    }
}

/// Vanilla suppresses every jump path while the blend
/// is partial, and a swimming jump additionally requires head water.
pub(super) fn jump_suppressed(
    mode: MovementMode,
    swim_amount: f32,
    head_in_water: Option<bool>,
) -> bool {
    (swim_amount > 0.0 && swim_amount < 1.0)
        || (mode == MovementMode::Swimming && head_in_water == Some(false))
}

/// Bounding-box input update samples the primary material cell at the eye anchor.
/// Its liquid flag is independent of the block's rendered fluid height.
pub(super) fn sample_attach(
    world: &impl CollisionWorld,
    feet: Vec3,
    height: f64,
    previous_samples: usize,
) -> Result<CollisionQuery<bool>, WorldQueryError> {
    if previous_samples == super::MAX_BLOCK_SAMPLES_PER_TICK {
        return Err(WorldQueryError::QueryExtentExceeded);
    }
    let sample = world.block_physics(attach_cell(feet, height)?)?;
    let flags = sample.primary().flags;
    Ok(CollisionQuery {
        value: flags.contains(BlockPhysicsFlags::WATER) || flags.contains(BlockPhysicsFlags::LAVA),
        identity: sample.identity,
    })
}

fn attach_cell(feet: Vec3, height: f64) -> Result<[i32; 3], WorldQueryError> {
    super::environment::block_at(Vec3::new(
        f64::from(feet.x as f32),
        f64::from(feet.y as f32 + height as f32),
        f64::from(feet.z as f32),
    ))
}

/// Whether a flyer that kept its swimming flag can steer upward: its eye anchor lies in
/// anything but air, or the slow descent control is held.
pub(super) fn flight_swim_rises(
    world: &impl CollisionWorld,
    player: &super::PlayerState,
    input: &MovementInput,
    sampled: &mut super::environment::SampledEnvironment,
) -> Result<CollisionQuery<bool>, WorldQueryError> {
    let allowed = CollisionQuery {
        value: true,
        identity: sampled.identity.clone(),
    };
    let Some(height) = input.liquid_attach_height.filter(|_| !input.fly_down_slow) else {
        return Ok(allowed);
    };
    let liquid = sample_attach(world, player.position, height, sampled.block_samples)?;
    sampled.block_samples += 1;
    if liquid.value {
        return Ok(liquid);
    }
    let air = world.primary_is_air(attach_cell(player.position, height)?)?;
    Ok(CollisionQuery {
        value: air.is_some_and(|air| !air.value),
        identity: liquid.identity,
    })
}

// Horizontal water drag while sprinting.
const SPRINT_WATER_DRAG: f32 = 0.9;
// Upward impulse per tick while jumping in liquid.
const LIQUID_JUMP_ACCELERATION: f32 = 0.04;
// Downward impulse per tick while sneaking in water.
const WATER_SINK_ACCELERATION: f32 = -0.04;
// Swimming pitch steering rates; the faster rate applies below the dive threshold.
const SWIM_STEER_RATE: f32 = 0.06;
const SWIM_DIVE_STEER_RATE: f32 = 0.085;
const SWIM_DIVE_THRESHOLD: f32 = -0.2;
const SWIM_FLIGHT_STEER_RATE: f32 = 1.3;
// Liquid exit: probe raised by 0.6, then set vertical velocity to 0.3.
const LIQUID_EXIT_RAISE: f32 = 0.6;
const LIQUID_EXIT_VELOCITY: f32 = 0.3;

/// Liquid travel's horizontal collision checks the resolved pose box above the
/// surface after drag/gravity. Both water and lava, with any pose, use this path.
pub(super) fn climb_out(
    world: &impl CollisionWorld,
    aabb: Aabb,
    previous_y: f64,
    position_y: f64,
    velocity: &mut Vec3,
    samples: &mut usize,
) -> Result<CollisionQuery<()>, WorldQueryError> {
    let raise = (previous_y as f32 - position_y as f32) + LIQUID_EXIT_RAISE + velocity.y as f32;
    let delta = [velocity.x as f32, raise, velocity.z as f32];
    let translated = |face: Vec3| {
        Vec3::new(
            f64::from(face.x as f32 + delta[0]),
            f64::from(face.y as f32 + delta[1]),
            f64::from(face.z as f32 + delta[2]),
        )
    };
    let probe = Aabb::new(translated(aabb.min), translated(aabb.max));
    let (liquid, mut identity) = super::environment::contains_liquid(world, probe, samples)?;
    if !liquid {
        let occupied = super::collision::has_collision(world, probe)?;
        identity.merge_in_place(&occupied.identity)?;
        if !occupied.value {
            velocity.y = f64::from(LIQUID_EXIT_VELOCITY);
        }
    }
    Ok(CollisionQuery {
        value: (),
        identity,
    })
}

/// Water drag modifies each retained velocity after movement. Depth Strider
/// adjusts the horizontal axes unless a dolphin boost speeds the swimmer;
/// vertical retention remains the water default.
pub(super) fn apply_drag(velocity: &mut Vec3, input: &MovementInput, on_ground: bool) {
    let depth_strider = super::depth_strider_level(input.depth_strider, on_ground);
    let base = if input.sprinting {
        SPRINT_WATER_DRAG
    } else {
        WATER_DRAG as f32
    };
    let horizontal = if super::swim_speed_multiplier(input) > 1.0 {
        base
    } else {
        base + (DEPTH_STRIDER_TARGET_DRAG as f32 - base)
            * (depth_strider as f32 / f32::from(DEPTH_STRIDER_MAX_LEVEL))
    };
    velocity.x = f64::from(velocity.x as f32 * horizontal);
    velocity.y = f64::from(velocity.y as f32 * WATER_DRAG as f32);
    velocity.z = f64::from(velocity.z as f32 * horizontal);
}

/// The ordinary held liquid jump adds ascent before collision resolution.
pub(super) fn jump(velocity_y: &mut f64) {
    *velocity_y = f64::from(*velocity_y as f32 + LIQUID_JUMP_ACCELERATION);
}

/// Held water descent adds its own downward force while ability flight is off.
pub(super) fn sink(velocity_y: &mut f64) {
    *velocity_y = f64::from(*velocity_y as f32 + WATER_SINK_ACCELERATION);
}

/// Steers a swimmer in water, or a flyer that kept its swimming flag, by its look.
///
/// A swimmer's held jump replaces this step, while a flyer has no jumping state to do so.
pub(super) fn steer_swimmer(
    world: &impl CollisionWorld,
    player: &mut super::PlayerState,
    input: &MovementInput,
    sampled: &mut super::environment::SampledEnvironment,
    identity: &mut WorldCollisionIdentity,
) -> Result<(), WorldQueryError> {
    if !sampled.movement.in_water {
        return Ok(());
    }
    let can_rise = match input.travel() {
        MovementMode::Flying if input.swim_flag => {
            let rises = flight_swim_rises(world, player, input, sampled)?;
            identity.merge_in_place(&rises.identity)?;
            rises.value
        }
        MovementMode::Swimming if !input.jumping => match input.liquid_attach_height {
            Some(height) => {
                let attach = sample_attach(world, player.position, height, sampled.block_samples)?;
                identity.merge_in_place(&attach.identity)?;
                sampled.block_samples += 1;
                attach.value
            }
            None => true,
        },
        _ => return Ok(()),
    };
    steer(
        &mut player.velocity.y,
        input,
        player.previous_rotation,
        can_rise,
    );
    Ok(())
}

/// Steers vertical velocity toward the look pitch. An upward look stops instead of rising
/// when `can_rise` is false.
fn steer(
    velocity_y: &mut f64,
    input: &MovementInput,
    previous_rotation: Option<[f32; 2]>,
    can_rise: bool,
) {
    let pitch = input.pitch_degrees as f32;
    let pitch = previous_rotation.map_or(pitch, |[previous, _]| {
        super::travel::interpolated_degrees(previous, pitch)
    });
    let target = minecraft_sin(f64::from(-pitch.to_radians())) as f32;
    // Ordinary upward steering requires the liquid material flag written by
    // the bounding-box input update, even if velocity was falling.
    if target > 0.0 && !can_rise {
        *velocity_y = 0.0;
        return;
    }
    let rate = if input.travel() == MovementMode::Flying {
        SWIM_FLIGHT_STEER_RATE
    } else if target < SWIM_DIVE_THRESHOLD {
        SWIM_DIVE_STEER_RATE
    } else {
        SWIM_STEER_RATE
    };
    let previous = *velocity_y as f32;
    *velocity_y = f64::from(rate * (target - previous) + previous);
}
