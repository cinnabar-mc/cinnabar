//! Planting with a `minecraft:seed` item, with or without its crop on the stack.

use assets::facts::pack::PackBlock;
use client_world::WorldAuthority;
use protocol::{ItemSeed, VerifiedNetworkItemStack};

use crate::movement::PhysicsCollisionRegistries;

/// The seed component of `item` in the negotiated registry.
pub fn item_seed<'a>(
    player: &'a player_state::PlayerState,
    item: &VerifiedNetworkItemStack,
) -> Option<&'a ItemSeed> {
    let entry = player
        .inventory
        .ledger()
        .negotiated_item_entry(item.network_id())?;
    entry.components.as_ref()?.seed.as_deref()
}

/// The stack's planting rule when it has no block or carries a state of the crop itself.
/// A stack carrying a different block uses its ordinary block and item rules.
pub fn seed_for_stack<'a>(
    seed: Option<&'a ItemSeed>,
    item: &VerifiedNetworkItemStack,
    world: &WorldAuthority,
    collisions: &PhysicsCollisionRegistries,
) -> Option<&'a ItemSeed> {
    seed.filter(|seed| {
        item.block_runtime_id() == 0
            || super::held_block_store_id(world, item.block_runtime_id())
                .and_then(|block| collisions.block_identifier(world.network_id_mode(), block))
                == Some(seed.crop_result.as_ref())
    })
}

/// The cell a seed item plants into when used on `clicked`'s `face`, or `None` when the
/// use fails or depends on facts the client does not resolve.
///
/// The face must be the declared planting face and the cell beyond it must be air.
/// The clicked block must be a declared target or offer known solid support when the
/// rule allows solid surfaces. An empty rule without the solid-surface option uses farmland.
pub fn seed_planting_cell(
    seed: &protocol::ItemSeed,
    clicked: [i32; 3],
    face: u8,
    clicked_block: &str,
    has_solid_support: impl FnOnce() -> bool,
    is_air: impl FnOnce([i32; 3]) -> bool,
) -> Option<[i32; 3]> {
    if face != seed.plant_at_face {
        return None;
    }
    let accepted = if seed.plant_at.is_empty() && !seed.plant_at_any_solid_surface {
        clicked_block == PackBlock::Farmland.identifier()
    } else {
        seed.plant_at
            .iter()
            .any(|declared| same_block(declared, clicked_block))
            || (seed.plant_at_any_solid_surface && has_solid_support())
    };
    if !accepted {
        return None;
    }
    let cell = super::placement_cell(clicked, face);
    is_air(cell).then_some(cell)
}

