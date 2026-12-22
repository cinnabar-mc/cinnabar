use assets::{
    AssetError, BlockPhysicsFlags, BlockPhysicsRecord, PhysicsRegistry, RegistryRecord,
    SurfaceResponse, physics_registry_header_protocol, read_physics_registry,
    read_physics_registry_for_protocol, read_registry, read_registry_for_protocol,
    registry_header_protocol,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const BREG: &[u8] = include_bytes!("../../data/block-registry-v1001.bin");

fn valid_preg(records: &[RegistryRecord]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(assets::registry::LEGACY_PHYSICS_REGISTRY_MAGIC);
    bytes.extend_from_slice(&1001_u32.to_le_bytes());
    bytes.extend_from_slice(&u32::try_from(records.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(&Sha256::digest(BREG));
    for record in records {
        bytes.extend_from_slice(&record.sequential_id.to_le_bytes());
        bytes.extend_from_slice(&record.network_hash.to_le_bytes());
        let water = record.name.as_ref() == "minecraft:water"
            || record.name.as_ref() == "minecraft:flowing_water"
            || record.name.as_ref() == "minecraft:bubble_column";
        let lava = record.name.as_ref() == "minecraft:lava"
            || record.name.as_ref() == "minecraft:flowing_lava";
        let fluid = water || lava;
        let boxes = if fluid {
            &[][..]
        } else {
            record.collision_seed.boxes.as_ref()
        };
        let mut flags = BlockPhysicsFlags::empty();
        if boxes.is_empty() {
            flags |= BlockPhysicsFlags::PASSABLE;
        }
        if water {
            flags |= BlockPhysicsFlags::WATER;
        }
        if lava {
            flags |= BlockPhysicsFlags::LAVA;
        }
        let bubble = record.name.as_ref() == "minecraft:bubble_column";
        let response = if bubble && record.canonical_state.contains("\"value\":1") {
            SurfaceResponse::BubbleDown
        } else if bubble {
            SurfaceResponse::BubbleUp
        } else {
            SurfaceResponse::None
        };
        bytes.push(u8::try_from(boxes.len()).unwrap());
        bytes.push(flags.bits());
        bytes.push(response as u8);
        bytes.push(0);
        bytes.extend_from_slice(&60_000_000_u32.to_le_bytes());
        bytes.extend_from_slice(&100_000_000_u32.to_le_bytes());
        bytes.extend_from_slice(&100_000_000_u32.to_le_bytes());
        bytes.extend_from_slice(&(if fluid { 100_000_000_i32 } else { 0 }).to_le_bytes());
        for collision_box in boxes {
            for coordinate in [
                collision_box.min_x,
                collision_box.min_y,
                collision_box.min_z,
                collision_box.max_x,
                collision_box.max_y,
                collision_box.max_z,
            ] {
                bytes.extend_from_slice(&coordinate.to_le_bytes());
            }
        }
    }
    append_digest(bytes)
}

fn append_digest(mut bytes: Vec<u8>) -> Vec<u8> {
    let digest = Sha256::digest(&bytes);
    bytes.extend_from_slice(&digest);
    bytes
}

fn resign(bytes: &mut Vec<u8>) {
    bytes.truncate(bytes.len() - 32);
    let digest = Sha256::digest(&bytes);
    bytes.extend_from_slice(&digest);
}

#[test]
fn preg1001_public_decoder_contract_is_available() {
    let _: Option<BlockPhysicsRecord> = None;
    let _: Option<PhysicsRegistry> = None;
    let _ = BlockPhysicsFlags::WATER;
    let _ = SurfaceResponse::None;
    let _ = read_physics_registry;
}

#[test]
fn decodes_exact_breg_bound_identity_and_lookups() {
    let records = read_registry(BREG).unwrap();
    let preg = valid_preg(&records);
    let registry = read_physics_registry(&preg, BREG, &records).unwrap();
    assert_eq!(registry.len(), records.len());
    assert!(!registry.is_empty());
    assert_eq!(registry.sha256(), Sha256::digest(&preg).as_slice());
    assert_eq!(registry.breg_sha256(), Sha256::digest(BREG).as_slice());

    let water_identity = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:water")
        .unwrap();
    let water: &BlockPhysicsRecord = registry
        .by_sequential_id(water_identity.sequential_id)
        .unwrap();
    assert!(water.flags.contains(BlockPhysicsFlags::WATER));
    assert!(water.fluid_height_blocks() > 0.0);
    assert_eq!(water.surface_response, SurfaceResponse::None);
    assert_eq!(registry.by_network_hash(water.network_hash), Some(water));
    assert_eq!(water.friction(), 0.6);
    assert_eq!(water.horizontal_speed_factor(), 1.0);
    assert_eq!(water.vertical_speed_factor(), 1.0);

    let compound_identity = records
        .iter()
        .find(|record| record.collision_seed.boxes.len() > 1)
        .expect("compound collision state");
    let compound = registry
        .by_sequential_id(compound_identity.sequential_id)
        .unwrap();
    assert_eq!(
        compound.boxes.as_ref(),
        compound_identity.collision_seed.boxes.as_ref()
    );

    let ladder_boxes = records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:ladder")
        .map(|record| {
            let decoded = registry.by_sequential_id(record.sequential_id).unwrap();
            assert_eq!(decoded.boxes.as_ref(), record.collision_seed.boxes.as_ref());
            decoded.boxes.to_vec()
        })
        .collect::<HashSet<_>>();
    assert!(ladder_boxes.len() >= 4, "ladder orientations collapsed");

    let stone_identity = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:stone")
        .expect("ordinary full solid");
    let stone = registry
        .by_sequential_id(stone_identity.sequential_id)
        .unwrap();
    assert!(!stone.flags.contains(BlockPhysicsFlags::PASSABLE));
    assert_eq!(stone.boxes.len(), 1);
    assert_eq!(stone.boxes[0].min_x, 0);
    assert_eq!(stone.boxes[0].max_x, 100_000_000);
}

#[test]
fn rejects_stale_or_malformed_carriers_without_partial_acceptance() {
    let records = read_registry(BREG).unwrap();
    let valid = valid_preg(&records);
    let first_record = 48;
    for (name, mutate) in [
        ("magic", (0, b'X')),
        ("protocol", (8, 0)),
        ("BREG hash", (16, 0)),
        ("identity", (first_record, 1)),
        ("flags", (first_record + 9, 0x80)),
        ("surface", (first_record + 10, 0xff)),
        ("reserved", (first_record + 11, 1)),
    ] {
        let mut broken = valid.clone();
        broken[mutate.0] = mutate.1;
        resign(&mut broken);
        let error = read_physics_registry(&broken, BREG, &records).unwrap_err();
        assert!(!error.to_string().is_empty(), "{name}");
    }

    let mut corrupt_digest = valid.clone();
    *corrupt_digest.last_mut().unwrap() ^= 1;
    assert!(read_physics_registry(&corrupt_digest, BREG, &records).is_err());

    let mut trailing = valid.clone();
    trailing.truncate(trailing.len() - 32);
    trailing.push(0);
    trailing = append_digest(trailing);
    assert!(read_physics_registry(&trailing, BREG, &records).is_err());

    let mut too_many_boxes = valid.clone();
    too_many_boxes[first_record + 8] = 33;
    resign(&mut too_many_boxes);
    assert!(read_physics_registry(&too_many_boxes, BREG, &records).is_err());

    let mut zero_scalar = valid.clone();
    zero_scalar[first_record + 12..first_record + 16].fill(0);
    resign(&mut zero_scalar);
    assert!(read_physics_registry(&zero_scalar, BREG, &records).is_err());

    let mut inverted_box = valid.clone();
    inverted_box[first_record + 8] = 1;
    let box_bytes = [2_i32, 0, 0, 1, 1, 1]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect::<Vec<_>>();
    inverted_box.splice(first_record + 28..first_record + 28, box_bytes);
    resign(&mut inverted_box);
    assert!(read_physics_registry(&inverted_box, BREG, &records).is_err());

    let mut stale_breg = BREG.to_vec();
    *stale_breg.last_mut().unwrap() ^= 1;
    assert!(read_physics_registry(&valid, &stale_breg, &records).is_err());
}

const BREG_V2259: &[u8] = include_bytes!("../../data/block-registry-v2259.bin");
const PREG_V2259: &[u8] = include_bytes!("../../data/block-physics-v2259.bin");

/// Pinned sidecar digest of `crates/assets/data/block-physics-v2259.bin`
/// (`block-physics-v2259.sha256`); guards the committed artifact against drift.
const PREG_V2259_SHA256_HEX: &str = include_str!("../../data/block-physics-v2259.sha256");

fn assert_physics_error(error: &AssetError, needle: &str) {
    match error {
        AssetError::InvalidPhysicsRegistry { detail } => {
            assert!(
                detail.contains(needle),
                "expected {needle:?} in physics error {detail:?}"
            );
        }
        other => panic!("expected InvalidPhysicsRegistry, got {other:?}"),
    }
}

#[test]
fn committed_protocol_2225_artifact_decodes_against_its_own_breg() {
    let records = read_registry_for_protocol(BREG_V2259, 2259).unwrap();
    let registry = read_physics_registry_for_protocol(PREG_V2259, BREG_V2259, &records, 2259)
        .expect("committed protocol-2259 PREG decodes against its pinned BREG");
    assert_eq!(registry.len(), records.len());
    assert_eq!(registry.protocol(), 2259);
    let expected_sha: [u8; 32] = Sha256::digest(PREG_V2259).into();
    let mut pinned = [0_u8; 32];
    for (index, byte) in PREG_V2259_SHA256_HEX
        .trim()
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
    {
        pinned[index] = u8::from_str_radix(std::str::from_utf8(byte).unwrap(), 16).unwrap();
    }
    assert_eq!(registry.sha256(), expected_sha);
    assert_eq!(expected_sha, pinned, "artifact drifted from its sidecar");
    assert_eq!(
        registry.breg_sha256(),
        Sha256::digest(BREG_V2259).as_slice()
    );

    for name in ["minecraft:air", "minecraft:stone"] {
        let identity = records
            .iter()
            .find(|record| record.name.as_ref() == name)
            .unwrap_or_else(|| panic!("{name} exists in the checked-in v2259 BREG"));
        let decoded: &BlockPhysicsRecord = registry
            .by_sequential_id(identity.sequential_id)
            .unwrap_or_else(|| panic!("{name} decodes from the v2259 PREG"));
        assert_eq!(decoded.network_hash, identity.network_hash, "{name}");
        assert_eq!(
            decoded.boxes.as_ref(),
            identity.collision_seed.boxes.as_ref(),
            "{name} boxes stay the verbatim BREG seeds"
        );
        assert_eq!(
            registry.by_network_hash(identity.network_hash),
            Some(decoded),
            "{name} hash lookup"
        );
    }
}

#[test]
fn legacy_alias_keeps_rejecting_non_1001_carriers() {
    let records = read_registry_for_protocol(BREG_V2259, 2259).unwrap();
    let error = read_physics_registry(PREG_V2259, BREG_V2259, &records).unwrap_err();
    assert_physics_error(&error, "protocol is not 1001");
}

#[test]
fn header_protocol_readers_stamp_both_committed_carriers_without_a_full_decode() {
    assert_eq!(registry_header_protocol(BREG).unwrap(), 1001);
    assert_eq!(registry_header_protocol(BREG_V2259).unwrap(), 2259);
    assert_eq!(physics_registry_header_protocol(PREG_V2259).unwrap(), 2259);

    let synthetic = valid_preg(&read_registry(BREG).unwrap());
    assert_eq!(physics_registry_header_protocol(&synthetic).unwrap(), 1001);
}

#[test]
fn header_protocol_readers_reject_short_and_malformed_carriers() {
    assert!(registry_header_protocol(&[]).is_err());
    let mut bad_breg_magic = BREG.to_vec();
    bad_breg_magic[0] ^= 1;
    assert!(matches!(
        registry_header_protocol(&bad_breg_magic),
        Err(AssetError::InvalidRegistryMagic)
    ));

    assert!(physics_registry_header_protocol(&[]).is_err());
    assert!(physics_registry_header_protocol(&PREG_V2259[..HEADER_BYTES_FLOOR - 1]).is_err());
    let mut bad_preg_magic = PREG_V2259.to_vec();
    bad_preg_magic[0] ^= 1;
    match physics_registry_header_protocol(&bad_preg_magic) {
        Err(AssetError::InvalidPhysicsRegistry { detail }) => {
            assert_eq!(detail.as_ref(), "invalid magic");
        }
        other => panic!("expected invalid-magic physics error, got {other:?}"),
    }
}

/// The full decoder's minimum carrier size (48-byte header plus 32-byte
/// trailer); the cheap reader enforces the same floor.
const HEADER_BYTES_FLOOR: usize = 80;

#[test]
fn cross_version_bindings_are_rejected_in_both_directions() {
    // v2259 carrier bound to a v1001 BREG: the stamped BREG digest cannot
    // match, so the exact-BREG-SHA-256 binding rejects before any record.
    let v2259_records = read_registry_for_protocol(BREG_V2259, 2259).unwrap();
    let error =
        read_physics_registry_for_protocol(PREG_V2259, BREG, &v2259_records, 2259).unwrap_err();
    assert_physics_error(&error, "exact BREG SHA-256 mismatch");

    // Vice versa: a valid v1001 carrier presented with v2259 BREG bytes.
    let v1001_records = read_registry(BREG).unwrap();
    let preg1001 = valid_preg(&v1001_records);
    let error = read_physics_registry_for_protocol(&preg1001, BREG_V2259, &v1001_records, 1001)
        .unwrap_err();
    assert_physics_error(&error, "exact BREG SHA-256 mismatch");

    // A v1001-stamped body can never satisfy an explicit 2259 expectation.
    let error =
        read_physics_registry_for_protocol(&preg1001, BREG, &v1001_records, 2259).unwrap_err();
    assert_physics_error(&error, "protocol is not 2259");
}

#[test]
fn decoding_blocks_with_physics_matches_records_supplied_by_the_caller() {
    let records = read_registry_for_protocol(BREG_V2259, 2259).unwrap();
    let supplied =
        read_physics_registry_for_protocol(PREG_V2259, BREG_V2259, &records, 2259).unwrap();
    let (blocks, physics) =
        PhysicsRegistry::read_with_blocks(PREG_V2259, BREG_V2259, 2259).unwrap();
    assert_eq!(blocks, records);
    assert_eq!(physics.len(), supplied.len());
    assert_eq!(physics.protocol(), supplied.protocol());
    assert_eq!(physics.sha256(), supplied.sha256());
    assert_eq!(physics.breg_sha256(), supplied.breg_sha256());
    for record in &records {
        let expected = supplied.by_sequential_id(record.sequential_id);
        assert!(expected.is_some());
        assert_eq!(physics.by_sequential_id(record.sequential_id), expected);
        assert_eq!(physics.by_network_hash(record.network_hash), expected);
    }

    let mut corrupt = PREG_V2259.to_vec();
    corrupt[60] ^= 1;
    let error = PhysicsRegistry::read_with_blocks(&corrupt, BREG_V2259, 2259).unwrap_err();
    assert_physics_error(&error, "carrier SHA-256 mismatch");
    // A changed network hash still decodes, so only the digest binding can reject it.
    let mut other_blocks = BREG_V2259.to_vec();
    let first_network_hash = 36 + 4;
    other_blocks[first_network_hash] ^= 1;
    let error = PhysicsRegistry::read_with_blocks(PREG_V2259, &other_blocks, 2259).unwrap_err();
    assert_physics_error(&error, "exact BREG SHA-256 mismatch");
    let preg1001 = valid_preg(&read_registry(BREG).unwrap());
    let error = PhysicsRegistry::read_with_blocks(&preg1001, BREG_V2259, 2259).unwrap_err();
    assert_physics_error(&error, "protocol is not 2259");
    assert!(PhysicsRegistry::read_with_blocks(PREG_V2259, BREG, 2259).is_err());
    let truncated = &BREG_V2259[..BREG_V2259.len() - 1];
    assert!(PhysicsRegistry::read_with_blocks(PREG_V2259, truncated, 2259).is_err());
}

#[test]
fn caller_supplied_records_must_be_the_exact_decoded_records() {
    let mut records = read_registry_for_protocol(BREG_V2259, 2259).unwrap();
    records[0].name = "minecraft:renamed".into();
    let error =
        read_physics_registry_for_protocol(PREG_V2259, BREG_V2259, &records, 2259).unwrap_err();
    assert_physics_error(
        &error,
        "supplied records are not the exact decoded BREG records",
    );
}

#[test]
fn unknown_physics_protocols_are_rejected_before_any_structural_read() {
    let v1001_records = read_registry(BREG).unwrap();
    let preg1001 = valid_preg(&v1001_records);
    let error =
        read_physics_registry_for_protocol(&preg1001, BREG, &v1001_records, 999).unwrap_err();
    assert_physics_error(&error, "unsupported physics wire protocol");
    // The gate precedes even the length and trailer checks.
    let error = read_physics_registry_for_protocol(&[], BREG, &v1001_records, 999).unwrap_err();
    assert_physics_error(&error, "unsupported physics wire protocol");
}

#[test]
fn record_count_mismatch_rejection_is_preserved_for_both_versions() {
    let v2259_records = read_registry_for_protocol(BREG_V2259, 2259).unwrap();
    let error = read_physics_registry_for_protocol(
        PREG_V2259,
        BREG_V2259,
        &v2259_records[..v2259_records.len() - 1],
        2259,
    )
    .unwrap_err();
    assert_physics_error(&error, "does not match BREG records");

    let v1001_records = read_registry(BREG).unwrap();
    let preg1001 = valid_preg(&v1001_records);
    let error = read_physics_registry_for_protocol(
        &preg1001,
        BREG,
        &v1001_records[..v1001_records.len() - 1],
        1001,
    )
    .unwrap_err();
    assert_physics_error(&error, "does not match BREG records");
}

#[test]
fn legacy_alias_decodes_to_identity_protocol_1001() {
    let records = read_registry(BREG).unwrap();
    let preg = valid_preg(&records);
    let registry = read_physics_registry(&preg, BREG, &records).unwrap();
    assert_eq!(registry.protocol(), 1001);
    let parameterized = read_physics_registry_for_protocol(&preg, BREG, &records, 1001).unwrap();
    assert_eq!(parameterized.protocol(), 1001);
    assert_eq!(parameterized.sha256(), registry.sha256());
}

#[test]
fn active_physics_retains_explicit_support_for_every_independent_registry_state() {
    let protocol = assets::active_content_registry_protocol();
    let states = read_registry_for_protocol(BREG_V2259, protocol).unwrap();
    let physics =
        read_physics_registry_for_protocol(PREG_V2259, BREG_V2259, &states, protocol).unwrap();
    use assets::registry::MovementSemantics;
    let mut counts = [0; 3];
    for state in &states {
        let record = physics.by_network_hash(state.network_hash).unwrap();
        assert_eq!(physics.by_sequential_id(state.sequential_id), Some(record));
        counts[record.movement_semantics as usize] += 1;
        let expected = match state.name.as_ref() {
            "cinnabar:reserved" | "minecraft:soul_soil" => Some(MovementSemantics::Unresolved),
            "minecraft:cobblestone" | "minecraft:oak_fence" => Some(MovementSemantics::Ordinary),
            "minecraft:slime" | "minecraft:acacia_door" | "minecraft:moving_block" => {
                Some(MovementSemantics::Special)
            }
            _ => None,
        };
        if let Some(expected) = expected {
            assert_eq!(record.movement_semantics, expected, "{}", state.name);
        }
    }
    assert!(counts.iter().all(|count| *count > 0), "{counts:?}");
}

#[test]
fn current_physics_rejects_stale_formats_and_unknown_support_bytes() {
    let protocol = assets::active_content_registry_protocol();
    let states = read_registry_for_protocol(BREG_V2259, protocol).unwrap();
    let mut stale = PREG_V2259.to_vec();
    stale[..8].copy_from_slice(assets::registry::LEGACY_PHYSICS_REGISTRY_MAGIC);
    resign(&mut stale);
    let error =
        read_physics_registry_for_protocol(&stale, BREG_V2259, &states, protocol).unwrap_err();
    assert_physics_error(
        &error,
        "stale physics format; rebuild with make assets physics-assets",
    );
    let mut unknown = PREG_V2259.to_vec();
    unknown[assets::registry::PHYSICS_REGISTRY_HEADER_BYTES
        + assets::registry::PHYSICS_MOVEMENT_SEMANTICS_OFFSET] = u8::MAX;
    resign(&mut unknown);
    let error =
        read_physics_registry_for_protocol(&unknown, BREG_V2259, &states, protocol).unwrap_err();
    assert_physics_error(&error, "record 0 has unknown movement semantics");
}

#[test]
fn compiler_seed_retains_movement_support_but_cannot_bind_at_runtime() {
    let protocol = assets::active_content_registry_protocol();
    let states = read_registry_for_protocol(BREG_V2259, protocol).unwrap();
    let seed = include_bytes!("../../data/block-physics-seed-v2259.bin");
    let physics =
        assets::read_physics_registry_seed_for_protocol(seed, BREG_V2259, &states, protocol)
            .unwrap();
    let special = states
        .iter()
        .find(|state| state.name.as_ref() == "minecraft:slime")
        .unwrap();
    let record = physics.by_network_hash(special.network_hash).unwrap();
    assert_eq!(
        record.movement_semantics,
        assets::registry::MovementSemantics::Special
    );
    assert!(record.shapes.is_none());
    let error =
        read_physics_registry_for_protocol(seed, BREG_V2259, &states, protocol).unwrap_err();
    assert_physics_error(&error, "stale physics format");
}

#[test]
fn compiled_physics_roundtrip_retains_movement_support_and_shapes() {
    let protocol = assets::active_content_registry_protocol();
    let states = read_registry_for_protocol(BREG_V2259, protocol).unwrap();
    let physics =
        read_physics_registry_for_protocol(PREG_V2259, BREG_V2259, &states, protocol).unwrap();
    let mut records: Vec<_> = states
        .iter()
        .map(|state| {
            physics
                .by_sequential_id(state.sequential_id)
                .unwrap()
                .clone()
        })
        .collect();
    records[0].movement_semantics = assets::registry::MovementSemantics::Special;
    records[1].movement_semantics = assets::registry::MovementSemantics::Ordinary;
    records[2].movement_semantics = assets::registry::MovementSemantics::Unresolved;
    let bytes = assets::encode_physics_registry(protocol, BREG_V2259, &states, &records).unwrap();
    let decoded =
        read_physics_registry_for_protocol(&bytes, BREG_V2259, &states, protocol).unwrap();
    for record in &records {
        assert_eq!(decoded.by_sequential_id(record.sequential_id), Some(record));
        assert_eq!(decoded.by_network_hash(record.network_hash), Some(record));
    }
}

#[test]
fn compiled_legacy_protocol_retains_current_format_facts() {
    use assets::block_shapes::{
        CompiledBlockShapes, OutlineContext, PickRule, SelectionContext, ShapeFlags,
    };
    use assets::registry::MovementSemantics;

    let states = read_registry(BREG).unwrap();
    let protocol = registry_header_protocol(BREG).unwrap();
    let seed = read_physics_registry(&valid_preg(&states), BREG, &states).unwrap();
    let mut records: Vec<_> = states
        .iter()
        .map(|state| {
            let mut fact = seed.by_sequential_id(state.sequential_id).unwrap().clone();
            fact.shapes = Some(CompiledBlockShapes {
                state_identity: [0; 32],
                actor_facing: None,
                actor_visual: None,
                selection: Box::new([]),
                selection_context: SelectionContext::Static,
                contextual_selection: Box::new([]),
                outline: None,
                connected_outline: None,
                outline_context: OutlineContext::Static,
                pick_rule: PickRule::Never,
                flags: ShapeFlags::empty(),
                door: None,
                flow: None,
                tags: Box::new([]),
            });
            fact
        })
        .collect();
    records[0].movement_semantics = MovementSemantics::Special;
    records[1].movement_semantics = MovementSemantics::Ordinary;
    let bytes = assets::encode_physics_registry(protocol, BREG, &states, &records).unwrap();
    let decoded = read_physics_registry(&bytes, BREG, &states).unwrap();
    for record in &records {
        assert_eq!(decoded.by_sequential_id(record.sequential_id), Some(record));
    }
}
