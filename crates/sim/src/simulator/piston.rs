//! Slime blocks that pistons move, throwing back the player.

use super::{MovementInput, MovementMode, PlayerState, SimulationError};
use crate::{CollisionWorld, WorldCollisionIdentity};

/// Reverses the vertical velocity of a player whose body a piston has just moved slime into.
/// Returns the identity of the terrain read. A rider moves with its vehicle instead.
///
/// The client moves its own player no further. The server pushes and carries the player with
/// actor moves, which ease in like any other.
pub(super) fn bounce(
    world: &impl CollisionWorld,
    next: &mut PlayerState,
    input: MovementInput,
) -> Result<Option<WorldCollisionIdentity>, SimulationError> {
    if input.travel() == MovementMode::Riding {
        return Ok(None);
    }
    let body = next.collision_box(next.moving_height(next.hitbox_height(input)));
    let Some(slime) = world.moved_slime(body)? else {
        return Ok(None);
    };
    for _ in slime.value.iter().filter(|cube| cube.intersects(body)) {
        next.velocity.y = -next.velocity.y;
    }
    Ok(Some(slime.identity))
}
