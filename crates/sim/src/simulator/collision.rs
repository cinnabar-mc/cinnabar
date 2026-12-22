use crate::{
    Aabb, CollisionWorld, ProvenancedCollider, Vec3, WorldCollisionIdentity, WorldQueryError,
};

use super::{AxisCollisions, COLLISION_EPSILON, STEP_HEIGHT};

/// Sneak support extends slightly below the ordinary step height, rounded before translation.
const SNEAK_SUPPORT_DEPTH: f64 = (STEP_HEIGHT as f32 * 1.01_f32) as f64;

#[derive(Debug, Clone)]
pub(super) struct ResolvedMotion {
    pub aabb: Aabb,
    pub resolved: Vec3,
    pub position: Vec3,
    pub collisions: AxisCollisions,
    pub identity: WorldCollisionIdentity,
    pub stepped: bool,
    pub support: Option<[i32; 3]>,
}

/// Resolves terrain clipping, or translates directly when collision is bypassed.
pub(super) fn resolve_motion(
    world: &impl CollisionWorld,
    start: Aabb,
    velocity: Vec3,
    was_on_ground: bool,
    no_clip: bool,
) -> Result<ResolvedMotion, WorldQueryError> {
    if no_clip {
        let aabb = start.translated(velocity);
        return Ok(ResolvedMotion {
            aabb,
            resolved: velocity,
            position: Vec3::new(
                (aabb.min.x + aabb.max.x) * 0.5,
                aabb.min.y,
                (aabb.min.z + aabb.max.z) * 0.5,
            )
            .rounded(),
            collisions: AxisCollisions::default(),
            identity: WorldCollisionIdentity {
                registry: world.registry_identity(),
                chunks: Box::default(),
            },
            stepped: false,
            support: None,
        });
    }
    let colliders = bounded_collision_boxes(world, start.swept(velocity))?;
    let mut identity = colliders.identity;
    let (normal_box, normal) = resolve_axes_reverse(start, velocity, &colliders.value);
    let normal_horizontal_collision = normal.x != velocity.x || normal.z != velocity.z;
    let normal_y_collision = normal.y != velocity.y;
    let on_ground = was_on_ground || (normal_y_collision && velocity.y < 0.0);

    let (resolved_box, resolved, stepped, support) = if on_ground && normal_horizontal_collision {
        // As vanilla's step-up collision volume does, cover the raised path too.
        let envelope = bounded_collision_boxes(
            world,
            start.swept(Vec3::new(velocity.x, STEP_HEIGHT, velocity.z)),
        )?;
        identity = identity.merge(&envelope.identity)?;
        let (step_box, step) = resolve_step(start, velocity, &envelope.value);
        let step_query = bounded_collision_boxes(world, step_box)?;
        identity = identity.merge(&step_query.identity)?;
        let step_blocked = !step_query.value.is_empty();
        if !step_blocked && step.horizontal_length_squared() > normal.horizontal_length_squared() {
            (
                step_box,
                step,
                true,
                supporting_block(step_box, &envelope.value),
            )
        } else {
            (
                normal_box,
                normal,
                false,
                supporting_block(normal_box, &colliders.value),
            )
        }
    } else {
        (
            normal_box,
            normal,
            false,
            supporting_block(normal_box, &colliders.value),
        )
    };

    Ok(resolved_motion(
        resolved_box,
        resolved,
        velocity,
        identity,
        stepped,
        support,
    ))
}

/// Resolves terrain clipping for a body that never auto-steps, such as a boat.
pub(super) fn resolve_unstepped_motion(
    world: &impl CollisionWorld,
    start: Aabb,
    velocity: Vec3,
) -> Result<ResolvedMotion, WorldQueryError> {
    let colliders = bounded_collision_boxes(world, start.swept(velocity))?;
    let (aabb, resolved) = resolve_axes_reverse(start, velocity, &colliders.value);
    let support = supporting_block(aabb, &colliders.value);
    Ok(resolved_motion(
        aabb,
        resolved,
        velocity,
        colliders.identity,
        false,
        support,
    ))
}

