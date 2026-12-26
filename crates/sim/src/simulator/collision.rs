use crate::{
    Aabb, ActorMover, CollisionWorld, ProvenancedCollider, Vec3, WorldCollisionIdentity,
    WorldQueryError,
};

use super::{AxisCollisions, COLLISION_EPSILON, STEP_HEIGHT, raising_floor::RaisingFloor};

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
    pub overlapped: bool,
    pub support: Option<[i32; 3]>,
    /// Blocks around the feet that lift the body once replaced.
    pub raising_floor: RaisingFloor,
}

/// Resolves terrain clipping, or translates directly when collision is bypassed.
///
/// `can_step` lets the mover climb ledges of up to `step_height` without first landing on
/// something this tick.
pub(super) fn resolve_motion(
    world: &impl CollisionWorld,
    start: Aabb,
    velocity: Vec3,
    can_step: bool,
    step_height: f64,
    no_clip: bool,
    ejection_limit: f32,
) -> Result<ResolvedMotion, WorldQueryError> {
    if no_clip {
        let aabb = start.translated(velocity);
        return Ok(ResolvedMotion {
            aabb,
            resolved: velocity,
            position: floor_centre(aabb).rounded(),
            collisions: AxisCollisions::default(),
            identity: WorldCollisionIdentity {
                registry: world.registry_identity(),
                chunks: Box::default(),
            },
            stepped: false,
            overlapped: false,
            support: None,
            raising_floor: RaisingFloor::NONE,
        });
    }
    let ejection_limit = raised_ejection_limit(world, ActorMover::Player, start, ejection_limit);
    let mut colliders = bounded_collision_boxes(world, sweep(start, velocity))?;
    let mut identity = colliders.identity.clone();
    let (mut normal_box, mut normal, overlapped) =
        resolve_axes_reverse(start, velocity, &colliders.value, ejection_limit);
    if overlapped {
        colliders = bounded_collision_boxes(world, collision_volume(start, velocity, step_height))?;
        identity = identity.merge(&colliders.identity)?;
        (normal_box, normal, _) =
            resolve_axes_reverse(start, velocity, &colliders.value, ejection_limit);
    }
    let normal_horizontal_collision = normal.x != velocity.x || normal.z != velocity.z;
    let normal_y_collision = normal.y != velocity.y;
    let can_step = can_step || (normal_y_collision && velocity.y < 0.0);

    let (resolved_box, resolved, stepped, support) = if can_step && normal_horizontal_collision {
        if !overlapped {
            colliders =
                bounded_collision_boxes(world, collision_volume(start, velocity, step_height))?;
            identity = identity.merge(&colliders.identity)?;
        }
        let (step_box, step) = resolve_step(
            start,
            velocity,
            step_height,
            &colliders.value,
            ejection_limit,
        );
        let step_blocked = colliders
            .value
            .iter()
            .any(|shape| shape.aabb.intersects(step_box));
        if !step_blocked && step.horizontal_length_squared() > normal.horizontal_length_squared() {
            (
                step_box,
                step,
                true,
                supporting_block(
                    step_box,
                    &colliders.value,
                    start.swept(Vec3::new(velocity.x, step_height, velocity.z)),
                ),
            )
        } else {
            (
                normal_box,
                normal,
                false,
                supporting_block(normal_box, &colliders.value, start.swept(velocity)),
            )
        }
    } else {
        (
            normal_box,
            normal,
            false,
            supporting_block(normal_box, &colliders.value, start.swept(velocity)),
        )
    };

    let raising_floor = RaisingFloor::under(world, resolved_box, &colliders.value);
    Ok(ResolvedMotion {
        raising_floor,
        ..resolved_motion(
            resolved_box,
            resolved,
            velocity,
            identity,
            stepped,
            overlapped,
            support,
        )
    })
}

/// Resolves clipping for a boat, which never auto-steps.
pub(super) fn resolve_boat_motion(
    world: &impl CollisionWorld,
    start: Aabb,
    velocity: Vec3,
    ejection_limit: f32,
) -> Result<ResolvedMotion, WorldQueryError> {
    let ejection_limit = raised_ejection_limit(world, ActorMover::Boat, start, ejection_limit);
    let query = sweep(start, velocity);
    crate::world::validate_collision_query(query)?;
    let colliders = world.collision_boxes_for_boat(query)?;
    let (aabb, resolved, overlapped) =
        resolve_axes_reverse(start, velocity, &colliders.value, ejection_limit);
    let support = supporting_block(aabb, &colliders.value, start.swept(velocity));
    Ok(resolved_motion(
        aabb,
        resolved,
        velocity,
        colliders.identity,
        false,
        overlapped,
        support,
    ))
}

/// The mover's own limit on each axis, raised to that of the solid actors around `start`.
fn raised_ejection_limit(
    world: &impl CollisionWorld,
    mover: ActorMover,
    start: Aabb,
    own: f32,
) -> [f32; 3] {
    world
        .actor_ejection_limit(mover, start)
        .map(|nearby| nearby.max(own))
}

/// Where a body stands: the centre of its box's lower face, in float precision.
pub(super) fn floor_centre(body: Aabb) -> Vec3 {
    let centre = |low: f64, high: f64| f64::from((low as f32 + high as f32) * 0.5);
    Vec3::new(
        centre(body.min.x, body.max.x),
        body.min.y,
        centre(body.min.z, body.max.z),
    )
}

