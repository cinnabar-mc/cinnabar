//! Optional replay of the owner's installed world carriers, without touching their bytes.

use std::path::Path;

use crate::{BlockFace, NetworkIdMode, RuntimeAssets, VisualKind, VisualSupport};

use crate::carriers::startup::{
    AssetStartupError, DEFAULT_ASSET_PATH, load_runtime_assets, select_asset_path,
    test_carriers::verify_fixture_world_carrier,
};
use {super::verify_world_carrier, crate::registry::pinned_block_identities};

#[test]
fn installed_carriers_reject_stale_diagnostic_geometry() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let active_path = root.join(DEFAULT_ASSET_PATH);
    let stale_path = active_path.with_file_name("vanilla-v2168.mcbea");
    // In the protocol-2193 carrier, captured ID 15844 named this mushroom stem state.
    let observed_id = 15844;
    let observed_hash = 656_321_824;
    let observed = pinned_block_identities()
        .iter()
        .find(|state| state.network_hash == observed_hash)
        .expect("the state at protocol-2193 ID 15844 must still exist");
    assert_eq!(observed.name, "minecraft:mushroom_stem");
    assert_eq!(
        observed.canonical_state,
        r#"{"huge_mushroom_bits":{"type":"int","value":4}}"#
    );
    if !active_path.is_file() {
        eprintln!("skipping carrier replay: installed active carrier absent");
        return;
    }
    let active = decode_installed(&active_path);
    verify_world_carrier(&active_path, &active).expect("active installed carrier matches checkout");
    assert_eq!(
        active.sequential_id_for_hash(observed_hash),
        Some(observed.sequential_id),
        "current carrier must resolve the state at protocol-2193 ID {observed_id}"
    );
    let mut stems = pinned_block_identities()
        .iter()
        .filter(|state| state.name == "minecraft:mushroom_stem")
        .peekable();
    assert!(stems.peek().is_some());
    for state in stems {
        let block = active.resolve(NetworkIdMode::Sequential, state.sequential_id);
        assert_eq!(block.kind(), VisualKind::Cube, "{}", state.canonical_state);
        assert_eq!(
            block.support(),
            VisualSupport::Exact,
            "{}",
            state.canonical_state
        );
        assert_ne!(
            block.face(BlockFace::Up).material_id(),
            crate::DIAGNOSTIC_MATERIAL,
            "{}",
            state.canonical_state
        );
    }
    if !stale_path.is_file() {
        eprintln!("skipping legacy carrier replay: installed legacy carrier absent");
        return;
    }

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
        "CARRIER_REPLAY id={observed_id} state={} rejected={error}",
        observed.canonical_state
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
    verify_fixture_world_carrier(path, &runtime).unwrap();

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
        let error = verify_fixture_world_carrier(path, &runtime).unwrap_err();
        assert!(matches!(
            &error,
            AssetStartupError::WorldBlockTexture { path: actual, block, .. }
                if actual == path && *block == name
        ));
        assert!(error.to_string().contains("make assets"));
    }
}

#[test]
fn matching_provenance_rejects_a_fallback_snow_covered_side() {
    use crate::{
        BLOCK_VISUAL_VARIANT_COVERED_GRASS, facts::block::RESERVED_BLOCK_NAME,
        facts::pack::PINNED_BEHAVIOR_CUBES, pinned_block_state_by_name,
    };

    let mut fixture = crate::carriers::startup::test_carriers::synthetic_world_assets();
    let name = PINNED_BEHAVIOR_CUBES[0];
    let id = pinned_block_state_by_name(name).unwrap() as usize;
    let reserved = pinned_block_state_by_name(RESERVED_BLOCK_NAME).unwrap() as usize;
    let good = fixture.visuals[id].faces[BlockFace::East as usize];
    let missing = fixture.visuals[reserved].faces[BlockFace::Down as usize];

    fixture.visuals[id].variant = BLOCK_VISUAL_VARIANT_COVERED_GRASS | good;
    let runtime = RuntimeAssets::decode(&crate::encode_blob(&fixture).unwrap()).unwrap();
    verify_fixture_world_carrier(Path::new("matching-provenance.mcbea"), &runtime).unwrap();

    fixture.visuals[id].variant = BLOCK_VISUAL_VARIANT_COVERED_GRASS | missing;
    assert_texture_rejected(&fixture, name);
}

