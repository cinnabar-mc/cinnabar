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
    let records = [arbitrary_air(0, 0x00a1_7e57), cube];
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
