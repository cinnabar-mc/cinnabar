//! A falling block's own fall, which vanilla runs before the player moves. The eased server
//! move follows after it.

use assets::facts::entity::NativeEntityClass;

use super::{ActorCollisionBounds, ActorSnapshot, ActorStore};

/// Speed gained in each tick.
const GRAVITY: f32 = 0.04;
/// Share of the speed kept after each tick's move.
const DRAG: f32 = 0.98;

impl ActorSnapshot {
    /// The next tick's wanted and possible vertical move, `None` for anything but a falling
    /// block with measured room below.
    fn next_fall(&self) -> Option<(f32, f32)> {
        let room = self
            .status
            .fall_room
            .filter(|_| self.entity_fact.native_class == NativeEntityClass::FallingBlock)?;
        let wanted = self.status.native_velocity[1] - GRAVITY;
        Some((wanted, wanted.max(-room)))
    }

    /// The collision box. A falling block's is centred on its native position, so it starts a
    /// little above the feet the block is drawn from.
    fn solid_bounds(&self) -> Option<ActorCollisionBounds> {
        let (mut min, mut max) = self.movement_collision_bounds()?;
        if self.entity_fact.native_class == NativeEntityClass::FallingBlock {
            let height = max[1] - min[1];
            min[1] = self.current_native_position()[1] - height * 0.5;
            max[1] = min[1] + height;
        }
        Some((min, max))
    }

    /// The box the player meets in its next move.
    pub(super) fn fallen_bounds(&self) -> Option<ActorCollisionBounds> {
        let (mut min, mut max) = self.solid_bounds()?;
        if let Some((_, drop)) = self.next_fall() {
            min[1] += drop;
            max[1] += drop;
        }
        Some((min, max))
    }

    /// Falls one tick. Landing stops the block.
    pub(super) fn fall(&mut self) {
        let Some((wanted, drop)) = self.next_fall() else {
            return;
        };
        self.keep_current_target();
        self.translate_native_height(drop);
        self.status.fall_room = self.status.fall_room.map(|room| room + drop);
        self.status.native_velocity[1] = if drop == wanted { drop } else { 0.0 };
        self.status.native_velocity = self.status.native_velocity.map(|speed| speed * DRAG);
    }

    /// Follows the room below through an eased move from the height `before`.
    pub(super) fn keep_fall_room(&mut self, before: f32) {
        let moved = self.position[1] - before;
        self.status.fall_room = self.status.fall_room.map(|room| (room + moved).max(0.0));
    }
}

impl ActorStore {
    /// The runtime ids and boxes of the falling blocks.
    pub(crate) fn falling_blocks(&self) -> impl Iterator<Item = (u64, ActorCollisionBounds)> + '_ {
        self.effect_members.blocks.iter().filter_map(|runtime| {
            let actor = self.actors.get(runtime)?;
            if actor.entity_fact.native_class != NativeEntityClass::FallingBlock {
                return None;
            }
            Some((*runtime, actor.solid_bounds()?))
        })
    }

    /// Records the free height below one falling block for the ticks of this frame.
    pub(crate) fn set_fall_room(&mut self, runtime: u64, room: f32) {
        if let Some(actor) = self.actors.get_mut(&runtime) {
            actor.status.fall_room = Some(room.max(0.0));
            self.effect_members.collidable.update(actor);
        }
    }
}

#[cfg(test)]
mod tests;