#[test]
fn matching_provenance_rejects_a_fallback_deep_leaf_face() {
    use crate::{
        BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF, SEASONAL_LEAF_DEEP_OFFSET,
        SEASONAL_LEAF_MATERIAL_COUNT,
        facts::{block::RESERVED_BLOCK_NAME, pack::PINNED_BEHAVIOR_CUBES},
        pinned_block_state_by_name,
    };

    let mut fixture = crate::carriers::startup::test_carriers::synthetic_world_assets();
    let name = PINNED_BEHAVIOR_CUBES[0];
    let id = pinned_block_state_by_name(name).unwrap() as usize;
    let reserved = pinned_block_state_by_name(RESERVED_BLOCK_NAME).unwrap() as usize;
    let good = fixture.visuals[id].faces[BlockFace::East as usize] as usize;
    let missing = fixture.visuals[reserved].faces[BlockFace::Down as usize] as usize;
    let mut materials = fixture.materials.into_vec();
    let base = materials.len() as u32;
    materials.extend(std::iter::repeat_n(
        materials[good],
        SEASONAL_LEAF_MATERIAL_COUNT as usize,
    ));
    materials[(base + SEASONAL_LEAF_DEEP_OFFSET) as usize] = materials[missing];
    fixture.materials = materials.into();
    fixture.visuals[id].variant = BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF | base;
    assert_texture_rejected(&fixture, name);
}

