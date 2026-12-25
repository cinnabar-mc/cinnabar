//! Cold build cost of every lookup table a launch and first join derive from the pinned registry.
//!
//! Prints each table's allocations. Pass table names to build only those, which isolates one
//! table under an instruction counter; the first table built also reads any shared index.

use std::{hint::black_box, path::Path};

use assets::{NetworkIdMode, facts};
use gameplay::movement::PhysicsCollisionRegistries;

#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

const PHYSICS: &[u8] = include_bytes!("../../assets/data/block-physics-v2259.bin");

/// Binds the shipped physics carrier as startup does.
fn collisions() {
    black_box(
        PhysicsCollisionRegistries::bind_coherent_assets(
            assets::pinned_block_registry_bytes(),
            PHYSICS,
            Path::new("physics"),
            Path::new("world"),
            assets::active_content_registry_protocol(),
        )
        .expect("shipped carriers bind"),
    );
}

const TABLES: [(&str, fn()); 7] = [
    ("presentation", || {
        black_box(assets::block_presentation_state::pinned_block_presentation_states());
    }),
    ("collisions", collisions),
    ("beacon-tints", || {
        black_box(assets::BeaconTintCatalog::pinned());
    }),
    ("block-entities", || {
        black_box(facts::BlockEntityFacts::pinned());
    }),
    ("liquid", || {
        black_box(facts::liquid::pinned_facts(NetworkIdMode::Sequential, 0));
    }),
    ("links", || {
        black_box(facts::connection::pinned_links_as_unit_cube(
            NetworkIdMode::Sequential,
            0,
        ));
    }),
    ("hashed-ids", || {
        black_box(assets::pinned_block_sequential_id(0));
    }),
];

#[expect(clippy::print_stdout, reason = "reports benchmark allocation counts")]
fn main() {
    let selected: Vec<_> = std::env::args()
        .skip(1)
        .filter(|argument| !argument.starts_with("--"))
        .collect();
    // Startup hashes the pinned carriers before any table is built.
    black_box(assets::pinned_world_provenance());
    black_box(assets::active_content_registry_protocol());
    for (name, build) in TABLES {
        if selected.is_empty() || selected.iter().any(|selected| selected == name) {
            let ((), allocations) = test_alloc::measure(build);
            println!(
                "{name}: {} allocations, {} bytes",
                allocations.calls, allocations.bytes
            );
        }
    }
}
