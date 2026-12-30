//! World facts one block use reads around its target.

use super::{UseSurroundings, held_block_store_id, placement_cell};
use crate::{
    interaction_authority::FrozenBlockObservation, melee::obstructs_placement,
    movement::PhysicsCollisionRegistries,
};
use assets::{
    NetworkIdMode,
    facts::{BlockFact, PlacementRule, block::replaceable_on_placement},
    registry::BlockTraits as T,
};
use client_world::WorldAuthority;
use sim::PaletteWorld;

/// The local player's pose when it uses a block.
#[derive(Debug, Clone, Copy)]
pub struct UsePose {
    /// Network (eye-offset) position.
    pub position: [f32; 3],
    pub sneaking: bool,
    pub sneak_profile: sim::SneakProfile,
}

/// Resolves build-over rules on a copy so the registry still describes the actual block.
pub(super) fn placement_fact(
    collisions: &PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    palette: &PaletteWorld<'_>,
    position: [i32; 3],
    id: u32,
    held: PlacementRule,
) -> BlockFact {
    let read = |id| {
        let mut fact = collisions.block_facts(mode, id);
        if !fact.traits.contains(T::REPLACEABLE)
            && collisions
                .block_identifier(mode, id)
                .is_some_and(replaceable_on_placement)
        {
            fact.traits.insert(T::REPLACEABLE);
        }
        fact
    };
    let mut fact = read(id);
    // Snow stacks separately. Other blocks replace partial snow or defer to the buried block.
    if fact.traits.contains(T::SNOW_LAYER) && held != PlacementRule::Snow {
        let replaceable = palette.extra_runtime_id(position).is_ok_and(|extra| {
            let other = read(extra);
            if other.traits.contains(T::AIR) {
                !fact.traits.contains(T::FULL_TOP_SUPPORT)
            } else {
                other.traits.contains(T::REPLACEABLE)
            }
        });
        fact.traits.set(T::REPLACEABLE, replaceable);
    }
    fact
}

impl UseSurroundings {
    /// Reads the clicked and placed cells through `palette`, which records every column read.
    pub fn observe(
        world: &WorldAuthority,
        collisions: &PhysicsCollisionRegistries,
        palette: &PaletteWorld<'_>,
        observed: &FrozenBlockObservation,
        pose: UsePose,
    ) -> Self {
        let mode = world.network_id_mode();
        let target = &observed.target;
        let held = held_block_store_id(world, observed.selection.item.block_runtime_id());
        let held_fact = held
            .map(|block| collisions.block_facts(mode, block))
            .unwrap_or_default();
        let placement = |position, id| {
            placement_fact(collisions, mode, palette, position, id, held_fact.placement)
        };
        let fact = |position| {
            let runtime_id = if palette.is_air(position).ok()? {
                world.air_block_id()
            } else {
                palette.primary_runtime_id(position).ok()?
            };
            Some(placement(position, runtime_id))
        };
        let [x, y, z] = pose.position;
        let feet = [
            f64::from(x),
            f64::from(y - protocol::PLAYER_NETWORK_OFFSET),
            f64::from(z),
        ];
        let half_width = sim::PLAYER_WIDTH * 0.5;
        let height = sim::MovementMode::Walking.hitbox_height(pose.sneaking, pose.sneak_profile);
        let mut surroundings = Self {
            clicked: placement(target.position, target.runtime_id),
            clicked_canonical_state: collisions
                .block_canonical_state(mode, target.runtime_id)
                .map(str::to_owned),
            held: held_fact,
            neighbor: fact(placement_cell(target.position, target.face)).unwrap_or_default(),
            player_box: (
                [feet[0] - half_width, feet[1], feet[2] - half_width],
                [feet[0] + half_width, feet[1] + height, feet[2] + half_width],
            ),
            actor_boxes: world
                .remote_actors()
                .filter(|actor| obstructs_placement(actor))
                .filter_map(|actor| actor.bounding_box())
                .map(|(min, max)| (min.map(f64::from), max.map(f64::from)))
                .collect(),
            sneaking: pose.sneaking,
            placed_boxes: None,
        };
        if let Some(held) = held {
            surroundings.set_placed_collision_shapes(
                collisions.registry(mode),
                held,
                target.position,
                target.face,
            );
        }
        surroundings
    }
}
