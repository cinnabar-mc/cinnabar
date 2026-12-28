use std::process::Command;

use assets::{NetworkIdMode, RuntimeAssets, VisualKind, VisualSupport};

use {
    super::support::*,
    assets::{BlockFlags, RegistryProvenance, RegistryRecord},
    std::fs,
    std::path::Path,
    tempfile::TempDir,
};

#[test]
fn active_registry_fixture_preserves_compiled_block_facts() {
    let protocol = assets::active_content_registry_protocol();
    let records =
        assets::read_registry_for_protocol(assets::pinned_block_registry_bytes(), protocol)
            .unwrap();
    let mut torch = records
        .into_iter()
        .find(|r| r.name.as_ref() == "minecraft:copper_torch")
        .unwrap();
    torch.provenance = RegistryProvenance::DRAGONFLY;
    assert!(!torch.traits.is_empty());
    let encoded = registry_bytes_for_protocol(protocol, std::slice::from_ref(&torch));
    let decoded = assets::read_registry_for_protocol(&encoded, protocol).unwrap();
    assert_eq!(decoded[0].traits, torch.traits);
    assert_eq!(decoded[0].survival, torch.survival);
    assert_eq!(decoded[0].properties, torch.properties);
}

/// One stone texture plus the biome fixture, the minimum pack surface the
/// compile CLI consumes for a two-record registry.
fn write_minimal_pack(resource_pack: &Path) {
    write_pack(
        resource_pack,
        r#"{"minecraft:stone":{"textures":"stone"}}"#,
        r#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#,
        "[]",
    );
    write_png(
        resource_pack,
        "textures/blocks/stone",
        TILE_SIZE,
        TILE_SIZE,
        &solid(TILE_SIZE, TILE_SIZE, [120, 120, 120, 255]),
    );
    write_biome_fixture(resource_pack);
}

/// Runs the world compiler with the selected source manifest and registry fixtures.
fn run_assetc_compile(
    directory: &Path,
    manifest: &str,
    resource_pack: &Path,
    registry: &Path,
    light_registry: &Path,
) -> std::process::Output {
    let source_manifest = directory.join("vanilla-source.json");
    let biome_registry = directory.join("biome-registry.bin");
    let output_blob = directory.join("vanilla-out.mcbea");
    fs::write(&source_manifest, manifest).expect("write source manifest fixture");
    fs::write(&biome_registry, biome_registry_bytes(0, "minecraft:plains"))
        .expect("write biome registry fixture");
    Command::new(env!("CARGO_BIN_EXE_assetc"))
        .args(["compile", "--pack"])
        .arg(resource_pack)
        .arg("--source-manifest")
        .arg(&source_manifest)
        .arg("--registry")
        .arg(registry)
        .arg("--light-registry")
        .arg(light_registry)
        .arg("--biome-registry")
        .arg(&biome_registry)
        .arg("--out")
        .arg(&output_blob)
        .output()
        .expect("run assetc compile")
}

/// Builds one synthetic canonical-air record at an arbitrary wire identity.
fn arbitrary_air(sequential_id: u32, network_hash: u32) -> RegistryRecord {
    let mut record = canonical_air_record(sequential_id, network_hash);
    record.provenance = RegistryProvenance::PMMP;
    record
}

fn arbitrary_stone(sequential_id: u32, network_hash: u32) -> RegistryRecord {
    let mut record = record(
        sequential_id,
        network_hash,
        "minecraft:stone",
        "{}",
        BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE,
    );
    record.provenance = RegistryProvenance::PMMP;
    record
}