/// Builds the motion result: the box's floor-centre position and the per-axis collisions
/// between the requested and resolved displacement.
fn resolved_motion(
    aabb: Aabb,
    resolved: Vec3,
    velocity: Vec3,
    identity: WorldCollisionIdentity,
    stepped: bool,
    support: Option<[i32; 3]>,
) -> ResolvedMotion {
    let position = Vec3::new(
        f64::from((aabb.min.x as f32 + aabb.max.x as f32) * 0.5),
        aabb.min.y,
        f64::from((aabb.min.z as f32 + aabb.max.z as f32) * 0.5),
    );
    ResolvedMotion {
        aabb,
        resolved,
        position,
        collisions: AxisCollisions {
            x: (velocity.x as f32 - resolved.x as f32).abs() > COLLISION_EPSILON as f32,
            y: (velocity.y as f32 - resolved.y as f32).abs() > COLLISION_EPSILON as f32,
            z: (velocity.z as f32 - resolved.z as f32).abs() > COLLISION_EPSILON as f32,
        },
        identity,
        stepped,
        support,
    }
}

fn bounded_collision_boxes(
    world: &impl CollisionWorld,
    query: Aabb,
) -> Result<crate::CollisionQuery<Vec<ProvenancedCollider>>, WorldQueryError> {
    crate::world::validate_collision_query(query)?;
    world.collision_boxes_with_provenance(query)
}

/// Queries whether a bounded volume is occupied while preserving the exact
/// world identity returned for the probe.
pub(super) fn has_collision(
    world: &impl CollisionWorld,
    query: Aabb,
) -> Result<crate::CollisionQuery<bool>, WorldQueryError> {
    let colliders = bounded_collision_boxes(world, query)?;
    Ok(crate::CollisionQuery {
        value: colliders
            .value
            .into_iter()
            .any(|shape| shape.aabb.intersects(query)),
        identity: colliders.identity,
    })
}

/// Shortens the horizontal move request until the current pose's box keeps support within a step below.
pub(super) fn clip_sneak_edge(
    world: &impl CollisionWorld,
    position: Vec3,
    velocity: Vec3,
    height: f64,
) -> Result<(Vec3, Option<WorldCollisionIdentity>), WorldQueryError> {
    const OFFSET: f64 = 0.05_f32 as f64;
    let full_player = Aabb::player_with_height_at(position, height);
    let player = Aabb::new(
        Vec3::new(
            f64::from(full_player.min.x as f32 + 0.025_f32),
            full_player.min.y,
            f64::from(full_player.min.z as f32 + 0.025_f32),
        ),
        Vec3::new(
            f64::from(full_player.max.x as f32 - 0.025_f32),
            full_player.max.y,
            f64::from(full_player.max.z as f32 - 0.025_f32),
        ),
    );
    crate::world::validate_collision_query(player.swept(velocity))?;
    let mut clipped = velocity;
    let mut identity: Option<WorldCollisionIdentity> = None;
    for axis in [0, 2] {
        while clipped[axis] != 0.0 {
            let mut probe = Vec3::new(0.0, -SNEAK_SUPPORT_DEPTH, 0.0);
            probe[axis] = clipped[axis];
            let query = bounded_collision_boxes(world, player.translated(probe))?;
            identity = Some(match identity {
                None => query.identity,
                Some(previous) => previous.merge(&query.identity)?,
            });
            if !query.value.is_empty() {
                break;
            }
            clipped[axis] = reduce_toward_zero(clipped[axis], OFFSET);
        }
    }
    while clipped.x != 0.0 || clipped.z != 0.0 {
        let query = bounded_collision_boxes(
            world,
            player.translated(Vec3::new(clipped.x, -SNEAK_SUPPORT_DEPTH, clipped.z)),
        )?;
        identity = Some(match identity {
            None => query.identity,
            Some(previous) => previous.merge(&query.identity)?,
        });
        if !query.value.is_empty() {
            break;
        }
        clipped.x = reduce_toward_zero(clipped.x, OFFSET);
        clipped.z = reduce_toward_zero(clipped.z, OFFSET);
    }
    Ok((clipped, identity))
}

