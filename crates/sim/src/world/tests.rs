/// Loads the shipped geometry bound to the active block registry.
pub(super) fn compiled_fixture() -> (Box<[assets::RegistryRecord]>, assets::PhysicsRegistry) {
    let breg = assets::pinned_block_registry_bytes();
    let protocol = assets::active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(breg, protocol).unwrap();
    let bytes = include_bytes!("../../../assets/data/block-physics-v2259.bin");
    let registry =
        assets::read_physics_registry_for_protocol(bytes, breg, &records, protocol).unwrap();
    (records, registry)
}