#[test]
fn assetc_compiles_a_v2259_triple_whose_air_sits_at_an_arbitrary_identity() {
    // Real registries number states densely from zero, which the light
    // registry's per-record binding requires; these identities are arbitrary
    // in the sense that they match no pinned protocol constant.
    const ARBITRARY_AIR_ID: u32 = 0;
    const ARBITRARY_AIR_HASH: u32 = 0x00a1_7e57;

    let directory = TempDir::new().expect("create versioned-triple fixture");
    let resource_pack = directory.path().join("pack");
    write_minimal_pack(&resource_pack);

    // The unique valid air carries identities that match no pinned constant.
    let records = vec![
        arbitrary_air(ARBITRARY_AIR_ID, ARBITRARY_AIR_HASH),
        arbitrary_stone(1, 0x00b1_6c7b),
    ];
    let registry_fixture = registry_bytes_for_protocol(2259, &records);
    let light_fixture = light_registry_bytes_for_protocol(2259, &registry_fixture, records.len());
    let registry = directory.path().join("block-registry.bin");
    let light_registry = directory.path().join("light-registry.bin");
    fs::write(&registry, &registry_fixture).expect("write v2259 block registry fixture");
    fs::write(&light_registry, &light_fixture).expect("write v2259 light registry fixture");

    let output = run_assetc_compile(
        directory.path(),
        r#"{"schema":1}"#,
        &resource_pack,
        &registry,
        &light_registry,
    );
    assert!(
        output.status.success(),
        "assetc failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let bytes = fs::read(directory.path().join("vanilla-out.mcbea")).expect("read compiled blob");
    let runtime = RuntimeAssets::decode(&bytes).expect("decode compiled blob");

    // The exact Invisible route must follow the header-declared identity.
    assert_eq!(
        runtime.air_network_id(NetworkIdMode::Sequential),
        Some(ARBITRARY_AIR_ID)
    );
    assert_eq!(
        runtime.air_network_id(NetworkIdMode::Hashed),
        Some(ARBITRARY_AIR_HASH)
    );
    for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
        let value = match mode {
            NetworkIdMode::Sequential => ARBITRARY_AIR_ID,
            NetworkIdMode::Hashed => ARBITRARY_AIR_HASH,
        };
        let resolved = runtime.resolve(mode, value);
        assert!(resolved.is_known(), "{mode:?} air must resolve known");
        assert_eq!(resolved.kind(), VisualKind::Invisible, "{mode:?}");
        assert_eq!(resolved.support(), VisualSupport::Exact, "{mode:?}");
    }
}

#[test]
fn assetc_rejects_a_registry_from_another_protocol_naming_its_file() {
    let directory = TempDir::new().expect("create foreign-protocol fixture");
    let resource_pack = directory.path().join("pack");
    write_minimal_pack(&resource_pack);

    let records = vec![
        arbitrary_air(0, 0x00a1_7e57),
        arbitrary_stone(1, 0x00b1_6c7b),
    ];
    let registry = directory.path().join("block-registry.bin");
    let light_registry = directory.path().join("light-registry.bin");
    for (block_protocol, light_protocol, stale) in [
        (1001, 2259, "block-registry.bin"),
        (2259, 1001, "light-registry.bin"),
    ] {
        let block_fixture = registry_bytes_for_protocol(block_protocol, &records);
        let light_fixture =
            light_registry_bytes_for_protocol(light_protocol, &block_fixture, records.len());
        fs::write(&registry, &block_fixture).expect("write block registry fixture");
        fs::write(&light_registry, &light_fixture).expect("write light registry fixture");

        let output = run_assetc_compile(
            directory.path(),
            r#"{"schema":1}"#,
            &resource_pack,
            &registry,
            &light_registry,
        );
        assert!(!output.status.success(), "{stale} must be rejected");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(stale), "{stderr}");
        assert!(
            stderr.contains("2259") && stderr.contains("1001"),
            "{stderr}"
        );
    }
}

