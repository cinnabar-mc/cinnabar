//! Pinned lookup tables must equal the ones derived from the complete registry decode.

use super::*;
use crate::{
    BeaconTintCatalog, NetworkIdMode,
    block_presentation_state::{BlockPresentationStates, pinned_block_presentation_states},
    facts::{
        BlockEntityFacts, BlockEntityFactsPayload, BlockProperty, StateValue,
        block::RESERVED_BLOCK_NAME,
        connection::{links_as_unit_cube, pinned_links_as_unit_cube},
        liquid::{BlockLiquidFacts, pinned_facts},
        pack::PackBlock,
    },
};

/// The independent authority: every record with its state facts decoded and validated.
fn complete() -> Box<[RegistryRecord]> {
    read_registry_for_protocol(
        crate::pinned_block_registry_bytes(),
        crate::active_content_registry_protocol(),
    )
    .unwrap()
}

/// Both runtime IDs of `record`, each with its ID space.
fn ids(record: &RegistryRecord) -> [(NetworkIdMode, u32); 2] {
    [
        (NetworkIdMode::Sequential, record.sequential_id),
        (NetworkIdMode::Hashed, record.network_hash),
    ]
}

/// An ID in each space that no pinned state owns.
fn unknown_ids(records: &[RegistryRecord]) -> [(NetworkIdMode, u32); 2] {
    let hash = (0..)
        .find(|hash| records.iter().all(|record| record.network_hash != *hash))
        .unwrap();
    [
        (NetworkIdMode::Sequential, records.len() as u32),
        (NetworkIdMode::Hashed, hash),
    ]
}

#[test]
fn pinned_block_tables_match_the_complete_registry_in_both_id_spaces() {
    let records = complete();
    let tints = BeaconTintCatalog::pinned();
    let presentation = BlockPresentationStates::from_records(&records);
    for record in &records {
        assert_eq!(
            crate::pinned_block_sequential_id(record.network_hash),
            Some(record.sequential_id)
        );
        let water = record.traits.contains(BlockTraits::WATER);
        let liquid = (record.name.as_ref() != RESERVED_BLOCK_NAME).then(|| BlockLiquidFacts {
            air: record.traits.contains(BlockTraits::AIR),
            water,
            water_source: water
                && record.property(BlockProperty::LiquidDepth) == Some(&StateValue::Int(0)),
            can_contain_liquid_source: record
                .traits
                .contains(BlockTraits::CAN_CONTAIN_LIQUID_SOURCE),
            full_cell_barrier: (record.name.as_ref() == PackBlock::Beacon.identifier())
                .then_some(true),
        });
        for (mode, id) in ids(record) {
            let state = format!("{} {} {mode:?}", record.name, record.canonical_state);
            assert_eq!(tints.get(mode, id), record.beacon_tint, "{state}");
            assert_eq!(pinned_facts(mode, id), liquid, "{state}");
            assert_eq!(
                pinned_links_as_unit_cube(mode, id),
                links_as_unit_cube(record),
                "{state}"
            );
            assert_eq!(
                pinned_block_presentation_states().get(mode, id),
                presentation.get(mode, id),
                "{state}"
            );
        }
    }
    let sources = records.iter().filter(|record| {
        pinned_facts(NetworkIdMode::Sequential, record.sequential_id)
            .is_some_and(|facts| facts.water_source)
    });
    assert!(sources.count() > 0, "water sources stay classified");
    for (mode, id) in unknown_ids(&records) {
        assert_eq!(tints.get(mode, id), BeaconTint::Unresolved);
        assert_eq!(pinned_facts(mode, id), None);
        assert!(!pinned_links_as_unit_cube(mode, id));
        assert_eq!(
            pinned_block_presentation_states().get(mode, id),
            Default::default()
        );
    }
}

#[test]
fn pinned_block_entities_match_the_checked_registry_binding() {
    let checked = BlockEntityFacts::decode(
        include_bytes!("../../data/block-entities-v2259.json"),
        crate::pinned_block_registry_bytes(),
    )
    .unwrap();
    let pinned = BlockEntityFacts::pinned();
    let digest = crate::pinned_world_provenance().block_registry_sha256;
    assert_eq!(pinned.entries(), checked.entries());
    let records = complete();
    for (mode, id) in records.iter().flat_map(ids).chain(unknown_ids(&records)) {
        let backing = pinned.for_registry(id, mode, digest);
        assert_eq!(backing, checked.for_registry(id, mode, digest));
        assert_eq!(pinned.for_registry(id, mode, [0; 32]), None);
        if mode == NetworkIdMode::Sequential {
            assert_eq!(pinned.get(id), checked.get(id));
            assert_eq!(pinned.get(id), backing);
        }
    }
}

#[test]
fn pinned_block_entities_reject_a_table_stamped_for_another_protocol() {
    let mut payload: BlockEntityFactsPayload =
        serde_json::from_slice(include_bytes!("../../data/block-entities-v2259.json")).unwrap();
    payload.protocol = 0;
    assert_eq!(
        BlockEntityFacts::bind_pinned(payload).unwrap_err(),
        "block-entity table is for another protocol"
    );
}

#[test]
fn pinned_tables_do_not_decode_registry_records() {
    let _ = crate::registry::pinned_block_identities();
    let (_, allocations) = test_alloc::count(BeaconTintCatalog::pinned);
    assert!(
        allocations <= 2,
        "one table per ID space, got {allocations}"
    );
}

#[test]
fn physics_binding_decodes_the_block_registry_once() {
    let physics = include_bytes!("../../data/block-physics-v2259.bin");
    let blocks = crate::pinned_block_registry_bytes();
    let protocol = crate::active_content_registry_protocol();
    let records = complete();
    let (_, supplied) = test_alloc::count(|| {
        crate::read_physics_registry_for_protocol(physics, blocks, &records, protocol).unwrap()
    });
    let (_, bound) = test_alloc::count(|| {
        crate::PhysicsRegistry::read_with_blocks(physics, blocks, protocol).unwrap()
    });
    assert!(
        bound <= supplied,
        "{bound} allocations, {supplied} with supplied records"
    );
}

#[test]
fn shared_state_projection_preserves_pinned_facts_and_both_carrier_hashes() {
    use sha2::{Digest, Sha256};
    let preg = include_bytes!("../../data/block-physics-v2259.bin");
    let breg = crate::pinned_block_registry_bytes();
    let mut visited = 0;
    let (records, physics, facts) = crate::PhysicsRegistry::read_with_facts(
        preg,
        breg,
        crate::active_content_registry_protocol(),
        |record, _| {
            assert_eq!(record.sequential_id as usize, visited);
            visited += 1;
        },
    )
    .unwrap();
    assert_eq!(visited, records.len());
    assert_eq!(physics.sha256(), <[u8; 32]>::from(Sha256::digest(preg)));
    assert_eq!(
        physics.breg_sha256(),
        <[u8; 32]>::from(Sha256::digest(breg))
    );
    let expected = crate::facts::BlockFacts::new(&records).unwrap();
    for record in &records {
        let id = record.sequential_id;
        assert_eq!(facts.get(id), expected.get(id));
        assert!(std::ptr::eq(
            physics.by_sequential_id(id).unwrap(),
            physics.by_network_hash(record.network_hash).unwrap()
        ));
    }
}
