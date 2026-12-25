//! World facts one block use reads around its target.

use super::{UseSurroundings, held_block_store_id, placement_cell};
use crate::{
    interaction_authority::FrozenBlockObservation, melee::obstructs_placement,
    movement::PhysicsCollisionRegistries,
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
        let fact = |position| {
            let runtime_id = if palette.is_air(position).ok()? {
                world.air_block_id()
            } else {
                palette.primary_runtime_id(position).ok()?
            };
            Some(collisions.block_facts(mode, runtime_id))
        };
        let [x, y, z] = pose.position;
        let feet = [
            f64::from(x),
            f64::from(y - protocol::PLAYER_NETWORK_OFFSET),
            f64::from(z),
        ];
        let half_width = sim::PLAYER_WIDTH * 0.5;
        let height = sim::MovementMode::Walking.hitbox_height(pose.sneaking, pose.sneak_profile);
        let held = held_block_store_id(world, observed.selection.item.block_runtime_id());
        let mut surroundings = Self {
            clicked: collisions.block_facts(mode, target.runtime_id),
            clicked_canonical_state: collisions
                .block_canonical_state(mode, target.runtime_id)
                .map(str::to_owned),
            held: held
                .map(|block| collisions.block_facts(mode, block))
                .unwrap_or_default(),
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