#[test]
fn matching_provenance_does_not_admit_fallback_variations() {
    use crate::{
        BLOCK_VISUAL_VARIANT_COVERED_GRASS, Material,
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
    let mut snow_fixture = fixture.clone();
    snow_fixture.visuals[id].variant = BLOCK_VISUAL_VARIANT_COVERED_GRASS | selector;
    fixture.model_quads[0].material = selector;

    for (fixture, name) in [
        (cube_fixture, cube),
        (snow_fixture, cube),
        (fixture, PINNED_BEHAVIOR_NON_CUBES[0].0),
    ] {
        let runtime = RuntimeAssets::decode(&crate::encode_blob(&fixture).unwrap()).unwrap();
        let error = verify_fixture_world_carrier(path, &runtime).unwrap_err();
        assert!(matches!(
            error,
            AssetStartupError::WorldBlockTexture { block, .. } if block == name
        ));
    }
}

#[test]
fn matching_provenance_rejects_diagnostic_reserved_faces_in_all_states() {
    use crate::{
        DIAGNOSTIC_MATERIAL, facts::block::RESERVED_BLOCK_NAME, registry::pinned_block_identities,
    };

    let mut states = pinned_block_identities()
        .iter()
        .filter(|state| state.name == RESERVED_BLOCK_NAME);
    let first = states.next().unwrap();
    let later = states.next().unwrap();
    for (state, face) in [(first, BlockFace::East), (later, BlockFace::Down)] {
        let mut fixture = crate::carriers::startup::test_carriers::synthetic_world_assets();
        fixture.visuals[state.sequential_id as usize].faces[face as usize] = DIAGNOSTIC_MATERIAL;
        assert_texture_rejected(&fixture, RESERVED_BLOCK_NAME);
    }
}

#[test]
fn matching_provenance_rejects_later_fallback_flipbook_frames() {
    use crate::{
        Animation, BLOCK_VISUAL_VARIANT_COVERED_GRASS, Material,
        facts::pack::PINNED_BEHAVIOR_CUBES, pinned_block_state_by_name,
    };

    let mut fixture = crate::carriers::startup::test_carriers::synthetic_world_assets();
    let name = PINNED_BEHAVIOR_CUBES[0];
    let id = pinned_block_state_by_name(name).unwrap() as usize;
    let face = BlockFace::East as usize;
    let good = fixture.materials[fixture.visuals[id].faces[face] as usize];
    let reserved =
        pinned_block_state_by_name(crate::facts::block::RESERVED_BLOCK_NAME).unwrap() as usize;
    let missing =
        fixture.materials[fixture.visuals[reserved].faces[BlockFace::Down as usize] as usize];
    fixture.animations = Box::new([Animation {
        frame_start: 0,
        frame_count: 2,
        ticks_per_frame: 1,
        atlas_index: 0,
        atlas_tile_variant: 0,
        replicate: 1,
        flags: 0,
    }]);
    fixture.animation_frames = Box::new([good.texture, missing.texture]);
    let mut materials = fixture.materials.into_vec();
    let animated = materials.len() as u32;
    materials.push(Material {
        animation: 0,
        ..good
    });
    fixture.materials = materials.into();
    let mut face_fixture = fixture.clone();
    face_fixture.visuals[id].faces[face] = animated;
    assert_texture_rejected(&face_fixture, name);
    fixture.visuals[id].variant = BLOCK_VISUAL_VARIANT_COVERED_GRASS | animated;
    assert_texture_rejected(&fixture, name);
}

#[test]
fn matching_provenance_rejects_missing_or_redirected_pinned_hashes() {
    use crate::{
        facts::{
            block::{AIR_IDENTIFIER, RESERVED_BLOCK_NAME},
            pack::PINNED_BEHAVIOR_CUBES,
        },
        registry::pinned_block_identities,
    };

    let fixture = crate::carriers::startup::test_carriers::synthetic_world_assets();
    let identities = pinned_block_identities();
    let air = identities
        .iter()
        .find(|state| state.name == AIR_IDENTIFIER)
        .unwrap();
    let runtime = RuntimeAssets::decode(&crate::encode_blob(&fixture).unwrap()).unwrap();
    assert_eq!(
        runtime.air_network_id(NetworkIdMode::Hashed),
        Some(air.network_hash)
    );
    assert_eq!(
        runtime.air_network_id(NetworkIdMode::Sequential),
        Some(air.sequential_id)
    );

    let mut reserved = identities
        .iter()
        .filter(|state| state.name == RESERVED_BLOCK_NAME);
    let first_reserved = reserved.next().unwrap();
    let later_reserved = reserved.next().unwrap();
    let protected = identities
        .iter()
        .find(|state| state.name == PINNED_BEHAVIOR_CUBES[0])
        .unwrap();
    let stone = identities
        .iter()
        .find(|state| state.name == crate::facts::pack::PackBlock::Stone.identifier())
        .unwrap();
    for (state, wrong_id) in [
        (protected, air.sequential_id),
        (later_reserved, first_reserved.sequential_id),
        (stone, air.sequential_id),
    ] {
        let index = fixture
            .hashed
            .binary_search_by_key(&state.network_hash, |&(hash, _)| hash)
            .unwrap();
        let mut redirected = fixture.clone();
        redirected.hashed[index].1 = wrong_id;
        assert_texture_rejected(&redirected, state.name);

        let mut missing = fixture.clone();
        let mut hashes = missing.hashed.into_vec();
        hashes.remove(index);
        missing.hashed = hashes.into();
        assert_texture_rejected(&missing, state.name);
    }
}

#[test]
fn matching_provenance_rejects_unrelated_art_on_all_reserved_faces() {
    use crate::{
        Material, TextureRef,
        facts::{block::RESERVED_BLOCK_NAME, pack::PINNED_BEHAVIOR_CUBES},
        pinned_block_state_by_name,
        registry::pinned_block_identities,
    };

    let mut fixture = crate::carriers::startup::test_carriers::synthetic_world_assets();
    let cube = pinned_block_state_by_name(PINNED_BEHAVIOR_CUBES[0]).unwrap() as usize;
    let reserved = pinned_block_state_by_name(RESERVED_BLOCK_NAME).unwrap() as usize;
    fixture.visuals[cube].faces[0] = fixture.visuals[reserved].faces[0];
    let unrelated = fixture.materials.len() as u32;
    let mut materials = fixture.materials.into_vec();
    materials.push(Material {
        texture: TextureRef::new(0, 3).unwrap(),
        ..Material::unvaried()
    });
    fixture.materials = materials.into();
    append_unrelated_texture(&mut fixture);
    for state in pinned_block_identities()
        .iter()
        .filter(|state| state.name == RESERVED_BLOCK_NAME)
    {
        fixture.visuals[state.sequential_id as usize]
            .faces
            .fill(unrelated);
    }
    assert_texture_rejected(&fixture, RESERVED_BLOCK_NAME);
}

#[test]
fn matching_provenance_rejects_unrelated_animation_on_the_first_reserved_face() {
    use crate::{
        Animation, Material, facts::block::RESERVED_BLOCK_NAME, pinned_block_state_by_name,
    };

    let mut fixture = crate::carriers::startup::test_carriers::synthetic_world_assets();
    let reserved = pinned_block_state_by_name(RESERVED_BLOCK_NAME).unwrap() as usize;
    let fallback = fixture.visuals[reserved].faces[BlockFace::Down as usize] as usize;
    fixture.animations = Box::new([Animation {
        frame_start: 0,
        frame_count: 2,
        ticks_per_frame: 1,
        atlas_index: 0,
        atlas_tile_variant: 0,
        replicate: 1,
        flags: 0,
    }]);
    // The other frame belongs to a texture none of the guarded blocks use.
    let unrelated = append_unrelated_texture(&mut fixture);
    fixture.animation_frames = Box::new([fixture.materials[fallback].texture, unrelated]);
    let mut materials = fixture.materials.into_vec();
    fixture.visuals[reserved].faces[BlockFace::Down as usize] = materials.len() as u32;
    materials.push(Material {
        animation: 0,
        ..materials[fallback]
    });
    fixture.materials = materials.into();
    assert_texture_rejected(&fixture, RESERVED_BLOCK_NAME);
}

/// Appends a layer whose original texels differ from both block and fallback art.
fn append_unrelated_texture(fixture: &mut crate::CompiledAssets) -> crate::TextureRef {
    let page = &mut fixture.texture_pages[0].texture;
    let reference = crate::TextureRef::new(0, page.layers).unwrap();
    page.layers += 1;
    for mip in &mut page.mips {
        let mut pixels = std::mem::take(&mut mip.rgba8).into_vec();
        pixels.extend(std::iter::repeat_n(
            0x44,
            (mip.size * mip.size * 4) as usize,
        ));
        mip.rgba8 = pixels.into();
    }
    reference
}

/// Checks that a structurally valid same-provenance blob fails the block texture gate.
fn assert_texture_rejected(fixture: &crate::CompiledAssets, name: &str) {
    let runtime = RuntimeAssets::decode(&crate::encode_blob(fixture).unwrap()).unwrap();
    assert_eq!(runtime.provenance(), &fixture.provenance);
    let result = verify_fixture_world_carrier(Path::new("matching-provenance.mcbea"), &runtime);
    assert!(
        matches!(&result, Err(AssetStartupError::WorldBlockTexture { block, .. }) if *block == name),
        "{result:?}"
    );
}

/// Reads a local carrier through the worktree path without rewriting installed assets.
fn decode_installed(path: &Path) -> RuntimeAssets {
    RuntimeAssets::decode(&std::fs::read(path).unwrap()).unwrap()
}
