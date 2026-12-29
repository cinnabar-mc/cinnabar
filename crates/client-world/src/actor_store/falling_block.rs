//! A falling block's own fall, which vanilla runs before the player moves. The eased server
//! move follows after it.

use assets::facts::entity::NativeEntityClass;

use super::{ActorCollisionBounds, ActorSnapshot, ActorStore, hurt::ActorStatus};

/// Speed gained in each tick.
const GRAVITY: f32 = 0.04;
/// Share of the speed kept after each tick's move.
const DRAG: f32 = 0.98;
/// Speed that gravity and drag settle at.
const TERMINAL_SPEED: f32 = 2.0;
/// Full-speed ticks measured ahead, for frames that run several.
const MEASURED_TICKS: f32 = 2.0;

/// A falling block whose room below has to be measured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FallingBlock {
    pub runtime: u64,
    pub bounds: ActorCollisionBounds,
    /// Depth in blocks to look for a floor in. No tick falls further than that.
    pub reach: f32,
}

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

    /// Follows the room below through an eased move. A sideways one ends the measurement, as
    /// other terrain may lie below.
    pub(super) fn keep_fall_room(&mut self, [x, height, z]: [f32; 3]) {
        self.fall_room = self
            .fall_room
            .filter(|_| x == 0.0 && z == 0.0)
            .map(|room| (room + height).max(0.0));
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
    /// The falling blocks to measure before the player moves.
    pub(crate) fn falling_blocks(&self) -> impl Iterator<Item = FallingBlock> + '_ {
        self.effect_members.blocks.iter().filter_map(|runtime| {
            let actor = self.actors.get(runtime)?;
            if actor.entity_fact.native_class != NativeEntityClass::FallingBlock {
                return None;
            }
            let speed = TERMINAL_SPEED.max(-actor.status.native_velocity[1]);
            Some(FallingBlock {
                runtime: *runtime,
                bounds: solid_bounds(actor)?,
                reach: (speed + GRAVITY) * MEASURED_TICKS,
            })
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

    /// Ends the measurements with the frame they were taken in. Terrain may change before the
    /// next one, and a paused player takes none.
    pub(super) fn forget_fall_rooms(&mut self) {
        for runtime in &self.effect_members.blocks {
            if let Some(actor) = self.actors.get_mut(runtime)
                && actor.status.fall_room.take().is_some()
            {
                self.effect_members.collidable.update(actor);
            }
        }
    }
}

#[cfg(test)]
mod tests;