/// Builds the motion result: the box's floor-centre position and the per-axis collisions
/// between the requested and resolved displacement.
fn resolved_motion(
    aabb: Aabb,
    resolved: Vec3,
    velocity: Vec3,
    identity: WorldCollisionIdentity,
    stepped: bool,
    overlapped: bool,
    support: Option<[i32; 3]>,
) -> ResolvedMotion {
    let position = floor_centre(aabb);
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
        overlapped,
        support,
        raising_floor: RaisingFloor::NONE,
    }
}

/// The path of a move, including floors and ceilings it exactly touches.
///
/// Adding the velocity can round the moved box onto a surface the unrounded move passes.
fn sweep(start: Aabb, velocity: Vec3) -> Aabb {
    let mut path = start.swept(velocity);
    path.min.y = f64::from((path.min.y as f32).next_down());
    path.max.y = f64::from((path.max.y as f32).next_up());
    path
}

/// Ejection and stepping can carry the box outside its swept path, so shapes gathered from the
/// sweep alone would miss what it runs into.
fn collision_volume(start: Aabb, velocity: Vec3, step_height: f64) -> Aabb {
    let mut volume = start.swept(velocity);
    let below = (0.2_f32 + (velocity.y as f32).abs()).max(SNEAK_SUPPORT_DEPTH as f32);
    let above = step_height as f32 + (velocity.y as f32).max(0.0);
    volume.min.y = f64::from(start.min.y as f32 - below);
    volume.max.y = f64::from(start.max.y as f32 + above);
    volume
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

/// Keeps a grounded player from walking off an edge.
///
/// Only the move request shrinks. The retained velocity keeps each axis until its clip
/// reaches zero.
pub(super) fn guard_sneak_edge(
    world: &impl CollisionWorld,
    next: &mut super::PlayerState,
    retained_velocity: &mut Option<Vec3>,
    height: f64,
    identity: &mut WorldCollisionIdentity,
) -> Result<(), WorldQueryError> {
    let (clipped, edge_identity) = clip_sneak_edge(world, next.position, next.velocity, height)?;
    let mut retained = retained_velocity.unwrap_or(next.velocity);
    for axis in [0, 2] {
        if (clipped[axis] as f32).abs() <= COLLISION_EPSILON as f32 {
            retained[axis] = 0.0;
        }
    }
    *retained_velocity = Some(retained);
    next.velocity = clipped;
    if let Some(edge_identity) = edge_identity {
        *identity = identity.merge(&edge_identity)?;
    }
    Ok(())
}

/// Shortens the horizontal move request until the current pose's box keeps support within a step below.
fn clip_sneak_edge(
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

const OVERLAP_THRESHOLD: f32 = 1.0e-6;

/// The Y, X, Z order decides which face wins at a corner. An ejection follows the shallowest
/// overlap, so resolving one axis can displace the box along another.
fn resolve_axes_reverse(
    start: Aabb,
    velocity: Vec3,
    colliders: &[ProvenancedCollider],
    ejection_limit: [f32; 3],
) -> (Aabb, Vec3, bool) {
    let mut current = start;
    let mut resolved = Vec3::ZERO;
    let mut overlap = 0.0_f32;
    for axis in [1, 0, 2] {
        let mut motion = Vec3::ZERO;
        motion[axis] = velocity[axis];
        for collider in colliders.iter().rev() {
            let (clipped, depth) = current.clip_with_limit(collider.aabb, motion, ejection_limit);
            motion = clipped;
            overlap += depth;
        }
        current = current.translated(motion);
        resolved += motion;
    }
    (current, resolved, overlap >= OVERLAP_THRESHOLD)
}

/// Shapes above the starting head are ignored, so the caller checks the final box against them.
fn resolve_step(
    start: Aabb,
    velocity: Vec3,
    step_height: f64,
    colliders: &[ProvenancedCollider],
    ejection_limit: [f32; 3],
) -> (Aabb, Vec3) {
    let head = start.max.y as f32;
    let clip = |player: Aabb, motion: Vec3| {
        colliders
            .iter()
            .rev()
            .filter(|collider| (collider.aabb.min.y as f32) < head)
            .fold(motion, |motion, collider| {
                player
                    .clip_with_limit(collider.aabb, motion, ejection_limit)
                    .0
            })
    };
    let mut current = start;
    let mut resolved = Vec3::ZERO;
    for axis in [1, 0, 2] {
        let mut requested = Vec3::ZERO;
        requested[axis] = if axis == 1 {
            step_height
        } else {
            velocity[axis]
        };
        let motion = clip(current, requested);
        current = current.translated(motion);
        resolved += motion;
    }

    let down = clip(current, Vec3::new(0.0, -resolved.y, 0.0));
    (current.translated(down), resolved + down)
}

/// Selects the highest collider center below the feet plane, then the closest.
/// Shapes outside `reach` are ignored, exact ties retain the first shape and missing
/// provenance stays unknown.
fn supporting_block(
    player: Aabb,
    colliders: &[ProvenancedCollider],
    reach: Aabb,
) -> Option<[i32; 3]> {
    let center = |min: f64, max: f64| (max as f32 - min as f32) * 0.5_f32 + min as f32;
    let feet = [
        center(player.min.x, player.max.x),
        player.min.y as f32 - 0.2_f32,
        center(player.min.z, player.max.z),
    ];
    let mut nearest: Option<(&ProvenancedCollider, f32, f32)> = None;
    for collider in colliders
        .iter()
        .filter(|shape| shape.aabb.intersects(reach))
    {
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
