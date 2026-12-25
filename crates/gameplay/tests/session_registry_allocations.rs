//! Allocation counts of installing a session's block tables over the captured carrier.

use std::path::Path;

use gameplay::movement::PhysicsCollisionRegistries;

#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

/// Runs one join over a snapshot of `base`, as the join preparation worker does.
#[inline(never)]
fn join(
    base: &PhysicsCollisionRegistries,
    custom: &protocol::CustomBlocks,
    hashed: bool,
) -> (PhysicsCollisionRegistries, test_alloc::Allocations) {
    let mut joined = base.clone();
    let (_, allocations) = test_alloc::measure(|| joined.begin_session_blocks(custom, hashed));
    (joined, allocations)
}

#[test]
fn a_join_without_custom_blocks_copies_no_block_table() {
    let carrier = PhysicsCollisionRegistries::bind_coherent_assets(
        assets::pinned_block_registry_bytes(),
        include_bytes!("../../assets/data/block-physics-v2259.bin"),
        Path::new("installed/physics/block-physics.bin"),
        Path::new("installed/assets/world.mcbea"),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let records = carrier.available_record_count();
    let none = protocol::CustomBlocks::default();
    let custom = protocol::CustomBlocks::from_definitions([("test:block", [10, 0, 0].as_slice())]);
    for hashed in [false, true] {
        let (_, first) = join(&carrier, &none, hashed);
        assert!(first.calls < records / 100, "{first:?}");

        let (previous, _) = join(&carrier, &custom, hashed);
        let (cleared, _) = join(&previous, &none, hashed);
        let (_, rejoined) = join(&cleared, &none, hashed);
        assert!(rejoined.calls < records / 100, "{rejoined:?}");
    }
}
