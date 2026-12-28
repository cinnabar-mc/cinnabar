//! A falling block's own fall, which vanilla runs before the player moves. The eased server
//! move follows after it.

use assets::facts::entity::NativeEntityClass;

use super::{ActorCollisionBounds, ActorSnapshot, ActorStore, hurt::ActorStatus};

/// Speed gained in each tick.
const GRAVITY: f32 = 0.04;
/// Share of the speed kept after each tick's move.
const DRAG: f32 = 0.98;

impl ActorStatus {
    /// The next tick's wanted and possible vertical move, `None` without measured room below.
    fn next_fall(&self) -> Option<(f32, f32)> {
        let room = self.fall_room?;
        let wanted = self.native_velocity[1] - GRAVITY;
        Some((wanted, wanted.max(-room)))
    }

    /// Falls one tick and returns the height it moved by. Landing stops the block.
    pub(super) fn fall(&mut self) -> Option<f32> {
        let (wanted, drop) = self.next_fall()?;
        self.fall_room = self.fall_room.map(|room| room + drop);
        self.native_velocity[1] = if drop == wanted { drop } else { 0.0 };
        self.native_velocity = self.native_velocity.map(|speed| speed * DRAG);
        Some(drop)
    }

    /// Follows the room below through an eased move by `height`.
    pub(super) fn keep_fall_room(&mut self, height: f32) {
        self.fall_room = self.fall_room.map(|room| (room + height).max(0.0));
    }
}

/// The collision box. A falling block's is centred on its native position, so it starts a
/// little above the feet the block is drawn from.
fn solid_bounds(actor: &ActorSnapshot) -> Option<ActorCollisionBounds> {
    let (mut min, mut max) = actor.movement_collision_bounds()?;
    if actor.entity_fact.native_class == NativeEntityClass::FallingBlock {
        let height = max[1] - min[1];
        min[1] = actor.current_native_position()[1] - height * 0.5;
        max[1] = min[1] + height;
    }
    Some((min, max))
}

/// The box the player meets in its next move.
pub(super) fn fallen_bounds(actor: &ActorSnapshot) -> Option<ActorCollisionBounds> {
    let (mut min, mut max) = solid_bounds(actor)?;
    if let Some((_, drop)) = actor.status.next_fall() {
        min[1] += drop;
        max[1] += drop;
    }
    Some((min, max))
}

impl ActorStore {
    /// The runtime ids and boxes of the falling blocks.
    pub(crate) fn falling_blocks(&self) -> impl Iterator<Item = (u64, ActorCollisionBounds)> + '_ {
        self.effect_members.blocks.iter().filter_map(|runtime| {
            let actor = self.actors.get(runtime)?;
            if actor.entity_fact.native_class != NativeEntityClass::FallingBlock {
                return None;
            }
            Some((*runtime, solid_bounds(actor)?))
        })
    }

    /// Records the free height below one falling block for the ticks of this frame.
    pub(crate) fn set_fall_room(&mut self, runtime: u64, room: f32) {
        if let Some(actor) = self
            .actors
            .get_mut(&runtime)
            .filter(|actor| actor.entity_fact.native_class == NativeEntityClass::FallingBlock)
        {
            actor.status.fall_room = Some(room.max(0.0));
            self.effect_members.collidable.update(actor);
        }
    }
}

#[cfg(test)]
mod tests;
