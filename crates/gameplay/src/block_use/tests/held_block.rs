//! The stack's block state can belong to a different item than the one in the hotbar.

use super::{GameModeCapabilities, LocalUse, PlayerGameMode, network_item, verified};
use crate::{
    block_use::{
        BuildIntention, PlacementTarget, UseFacts, UsePose, UseScene, held_placement_block,
    },
    interaction_authority::FrozenBlockObservation,
    movement::PhysicsCollisionRegistries,
};
use client_world::WorldAuthority;
use std::sync::{Arc, OnceLock};
use world::{BlockUpdate, SubChunkKey};

/// Binds the retail item names and collision shapes in the negotiated ID space.
fn fixture(hashed: bool) -> (WorldAuthority, &'static PhysicsCollisionRegistries) {
    static COLLISIONS: OnceLock<PhysicsCollisionRegistries> = OnceLock::new();
    let collisions = COLLISIONS.get_or_init(|| {
        let bytes = assets::pinned_block_registry_bytes();
        let version = assets::active_content_registry_protocol();
        PhysicsCollisionRegistries::from_assets(
            bytes,
            &assets::read_registry_for_protocol(bytes, version).unwrap(),
            include_bytes!("../../../../assets/data/block-physics-v2259.bin"),
            version,
        )
        .unwrap()
    });
    let game = protocol::test_support::startup::with_block_definitions([], hashed);
    let mut world = WorldAuthority::new(
        game.world,
        Arc::new(assets::RuntimeAssets::registry_only()),
        None,
        [0.0; 3],
        None,
    );
    assert!(world.seed_item_registry(protocol::ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    }));
    (world, collisions)
}

/// Places two blocks along the side of a ledge without an intervening server update.
fn bridge(item: &str, carried: &str, hashed: bool) {
    let (mut world, collisions) = fixture(hashed);
    let mode = world.network_id_mode();
    let id = |name| collisions.block_default_runtime_id(mode, name).unwrap();
    let stack = verified(network_item(
        world.item_network_id(item).unwrap(),
        id(carried).cast_signed(),
    ));
    let facts = UseFacts {
        abilities: GameModeCapabilities::for_mode(PlayerGameMode::Survival),
        can_eat: false,
        traits: Default::default(),
        pose: UsePose {
            position: [8.5, 9.0 + protocol::PLAYER_NETWORK_OFFSET, 8.5],
            sneaking: false,
            sneak_profile: Default::default(),
        },
        rotation: [60.0, 0.0],
        ready: true,
        seed: None,
        skip_interaction: false,
    };
    let key = SubChunkKey::new(0, 0, 0, 0);
    world.mark_sub_chunk_loaded(key).unwrap();
    let mut support = id("minecraft:stone");
    let mut intention = BuildIntention::default();
    for z in [8, 9] {
        world
            .update_block(
                key,
                BlockUpdate::new(8, 8, z, 0, support),
                world.air_block_id(),
            )
            .unwrap();
        let pick = PlacementTarget {
            position: [8, 8, z.into()],
            face: if z == 8 { 3 } else { 1 },
        };
        let target = intention
            .target(
                Some(pick),
                facts.pose.position,
                [8.5, 8.0, 9.5],
                [0.0, 0.0, 0.22],
                false,
            )
            .unwrap();
        let mut hit = FrozenBlockObservation::fixture(target.position, target.face, stack.clone());
        hit.target.runtime_id = support;
        let palette = sim::PaletteWorld::new(
            world.terrain(),
            collisions.registry(mode),
            0,
            Default::default(),
        );
        let scene = UseScene {
            world: &world,
            collisions,
            palette: &palette,
        };
        let plan = scene.plan(&hit, &facts).unwrap();
        assert_eq!(plan.outcome, LocalUse::Place);
        let destination = [8, 8, i32::from(z) + 1];
        assert_eq!(
            plan.cells,
            Some(vec![(destination, 0, id(item))]),
            "{item} carrying {carried}"
        );
        intention.record(
            z != 8,
            plan.destination,
            plan.outcome,
            plan.has_build_intention(collisions, mode),
            false,
            hit.target.hit_world,
        );
        support = plan.cells.unwrap()[0].2;
        assert!(collisions.block_is_full_cube(mode, support));
    }
}

#[test]
fn placement_keeps_variant_data_and_explicit_non_block_stacks() {
    let (world, collisions) = fixture(false);
    let mode = world.network_id_mode();
    let block = collisions
        .block_default_runtime_id(mode, "minecraft:granite")
        .unwrap();
    let stone = world.item_network_id("minecraft:stone").unwrap();
    let mut variant = network_item(stone, block.cast_signed());
    variant.metadata = 1;
    assert_eq!(
        held_placement_block(&world, collisions, &verified(variant)),
        Some(block)
    );
    assert_eq!(
        held_placement_block(&world, collisions, &verified(network_item(stone, 0))),
        None
    );
}

#[test]
fn placement_keeps_server_declared_sandstone_stairs() {
    assert_placement_keeps_declared_block("minecraft:sandstone", "minecraft:sandstone_stairs");
}

#[test]
fn placement_keeps_server_declared_oak_slab() {
    assert_placement_keeps_declared_block("minecraft:stone", "minecraft:oak_slab");
}

/// A conflicting block placer keeps the carried state in either palette ID mode.
fn assert_placement_keeps_declared_block(item: &str, declared: &str) {
    for hashed in [false, true] {
        let (mut world, collisions) = fixture(hashed);
        let network_id = world.item_network_id(item).unwrap();
        let mut entry = protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.network_id == network_id)
            .unwrap()
            .clone();
        entry.component_based = true;
        entry.version = protocol::ItemRegistryVersion::DataDriven;
        entry.canonical_empty_component_data = false;
        entry.components = Some(Arc::new(protocol::ItemComponents {
            block_placer: Some(Arc::from(declared)),
            ..Default::default()
        }));
        assert!(world.seed_item_registry(protocol::ItemRegistryEvent {
            entries: Arc::from([entry]),
        }));

        let block = collisions
            .block_default_runtime_id(world.network_id_mode(), declared)
            .unwrap();
        let stack = verified(network_item(network_id, block.cast_signed()));
        assert_eq!(
            held_placement_block(&world, collisions, &stack),
            Some(block)
        );
    }
}

#[test]
fn cobblestone_with_a_wall_state_supports_the_next_placement() {
    for hashed in [false, true] {
        bridge(
            "minecraft:cobblestone",
            "minecraft:stone_brick_wall",
            hashed,
        );
    }
}

#[test]
fn sandstone_with_a_stair_state_supports_the_next_placement() {
    for hashed in [false, true] {
        bridge(
            "minecraft:sandstone",
            "minecraft:red_concrete_stairs",
            hashed,
        );
    }
}