fn reduce_toward_zero(value: f64, offset: f64) -> f64 {
    if value.abs() <= offset {
        0.0
    } else {
        f64::from(value as f32 - value.signum() as f32 * offset as f32)
    }
}

fn resolve_axes_reverse(
    start: Aabb,
    velocity: Vec3,
    colliders: &[ProvenancedCollider],
) -> (Aabb, Vec3) {
    let mut current = start;
    let mut resolved = Vec3::ZERO;
    for axis in [1, 0, 2] {
        let mut axis_velocity = Vec3::ZERO;
        axis_velocity[axis] = velocity[axis];
        for collider in colliders.iter().rev().copied() {
            axis_velocity = current.clip_against(collider.aabb, axis_velocity);
        }
        // Per-axis resolution moves only along `axis`. From a fully embedded
        // start `clip_against` returns a minimal-translation ejection on the
        // deepest axis; on a horizontal axis that would fabricate inputless
        // horizontal motion the server reads as a movement cheat. Vanilla only
        // shortens intended motion toward zero on each axis, so keep just this
        // axis's component and, horizontally, clamp it into the intended range.
        // The vertical axis keeps the ejection as the provisional embedded
        // push-out this recovery envelope still relies on.
        let mut moved = axis_velocity[axis];
        if axis != 1 {
            moved = clamp_toward_zero(moved, velocity[axis]);
        }
        let mut applied = Vec3::ZERO;
        applied[axis] = moved;
        current = current.translated(applied);
        resolved += applied;
    }
    (current, resolved)
}

/// Reduces `value` into the closed interval between zero and `limit`, so a clip
/// can only shorten intended motion, never create or reverse it.
fn clamp_toward_zero(value: f64, limit: f64) -> f64 {
    if limit >= 0.0 {
        value.clamp(0.0, limit)
    } else {
        value.clamp(limit, 0.0)
    }
}

/// Shapes above the starting head are ignored, so the caller checks the final box against them.
fn resolve_step(start: Aabb, velocity: Vec3, colliders: &[ProvenancedCollider]) -> (Aabb, Vec3) {
    let head = start.max.y as f32;
    let clip = |player: Aabb, motion: Vec3| {
        colliders
            .iter()
            .rev()
            .filter(|collider| (collider.aabb.min.y as f32) < head)
            .fold(motion, |motion, collider| {
                player.clip_against(collider.aabb, motion)
            })
    };
    let up = clip(start, Vec3::new(0.0, STEP_HEIGHT, 0.0));
    let mut current = start.translated(up);

    let mut horizontal = Vec3::ZERO;
    for axis in [0, 2] {
        let mut requested = Vec3::ZERO;
        requested[axis] = velocity[axis];
        let resolved = clip(current, requested);
        current = current.translated(resolved);
        horizontal += resolved;
    }

    let down = clip(current, up * -1.0);
    (current.translated(down), horizontal + up + down)
}

/// Selects the highest collider center below the feet plane, then the closest.
/// Exact ties retain the first shape; missing provenance stays unknown.
fn supporting_block(player: Aabb, colliders: &[ProvenancedCollider]) -> Option<[i32; 3]> {
    let center = |min: f64, max: f64| (max as f32 - min as f32) * 0.5_f32 + min as f32;
    let feet = [
        center(player.min.x, player.max.x),
        player.min.y as f32 - 0.2_f32,
        center(player.min.z, player.max.z),
    ];
    let mut nearest: Option<(&ProvenancedCollider, f32, f32)> = None;
    for collider in colliders {
        let bounds = collider.aabb;
        let dx = center(bounds.min.x, bounds.max.x) - feet[0];
        let dy = center(bounds.min.y, bounds.max.y) - feet[1];
        let dz = center(bounds.min.z, bounds.max.z) - feet[2];
        let gap = -dy;
        let distance = dz * dz + dy * dy + dx * dx;
        if gap >= 0.0
            && nearest.is_none_or(|(_, best_gap, best_distance)| {
                gap < best_gap || (gap == best_gap && distance < best_distance)
            })
        {
            nearest = Some((collider, gap, distance));
        }
    }
    nearest.and_then(|(collider, _, _)| collider.block)
}