/// Compares a declared block name with a registry identifier, including the legacy grass name.
/// Bare names are vanilla blocks.
fn same_block(declared: &str, identifier: &str) -> bool {
    let exact = if declared.contains(':') {
        declared == identifier
    } else {
        identifier.strip_prefix("minecraft:") == Some(declared)
    };
    exact
        || (matches!(declared, "grass" | "minecraft:grass")
            && assets::legacy_resource_pack_block_alias(identifier) == Some("grass"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Evaluates declared targets when solid face support is unavailable.
    fn plant_on_named_support(
        seed: &protocol::ItemSeed,
        clicked: [i32; 3],
        face: u8,
        block: &str,
        is_air: impl FnOnce([i32; 3]) -> bool,
    ) -> Option<[i32; 3]> {
        seed_planting_cell(seed, clicked, face, block, || false, is_air)
    }

    fn seed(plant_at: &[&str], face: u8) -> protocol::ItemSeed {
        protocol::ItemSeed {
            crop_result: "minecraft:wheat".into(),
            plant_at: plant_at.iter().map(|name| Arc::from(*name)).collect(),
            plant_at_any_solid_surface: false,
            plant_at_face: face,
        }
    }

    #[test]
    fn wheat_seeds_plant_above_the_top_of_farmland() {
        let wheat = seed(&["minecraft:farmland"], 1);
        assert_eq!(
            plant_on_named_support(&wheat, [4, 63, -2], 1, "minecraft:farmland", |cell| {
                cell == [4, 64, -2]
            }),
            Some([4, 64, -2])
        );
    }

    #[test]
    fn a_rule_without_targets_plants_only_on_farmland() {
        let pitcher = seed(&[], 1);
        let air = |_| true;
        assert!(
            plant_on_named_support(&pitcher, [0, 0, 0], 1, "minecraft:farmland", air).is_some()
        );
        assert!(plant_on_named_support(&pitcher, [0, 0, 0], 1, "minecraft:dirt", air).is_none());
    }

    #[test]
    fn other_faces_blocks_or_occupied_cells_do_not_plant() {
        let wheat = seed(&["minecraft:farmland"], 1);
        let air = |_| true;
        assert_eq!(
            plant_on_named_support(&wheat, [0, 0, 0], 2, "minecraft:farmland", air),
            None
        );
        assert_eq!(
            plant_on_named_support(&wheat, [0, 0, 0], 1, "minecraft:dirt", air),
            None
        );
        assert_eq!(
            plant_on_named_support(&wheat, [0, 0, 0], 1, "minecraft:farmland", |_| false),
            None
        );
    }

    #[test]
    fn bare_declared_names_match_only_vanilla_blocks() {
        let wart = seed(&["soul_sand"], 1);
        let air = |_| true;
        assert!(plant_on_named_support(&wart, [0, 0, 0], 1, "minecraft:soul_sand", air).is_some());
        assert!(plant_on_named_support(&wart, [0, 0, 0], 1, "custom:soul_sand", air).is_none());
    }

    #[test]
    fn legacy_grass_targets_plant_only_on_the_vanilla_grass_block() {
        for declared in ["grass", "minecraft:grass"] {
            let mut berries = seed(&[declared], 1);
            berries.crop_result = "minecraft:sweet_berry_bush".into();
            let air = |_| true;
            assert_eq!(
                plant_on_named_support(&berries, [0, 0, 0], 1, "minecraft:grass_block", air),
                Some([0, 1, 0])
            );
            for other in [
                "custom:grass",
                "custom:grass_block",
                "minecraft:short_grass",
            ] {
                assert_eq!(
                    plant_on_named_support(&berries, [0, 0, 0], 1, other, air),
                    None
                );
            }
        }
        let custom = seed(&["custom:grass"], 1);
        assert_eq!(
            plant_on_named_support(&custom, [0, 0, 0], 1, "minecraft:grass_block", |_| true),
            None
        );
    }

    #[test]
    fn hanging_crops_plant_below_the_clicked_bottom_face() {
        let berries = seed(&["cave_vines"], 0);
        assert_eq!(
            plant_on_named_support(&berries, [1, 70, 1], 0, "minecraft:cave_vines", |_| true),
            Some([1, 69, 1])
        );
    }

    #[test]
    fn solid_surface_planting_requires_known_support() {
        let mut berries = seed(&[], 0);
        berries.plant_at_any_solid_surface = true;
        assert_eq!(
            plant_on_named_support(&berries, [0, 0, 0], 0, "minecraft:stone", |_| true),
            None
        );
    }

    #[test]
    fn solid_surface_planting_requires_opt_in_the_right_face_and_air() {
        let mut berries = seed(&["cave_vines"], 0);
        let support = || true;
        let air = |_| true;
        let clicked = [0, 0, 0];
        let stone = "minecraft:stone";
        assert_eq!(
            seed_planting_cell(&berries, clicked, 0, stone, support, air),
            None
        );

        berries.plant_at_any_solid_surface = true;
        assert_eq!(
            seed_planting_cell(&berries, clicked, 0, stone, support, air),
            Some([0, -1, 0])
        );
        assert_eq!(
            seed_planting_cell(&berries, clicked, 1, stone, support, air),
            None
        );
        assert_eq!(
            seed_planting_cell(&berries, clicked, 0, stone, support, |_| false),
            None
        );
    }
}
