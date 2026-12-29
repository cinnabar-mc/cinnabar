//! Limits on ejecting a player or boat from blocks it overlaps.
//!
//! Two consecutive overlapping ticks eject freely. A mover still embedded after them stops
//! colliding with what it overlaps, so a sealed pocket cannot bounce it back and forth.

use serde::{Deserialize, Serialize};

use super::{
    MovementInput, PlayerState, SimulationError,
    environment::{contains, inside_cells},
    scaffolding::ScaffoldingView,
};
use crate::{Aabb, ActorMover, CollisionWorld, ProvenancedCollider, Vec3, WorldCollisionIdentity};

/// In blocks. A deeper overlap does not collide at all, letting the player walk out of it.
pub(super) const EJECTION_LIMIT: f32 = 1.0;
/// A player's limit once ejection is suppressed. Boats have none.
const SUPPRESSED_PLAYER_LIMIT: f32 = 0.01;
const NUDGE_SPEED: f32 = 0.1;
const MIN_DIRECTION_LENGTH: f32 = 1.0e-4;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Depenetration {
    overlapped: bool,
    stuck: bool,
    pushes_to_space: bool,
}

impl Depenetration {
    pub(super) const NONE: Self = Self {
        overlapped: false,
        stuck: false,
        pushes_to_space: false,
    };

    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn player_limit(self) -> f32 {
        self.limit(SUPPRESSED_PLAYER_LIMIT)
    }

    pub(super) fn boat_limit(self) -> f32 {
        self.limit(0.0)
    }

    fn limit(self, suppressed: f32) -> f32 {
        if self.stuck || self.pushes_to_space {
            suppressed
        } else {
            EJECTION_LIMIT
        }
    }

    pub(super) fn after_move(self, overlapped: bool, pushes_to_space: bool) -> Self {
        Self {
            overlapped,
            stuck: overlapped && (self.overlapped || self.stuck),
            pushes_to_space,
        }
    }
}

/// Settles the ejection limit for the next tick and nudges a player embedded in blocks towards
/// open space. One-way blocks the body stands in and solid actors neither push it nor obstruct
/// the nudge.
pub(super) fn finish_tick(
    world: &impl CollisionWorld,
    next: &mut PlayerState,
    input: &MovementInput,
    overlapped: bool,
    descend_through: bool,
    identity: &mut WorldCollisionIdentity,
) -> Result<(), SimulationError> {
    let pushes_to_space = input.push_towards_closest_space;
    if !overlapped {
        next.depenetration = next.depenetration.after_move(false, pushes_to_space);
        return Ok(());
    }
    let player = next.collision_box(next.hitbox_height(*input));
    let reach = Vec3::new(1.0, 0.0, 1.0);
    let query = Aabb::new(player.min - reach, player.max + reach);
    crate::world::validate_collision_query(query)?;
    let nearby = ScaffoldingView::new(world, player, descend_through)
        .with_powder_snow(next.fall_distance, input.can_stand_on_snow)
        .collision_boxes_with_provenance(query)?;
    *identity = identity.merge(&nearby.identity)?;
    let cells = inside_cells(player)?;
    let (entered, _): (Vec<ProvenancedCollider>, _) = nearby.value.iter().partition(|collider| {
        collider.aabb.intersects(player)
            && collider.block.is_some_and(|block| contains(cells, block))
            && collider.runtime_id.is_some_and(|id| world.is_one_way(id))
    });
    next.depenetration = next
        .depenetration
        .after_move(true, pushes_to_space || !entered.is_empty());
    if !pushes_to_space || input.eased {
        return Ok(());
    }
    let actors = world.actor_boxes(ActorMover::Player, query);
    let pushing = nearby
        .value
        .iter()
        .filter(|collider| is_terrain(collider, &actors))
        .map(|collider| collider.aabb)
        .filter(|shape| !entered.iter().any(|ignored| encloses(ignored.aabb, *shape)))
        .collect::<Vec<_>>();
    let [x, z] = nudge(player, &pushing);
    next.velocity.x = f64::from(nudged_speed(next.velocity.x as f32, x));
    next.velocity.z = f64::from(nudged_speed(next.velocity.z as f32, z));
    Ok(())
}

/// Whether `collider` is none of the solid `actors` around it.
pub(super) fn is_terrain(collider: &ProvenancedCollider, actors: &[Aabb]) -> bool {
    collider.block.is_some() || !actors.contains(&collider.aabb)
}

pub(super) fn encloses(outer: Aabb, inner: Aabb) -> bool {
    (0..3).all(|axis| outer.min[axis] <= inner.min[axis] && inner.max[axis] <= outer.max[axis])
}

/// An axis whose exit is occupied turns around, and one blocked on both sides is dropped, so the
/// nudge never pushes deeper into neighbouring shapes.
fn nudge(player: Aabb, nearby: &[Aabb]) -> [f32; 2] {
    let (overlapped, others): (Vec<Aabb>, Vec<Aabb>) = nearby
        .iter()
        .copied()
        .partition(|shape| shape.intersects(player));
    if overlapped.is_empty() {
        return [0.0; 2];
    }
    let half = |bounds: Aabb, axis| (bounds.max[axis] as f32 - bounds.min[axis] as f32) * 0.5;
    let centre = |bounds: Aabb, axis| half(bounds, axis) + bounds.min[axis] as f32;
    let share = 1.0 / overlapped.len() as f32;
    let average = [0, 2].map(|axis| {
        share
            * overlapped
                .iter()
                .fold(0.0, |sum, shape| sum + centre(*shape, axis))
    });
    let mut direction = [
        centre(player, 0) - average[0],
        centre(player, 2) - average[1],
    ];
    if direction.iter().all(|axis| axis.abs() < f32::EPSILON) {
        direction = [1.0; 2];
    }

    let mut probe = player;
    for (slot, axis) in [0, 2].into_iter().enumerate() {
        probe.min[axis] = f64::from(average[slot] - half(player, axis));
        probe.max[axis] = f64::from(average[slot] + half(player, axis));
    }
    let occupied = |axis: usize, step: f32| {
        let mut offset = Vec3::ZERO;
        offset[axis] = f64::from(step);
        let reach = probe.swept(offset);
        others.iter().any(|shape| shape.intersects(reach))
    };
    for (slot, axis) in [0, 2].into_iter().enumerate() {
        let step = if direction[slot] == 0.0 {
            0.0
        } else {
            direction[slot].signum()
        };
        if occupied(axis, step) {
            direction[slot] = if occupied(axis, -step) {
                0.0
            } else {
                -direction[slot]
            };
        }
    }

    let [x, z] = direction;
    let length = (z * z + x * x).sqrt();
    if length < MIN_DIRECTION_LENGTH {
        return [0.0; 2];
    }
    [x, z].map(|axis| axis / length * NUDGE_SPEED)
}

fn nudged_speed(speed: f32, nudge: f32) -> f32 {
    let limit = nudge.abs();
    if limit > speed.abs() {
        (speed + nudge).clamp(-limit, limit)
    } else {
        speed
    }
}
