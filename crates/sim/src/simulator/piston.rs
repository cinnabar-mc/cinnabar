//! Piston arms and the blocks they move, pushing the player.

use super::{
    MovementInput, MovementMode, PlayerState, SimulationError, collision::resolve_motion,
    scaffolding::ScaffoldingView,
};
use crate::{Aabb, CollisionWorld, Vec3, WorldCollisionIdentity};

/// Carries the player along with the moved blocks it stands on and moves it clear of each
/// piston arm and moved block that advances on the update of `next.tick`. Returns the identity
/// of the terrain read. A rider moves with its vehicle instead.
///
/// The world still shows the preceding tick, as native
/// `PistonBlockActor::moveEntityLastProgress` restores the arm's last progress while it moves
/// the pushed actor with `Actor::move`, so the player is not embedded in the arm it leaves.
pub(super) fn push(
    world: &impl CollisionWorld,
    next: &mut PlayerState,
    input: MovementInput,
) -> Result<Option<WorldCollisionIdentity>, SimulationError> {
    if input.travel() == MovementMode::Riding {
        return Ok(None);
    }
    let height = next.moving_height(next.hitbox_height(input));
    let mut mover = next.collision_box(height);
    let Some(pushes) = world.piston_pushes(mover, next.tick)? else {
        return Ok(None);
    };
    let mut identity = pushes.identity;
    if !pushes.value.is_empty() {
        world.settle_pistons();
    }
    for push in pushes.value {
        let carried = push.carried(mover, next.position);
        if let Some(delta) = carried {
            mover = shift(world, next, input, height, mover, delta, &mut identity)?;
        }
        if push.bounces && push.cube.intersects(mover) {
            next.velocity.y = -next.velocity.y;
        }
        if carried.is_none()
            && let Some(delta) = push.delta(mover)
        {
            mover = shift(world, next, input, height, mover, delta, &mut identity)?;
        }
    }
    Ok(Some(identity))
}

/// Moves the player's box by `delta` as far as terrain lets it and returns the box it reached.
fn shift(
    world: &impl CollisionWorld,
    next: &mut PlayerState,
    input: MovementInput,
    height: f64,
    mover: Aabb,
    delta: Vec3,
    identity: &mut WorldCollisionIdentity,
) -> Result<Aabb, SimulationError> {
    let view = ScaffoldingView::new(world, mover, false)
        .with_powder_snow(next.fall_distance, input.can_stand_on_snow);
    let motion = resolve_motion(
        &view,
        mover,
        delta,
        input.can_step(next.on_ground),
        input.no_clip,
        next.depenetration.player_limit(),
    )?;
    *identity = identity.merge(&motion.identity)?;
    next.position = motion.position;
    next.retain_collision_box(motion.aabb, height);
    Ok(motion.aabb)
}