#[test]
fn pinned_compile_rejects_missing_tile_before_publishing_either_output() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    let pack = root.join("resource_pack");
    write_minimal_pack(&pack);
    fs::write(pack.join("blocks.json"), b"{}").unwrap();
    fs::write(
        pack.join("textures/terrain_texture.json"),
        br#"{"texture_data":{"missing_tile":{"textures":"textures/blocks/stone"}}}"#,
    )
    .unwrap();
    fs::create_dir_all(root.join(assets::vanilla_pack::BEHAVIOR_BLOCKS_DIR)).unwrap();

    let name = assets::facts::pack::PINNED_BEHAVIOR_CUBES[0];
    let mut cube = arbitrary_stone(1, 0x00b1_6c7b);
    cube.name = name.into();
    let mut reserved = arbitrary_stone(2, 0x00c1_6c7b);
    reserved.name = assets::facts::block::RESERVED_BLOCK_NAME.into();
    let records = [arbitrary_air(0, 0x00a1_7e57), cube, reserved];
    let protocol = assets::active_content_registry_protocol();
    let blocks = registry_bytes_for_protocol(protocol, &records);
    let registry = root.join("registry.bin");
    let light = root.join("light-registry.bin");
    fs::write(&registry, &blocks).unwrap();
    fs::write(
        &light,
        light_registry_bytes_for_protocol(protocol, &blocks, records.len()),
    )
    .unwrap();

    let synthetic = run_assetc_compile(root, "{}", &pack, &registry, &light);
    assert!(
        synthetic.status.success(),
        "{}",
        String::from_utf8_lossy(&synthetic.stderr)
    );
    let blob = root.join("vanilla-out.mcbea");
    let keys = blob.with_extension("matkeys.json");
    let runtime = RuntimeAssets::decode(&fs::read(&blob).unwrap()).unwrap();
    let cube = runtime.resolve(NetworkIdMode::Sequential, 1);
    assert_eq!(cube.kind(), VisualKind::Cube);
    assert_ne!(
        cube.face(assets::BlockFace::Up).material_id(),
        assets::DIAGNOSTIC_MATERIAL
    );
    fs::remove_file(&blob).unwrap();
    fs::remove_file(&keys).unwrap();

    let pinned = run_assetc_compile(
        root,
        assets::VANILLA_SOURCE_MANIFEST,
        &pack,
        &registry,
        &light,
    );
    let stderr = String::from_utf8_lossy(&pinned.stderr);
    assert!(!pinned.status.success(), "{stderr}");
    assert!(
        stderr.contains(name) && stderr.contains("fallback texture"),
        "{stderr}"
    );
    assert!(!blob.exists() && !keys.exists());
}

