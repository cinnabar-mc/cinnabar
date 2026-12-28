//! Optional replay of the owner's installed world carriers, without touching their bytes.

use std::path::Path;

use crate::{BlockFace, NetworkIdMode, RuntimeAssets, VisualKind, VisualSupport};

use crate::carriers::startup::{
    AssetStartupError, DEFAULT_ASSET_PATH, load_runtime_assets, select_asset_path,
};
use {
    super::verify_world_carrier,
    crate::{active_content_registry_protocol, pinned_block_registry_bytes},
};

#[test]
fn installed_carriers_reject_stale_diagnostic_geometry() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let active_path = root.join(DEFAULT_ASSET_PATH);
    // This legacy filename and runtime ID identify the owner's captured failure fixture.
    let stale_path = active_path.with_file_name("vanilla-v2168.mcbea");
    if !active_path.is_file() || !stale_path.is_file() {
        eprintln!("skipping carrier replay: installed active/legacy carriers absent");
        return;
    }
    let observed_id = 15844;
    let records = crate::read_registry_for_protocol(
        pinned_block_registry_bytes(),
        active_content_registry_protocol(),
    )
    .unwrap();
    let record = records
        .iter()
        .find(|record| record.sequential_id == observed_id)
        .unwrap();
    assert_eq!(record.name.as_ref(), "minecraft:mushroom_stem");

    let active = decode_installed(&active_path);
    verify_world_carrier(&active_path, &active).expect("active installed carrier matches checkout");
    let block = active.resolve(NetworkIdMode::Sequential, observed_id);
    assert_eq!(block.kind(), VisualKind::Cube);
    assert_eq!(block.support(), VisualSupport::Exact);
    assert_ne!(
        block.face(BlockFace::Up).material_id(),
        crate::DIAGNOSTIC_MATERIAL
    );

    let error = load_runtime_assets(select_asset_path(Some(&stale_path), None))
        .expect_err("startup must reject the owner's stale world carrier");
    match &error {
        AssetStartupError::Decode { source, .. } => assert!(matches!(
            source.as_ref(),
            crate::AssetError::InvalidCompiledAssets { detail } if detail.contains("magic")
        )),
        AssetStartupError::WorldAssetsProvenance { .. } => {}
        _ => panic!("unexpected startup rejection: {error}"),
    }
    assert!(
        error
            .to_string()
            .contains(&stale_path.display().to_string())
    );
    eprintln!(
        "CARRIER_REPLAY id={observed_id} state={} active={:?}/{:?} active_air={:?} rejected={error}",
        record.canonical_state,
        block.kind(),
        block.support(),
        active.air_network_id(NetworkIdMode::Sequential),
    );
}

#[test]
fn matching_provenance_does_not_admit_cube_fallback_faces() {
    use crate::{
        DIAGNOSTIC_MATERIAL, carriers::startup::test_carriers::synthetic_world_assets,
        facts::block::RESERVED_BLOCK_NAME, facts::pack::PINNED_BEHAVIOR_CUBES,
        pinned_block_state_by_name,
    };

    let path = Path::new("matching-provenance.mcbea");
    let fixture = synthetic_world_assets();
    let name = PINNED_BEHAVIOR_CUBES[0];
    let id = pinned_block_state_by_name(name).unwrap() as usize;
    let reserved = pinned_block_state_by_name(RESERVED_BLOCK_NAME).unwrap() as usize;
    let reserved_material = fixture.visuals[reserved].faces[BlockFace::Down as usize];
    let runtime = RuntimeAssets::decode(&crate::encode_blob(&fixture).unwrap()).unwrap();
    verify_world_carrier(path, &runtime).unwrap();

    // A different material can still sample exactly the same missing texture.
    let mut materials = fixture.materials.to_vec();
    let missing_tile_alias = materials.len() as u32;
    materials.push(crate::Material {
        flags: crate::MATERIAL_FLAG_DISABLE_AO,
        ..materials[reserved_material as usize]
    });
    for material in [DIAGNOSTIC_MATERIAL, missing_tile_alias] {
        let mut stale = fixture.clone();
        stale.materials = materials.clone().into();
        stale.visuals[id].faces[BlockFace::East as usize] = material;
        let runtime = RuntimeAssets::decode(&crate::encode_blob(&stale).unwrap()).unwrap();
        assert_eq!(runtime.provenance(), &fixture.provenance);
        let error = verify_world_carrier(path, &runtime).unwrap_err();
        assert!(matches!(
            &error,
            AssetStartupError::WorldBlockTexture { path: actual, block, .. }
                if actual == path && *block == name
        ));
        assert!(error.to_string().contains("make assets"));
    }
}

#[test]
fn matching_provenance_does_not_admit_fallback_variations() {
    use crate::{
        Material,
        carriers::startup::test_carriers::synthetic_world_assets,
        facts::{
            block::RESERVED_BLOCK_NAME,
            pack::{PINNED_BEHAVIOR_CUBES, PINNED_BEHAVIOR_NON_CUBES},
        },
        pinned_block_state_by_name,
    };

    let path = Path::new("matching-provenance.mcbea");
    let mut fixture = synthetic_world_assets();
    let cube = PINNED_BEHAVIOR_CUBES[0];
    let id = pinned_block_state_by_name(cube).unwrap() as usize;
    let face = BlockFace::East as usize;
    let good = fixture.materials[fixture.visuals[id].faces[face] as usize];
    let reserved = pinned_block_state_by_name(RESERVED_BLOCK_NAME).unwrap() as usize;
    let missing =
        fixture.materials[fixture.visuals[reserved].faces[BlockFace::Down as usize] as usize];
    let selector = fixture.materials.len() as u32;
    let mut materials = fixture.materials.into_vec();
    materials.extend([
        Material {
            variation_start: selector + 1,
            variation_count: 2,
            ..good
        },
        Material {
            variation_weight: 0.5_f32.to_bits(),
            ..good
        },
        Material {
            texture: missing.texture,
            variation_weight: 0.5_f32.to_bits(),
            ..good
        },
    ]);
    fixture.materials = materials.into();
    let mut cube_fixture = fixture.clone();
    cube_fixture.visuals[id].faces[face] = selector;
    fixture.model_quads[0].material = selector;

    for (fixture, name) in [
        (cube_fixture, cube),
        (fixture, PINNED_BEHAVIOR_NON_CUBES[0].0),
    ] {
        let runtime = RuntimeAssets::decode(&crate::encode_blob(&fixture).unwrap()).unwrap();
        let error = verify_world_carrier(path, &runtime).unwrap_err();
        assert!(matches!(
            error,
            AssetStartupError::WorldBlockTexture { block, .. } if block == name
        ));
    }
}

/// Reads a local carrier through the worktree path without rewriting installed assets.
fn decode_installed(path: &Path) -> RuntimeAssets {
    RuntimeAssets::decode(&std::fs::read(path).unwrap()).unwrap()
}
