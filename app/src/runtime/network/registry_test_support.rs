//! Collision registries for tests that run real session startup and teardown systems.

use client_interaction::movement::PhysicsCollisionRegistries;

/// Supplies the collision owner captured by real session startup and teardown systems.
pub(crate) fn collision_resource() -> PhysicsCollisionRegistries {
    let breg = assets::pinned_block_registry_bytes();
    let preg = include_bytes!("../../../../crates/assets/data/block-physics-v2259.bin");
    let version = assets::active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(breg, version).unwrap();
    PhysicsCollisionRegistries::from_assets(breg, &records, preg, version).unwrap()
}
