//! Shulkers collide and are picked with a box that follows their lid.

use assets::facts::entity::NativeEntityClass;
use protocol::ActorMetadataValue;
use protocol_ids::{ActorDataKey, ActorFlag};

use super::{ActorSnapshot, colliders::ActorCollisionBounds};

const HALF_WIDTH: f32 = 0.5;
const CLOSED_HEIGHT: f32 = 0.98;
const INSET: f32 = 0.0001;
/// Ejection from an overlap reaches this much further than the lid has opened.
const EJECTION_SCALE: f32 = 1.1;

impl ActorSnapshot {
    /// Steps the lid and pins an attached shulker to its block. Returns whether its box changed.
    pub(super) fn advance_shulker(&mut self) -> bool {
        if self.entity_fact.native_class != NativeEntityClass::Shulker {
            return false;
        }
        let mut peek = self.status.shulker_peek;
        actor_animation::advance_shulker_peek(&mut peek, self);
        let opened = peek != self.status.shulker_peek;
        self.status.shulker_peek = peek;
        let Some([x, y, z]) = self.shulker_block() else {
            return opened;
        };
        let position = [x as f32 + HALF_WIDTH, y as f32, z as f32 + HALF_WIDTH];
        let moved = position != self.position;
        if moved {
            let mut pose = self.current_pose();
            pose.position = position;
            pose.y_origin.native_y = None;
            self.start_movement_interpolation(pose, 0, false, true);
        }
        opened || moved
    }

    /// The block an attached shulker stands in; a riding one follows its vehicle.
    fn shulker_block(&self) -> Option<[i32; 3]> {
        let data = |key: ActorDataKey| self.metadata.get(&key.wire_value());
        let attached = matches!(
            data(ActorDataKey::Attached),
            Some(ActorMetadataValue::Short(attached)) if *attached != 0
        );
        match data(ActorDataKey::AttachedPosition) {
            Some(ActorMetadataValue::BlockPosition(block))
                if attached && !self.flag(ActorFlag::Riding.wire_value()) =>
            {
                Some(*block)
            }
            _ => None,
        }
    }

    /// The axis the lid opens along and whether it opens towards positive coordinates.
    fn shulker_lid_direction(&self) -> Option<(usize, bool)> {
        if self.entity_fact.native_class != NativeEntityClass::Shulker {
            return None;
        }
        let face = match self.metadata.get(&ActorDataKey::AttachFace.wire_value()) {
            Some(ActorMetadataValue::Byte(face)) if !self.flag(ActorFlag::Riding.wire_value()) => {
                *face
            }
            _ => 0,
        };
        match face {
            0 => Some((1, true)),
            1 => Some((1, false)),
            2 => Some((2, true)),
            3 => Some((2, false)),
            4 => Some((0, true)),
            5 => Some((0, false)),
            _ => None,
        }
    }

    /// The box of a shulker with its feet at `position`, or `None` for any other actor.
    pub(super) fn shulker_box_at(&self, position: [f32; 3]) -> Option<ActorCollisionBounds> {
        let (axis, positive) = self.shulker_lid_direction()?;
        let opening = actor_animation::shulker_lid_opening(self.status.shulker_peek);
        let [x, y, z] = position;
        let mut min = [x - HALF_WIDTH, y, z - HALF_WIDTH];
        let mut max = [x + HALF_WIDTH, y + CLOSED_HEIGHT, z + HALF_WIDTH];
        if positive {
            max[axis] += opening;
        } else {
            min[axis] -= opening;
        }
        Some((
            min.map(|corner| corner + INSET),
            max.map(|corner| corner - INSET),
        ))
    }

    /// Deepest overlap, per axis in blocks, that a shulker lets movers around it be ejected from.
    pub(super) fn shulker_ejection_limit(&self) -> [f32; 3] {
        let mut limit = [0.0; 3];
        if let Some((axis, _)) = self.shulker_lid_direction() {
            limit[axis] =
                actor_animation::shulker_lid_opening(self.status.shulker_peek) * EJECTION_SCALE;
        }
        limit
    }
}

#[cfg(test)]
#[path = "shulker_tests.rs"]
mod tests;