#[test]
fn pinned_compile_requires_the_reserved_fallback_texture() {
    use assets::{
        facts::{
            block::RESERVED_BLOCK_NAME,
            pack::{PINNED_BEHAVIOR_CUBES, PINNED_BEHAVIOR_NON_CUBES},
        },
        vanilla_pack::BEHAVIOR_BLOCKS_DIR,
    };
    use pack_compile_input::pack::MISSING_TILE_TEXTURE_KEY;
    use serde_json::json;

    let directory = TempDir::new().unwrap();
    let root = directory.path();
    let pack = root.join("resource_pack");
    write_minimal_pack(&pack);
    write_png(
        &pack,
        "textures/blocks/missing",
        TILE_SIZE,
        TILE_SIZE,
        &solid(TILE_SIZE, TILE_SIZE, [200, 40, 80, 255]),
    );
    write_png(
        &pack,
        "textures/blocks/missing_variant",
        TILE_SIZE,
        TILE_SIZE,
        &solid(TILE_SIZE, TILE_SIZE, [40, 80, 200, 255]),
    );
    write_file(
        pack.join("models/blocks/fixture.geo.json"),
        br#"{"minecraft:geometry":[{
            "description":{"identifier":"geometry.fixture","texture_width":16,"texture_height":16},
            "bones":[{"name":"cap","cubes":[{"origin":[-2,7,1],"size":[4,2,3],"uv":[0,0]}]}]
        }]}"#,
    );

    let blocks = PINNED_BEHAVIOR_CUBES
        .map(|name| (name, VisualKind::Cube))
        .into_iter()
        .chain(PINNED_BEHAVIOR_NON_CUBES);
    let mut records = vec![arbitrary_air(0, 0x00a1_7e57)];
    for (name, kind) in blocks {
        let (geometry, family, flags, render_method) = match kind {
            VisualKind::Cube => (
                "minecraft:geometry.full_block",
                assets::ModelFamily::Cube,
                BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE,
                "opaque",
            ),
            VisualKind::Cross => (
                "minecraft:geometry.cross",
                assets::ModelFamily::Cross,
                BlockFlags::empty(),
                "alpha_test_single_sided",
            ),
            VisualKind::Model => (
                "geometry.fixture",
                assets::ModelFamily::Unknown,
                BlockFlags::empty(),
                "alpha_test_single_sided",
            ),
            _ => unreachable!(),
        };
        let id = records.len() as u32;
        let mut block = record(id, id, name, "{}", flags);
        block.model_family = family;
        records.push(block);
        let mut material = json!({"texture": "stone", "render_method": render_method});
        if kind != VisualKind::Cube {
            material["ambient_occlusion"] = json!(0.0);
        }
        write_file(
            root.join(BEHAVIOR_BLOCKS_DIR)
                .join(format!("{id}.block.json")),
            serde_json::to_vec(&json!({
                "format_version": "1.26.0",
                "minecraft:block": {
                    "description": {"identifier": name},
                    "components": {
                        "minecraft:geometry": {"identifier": geometry},
                        "minecraft:material_instances": {"*": material}
                    }
                }
            }))
            .unwrap(),
        );
    }
    let id = records.len() as u32;
    records.push(record(
        id,
        id,
        RESERVED_BLOCK_NAME,
        "{}",
        BlockFlags::empty(),
    ));

    let protocol = assets::active_content_registry_protocol();
    let blocks = registry_bytes_for_protocol(protocol, &records);
    let registry = root.join("registry.bin");
    let light = root.join("light-registry.bin");
    fs::write(&registry, &blocks).unwrap();
    fs::write(
        &light,
        light_registry_bytes_for_protocol(protocol, &blocks, records.len()),
    )
    .unwrap();

    let terrain = pack.join("textures/terrain_texture.json");
    let mut source: serde_json::Value =
        serde_json::from_slice(&fs::read(&terrain).unwrap()).unwrap();
    source["texture_data"][MISSING_TILE_TEXTURE_KEY] = json!({"textures": {"variations": [
        {"path": "textures/blocks/missing", "weight": 1},
        {"path": "textures/blocks/missing_variant", "weight": 1}
    ]}});
    fs::write(&terrain, serde_json::to_vec(&source).unwrap()).unwrap();
    let compile = || {
        run_assetc_compile(
            root,
            assets::VANILLA_SOURCE_MANIFEST,
            &pack,
            &registry,
            &light,
        )
    };
    let valid = compile();
    assert!(
        valid.status.success(),
        "{}",
        String::from_utf8_lossy(&valid.stderr)
    );
    let blob = root.join("vanilla-out.mcbea");
    let keys = blob.with_extension("matkeys.json");
    let runtime = RuntimeAssets::decode(&fs::read(&blob).unwrap()).unwrap();
    let reserved_face = runtime
        .resolve(NetworkIdMode::Sequential, id)
        .face(assets::BlockFace::Down);
    let fallback = runtime.material(reserved_face.material_id());
    assert_eq!(fallback.variation_count, 2);
    assert_ne!(
        runtime.material(fallback.variation_start).texture,
        runtime.material(fallback.variation_start + 1).texture
    );
    fs::remove_file(&blob).unwrap();
    fs::remove_file(&keys).unwrap();

    source["texture_data"]
        .as_object_mut()
        .unwrap()
        .remove(MISSING_TILE_TEXTURE_KEY);
    fs::write(&terrain, serde_json::to_vec(&source).unwrap()).unwrap();
    let invalid = compile();
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        !invalid.status.success(),
        "compiler accepted a pack without missing_tile"
    );
    assert!(
        stderr.contains(RESERVED_BLOCK_NAME) && stderr.contains(MISSING_TILE_TEXTURE_KEY),
        "{stderr}"
    );
    assert!(!blob.exists() && !keys.exists());

    // A normal texture on the reserved cube cannot stand in for missing_tile.
    source["texture_data"]["custom_fallback"] = json!({"textures": "textures/blocks/missing"});
    fs::write(&terrain, serde_json::to_vec(&source).unwrap()).unwrap();
    fs::write(
        pack.join("blocks.json"),
        json!({(RESERVED_BLOCK_NAME): {"textures": "custom_fallback"}}).to_string(),
    )
    .unwrap();
    let invalid = compile();
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        !invalid.status.success(),
        "compiler accepted an unrelated reserved texture"
    );
    assert!(
        stderr.contains(RESERVED_BLOCK_NAME) && stderr.contains(MISSING_TILE_TEXTURE_KEY),
        "{stderr}"
    );
    assert!(!blob.exists() && !keys.exists());

    source["texture_data"][MISSING_TILE_TEXTURE_KEY] =
        json!({"textures": "textures/blocks/missing"});
    fs::write(&terrain, serde_json::to_vec(&source).unwrap()).unwrap();
    fs::write(
        pack.join("blocks.json"),
        json!({(RESERVED_BLOCK_NAME): {"textures": {
            "down": MISSING_TILE_TEXTURE_KEY, "up": MISSING_TILE_TEXTURE_KEY, "side": "stone"
        }}})
        .to_string(),
    )
    .unwrap();
    let invalid = compile();
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        !invalid.status.success(),
        "compiler accepted a non-fallback side"
    );
    assert!(stderr.contains(RESERVED_BLOCK_NAME), "{stderr}");
    assert!(!blob.exists() && !keys.exists());

    source["texture_data"]["stone"] = json!({"textures": "textures/blocks/stone_flipbook"});
    fs::write(&terrain, serde_json::to_vec(&source).unwrap()).unwrap();
    fs::write(pack.join("blocks.json"), b"{}").unwrap();
    write_png(
        &pack,
        "textures/blocks/stone_flipbook",
        TILE_SIZE,
        TILE_SIZE * 2,
        &[
            solid(TILE_SIZE, TILE_SIZE, [120, 120, 120, 255]),
            solid(TILE_SIZE, TILE_SIZE, [200, 40, 80, 255]),
        ]
        .concat(),
    );
    fs::write(
        pack.join("textures/flipbook_textures.json"),
        br#"[{"flipbook_texture":"textures/blocks/stone_flipbook","atlas_tile":"stone"}]"#,
    )
    .unwrap();

    let synthetic = run_assetc_compile(root, "{}", &pack, &registry, &light);
    assert!(
        synthetic.status.success(),
        "{}",
        String::from_utf8_lossy(&synthetic.stderr)
    );
    let runtime = RuntimeAssets::decode(&fs::read(&blob).unwrap()).unwrap();
    let face = |id| {
        runtime.material(
            runtime
                .resolve(NetworkIdMode::Sequential, id)
                .face(assets::BlockFace::Down)
                .material_id(),
        )
    };
    let animated = face(records[1].sequential_id);
    let missing_tile = face(id).texture;
    let timeline = runtime.animations()[animated.animation as usize];
    assert_ne!(animated.texture, missing_tile);
    assert_eq!(
        runtime.animation_frames()[timeline.frame_start as usize + 1],
        missing_tile
    );
    fs::remove_file(&blob).unwrap();
    fs::remove_file(&keys).unwrap();

    let invalid = compile();
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        !invalid.status.success(),
        "compiler accepted a missing_tile flipbook frame"
    );
    assert!(stderr.contains(PINNED_BEHAVIOR_CUBES[0]), "{stderr}");
    assert!(!blob.exists() && !keys.exists());

    // A repacked model samples fresh layers even when its source is missing_tile.
    source["texture_data"]["stone"] = json!({"textures": "textures/blocks/stone"});
    fs::write(&terrain, serde_json::to_vec(&source).unwrap()).unwrap();
    fs::write(pack.join("textures/flipbook_textures.json"), b"[]").unwrap();
    let shelf = records
        .iter()
        .find(|record| record.name.as_ref() == PINNED_BEHAVIOR_NON_CUBES[1].0)
        .unwrap();
    let definition = root
        .join(BEHAVIOR_BLOCKS_DIR)
        .join(format!("{}.block.json", shelf.sequential_id));
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&definition).unwrap()).unwrap();
    document["minecraft:block"]["components"]["minecraft:material_instances"]["*"]["texture"] =
        json!(MISSING_TILE_TEXTURE_KEY);
    fs::write(&definition, serde_json::to_vec(&document).unwrap()).unwrap();
    write_png(
        &pack,
        "textures/blocks/missing",
        TILE_SIZE * 2,
        TILE_SIZE * 2,
        &solid(TILE_SIZE * 2, TILE_SIZE * 2, [200, 40, 80, 255]),
    );
    let synthetic = run_assetc_compile(root, "{}", &pack, &registry, &light);
    assert!(
        synthetic.status.success(),
        "{}",
        String::from_utf8_lossy(&synthetic.stderr)
    );
    let runtime = RuntimeAssets::decode(&fs::read(&blob).unwrap()).unwrap();
    let model = runtime
        .resolve(NetworkIdMode::Sequential, shelf.sequential_id)
        .model_template()
        .unwrap();
    assert_ne!(
        runtime.model_templates()[model as usize].flags & assets::MODEL_TEMPLATE_FLAG_SHEET_TILES,
        0
    );
    fs::remove_file(&blob).unwrap();
    fs::remove_file(&keys).unwrap();

    let invalid = compile();
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        !invalid.status.success(),
        "compiler accepted a repacked missing_tile model"
    );
    assert!(stderr.contains(shelf.name.as_ref()), "{stderr}");
    assert!(!blob.exists() && !keys.exists());
}
