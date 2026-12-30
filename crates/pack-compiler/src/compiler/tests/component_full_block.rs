use super::*;
use assets::{
    AssetError, BlockFace, CompiledBiomeAssets, ModelFamily, NetworkIdMode, RuntimeAssets,
};

const POLISHED_PIXEL: [u8; 4] = [230, 230, 225, 255];
const DIRT_PIXEL: [u8; 4] = [120, 85, 58, 255];
const MISSING_PIXEL: [u8; 4] = [255, 0, 255, 255];
const SEA_LANTERN_RESOURCE_PIXEL: [u8; 4] = [180, 220, 190, 255];
const SEA_LANTERN_BEHAVIOR_PIXEL: [u8; 4] = [40, 60, 200, 255];

/// Writes a pack whose `blocks.json` names polished calcite with only a sound, while its
/// behavior definition carries the opaque full-block material vanilla draws it with.
fn write_fixture(
    format_version: &str,
    components: serde_json::Value,
) -> (tempfile::TempDir, Vec<RegistryRecord>) {
    let protocol = assets::active_content_registry_protocol();
    let records =
        assets::read_registry_for_protocol(assets::pinned_block_registry_bytes(), protocol)
            .unwrap()
            .into_vec()
            .into_iter()
            .filter(|record| {
                matches!(
                    record.name.as_ref(),
                    "minecraft:air"
                        | "minecraft:dirt"
                        | "minecraft:polished_calcite"
                        | "minecraft:sea_lantern"
                )
            })
            .collect::<Vec<_>>();
    let root = tempfile::tempdir().unwrap();
    let resource = root.path().join("resource_pack");
    let behavior = root.path().join("behavior_pack");
    write(
        resource.join("blocks.json"),
        r#"{"polished_calcite":{"sound":"calcite"},"dirt":{"textures":"dirt"},"seaLantern":{"textures":"sea_lantern_art"}}"#,
    );
    write(
        resource.join("textures/terrain_texture.json"),
        r#"{"texture_data":{
            "polished_calcite":{"textures":"textures/blocks/polished"},
            "dirt":{"textures":"textures/blocks/dirt"},
            "missing_tile":{"textures":"textures/blocks/missing"},
            "sea_lantern_art":{"textures":"textures/blocks/sea_lantern_art"},
            "sea_lantern_behavior":{"textures":"textures/blocks/sea_lantern_behavior"}
        }}"#,
    );
    write(resource.join("textures/flipbook_textures.json"), "[]");
    for (name, pixel) in [
        ("polished", POLISHED_PIXEL),
        ("dirt", DIRT_PIXEL),
        ("missing", MISSING_PIXEL),
        ("sea_lantern_art", SEA_LANTERN_RESOURCE_PIXEL),
        ("sea_lantern_behavior", SEA_LANTERN_BEHAVIOR_PIXEL),
    ] {
        write_png(
            resource.join(format!("textures/blocks/{name}.png")),
            TILE_SIZE,
            TILE_SIZE,
            &pixel.repeat((TILE_SIZE * TILE_SIZE) as usize),
        );
    }
    write(
        behavior.join("blocks/polished_calcite.block.json"),
        serde_json::to_vec(&serde_json::json!({
            "format_version": format_version,
            "minecraft:block": {"description":{"identifier":"minecraft:polished_calcite"},"components": components}
        }))
        .unwrap(),
    );
    // A legacy-alias resource binding (`seaLantern`) must keep winning over this behavior
    // material, exactly as it did before behavior materials were bound for cubes.
    write(
        behavior.join("blocks/sea_lantern.block.json"),
        serde_json::to_vec(&serde_json::json!({
            "format_version": "1.26.0",
            "minecraft:block": {"description":{"identifier":"minecraft:sea_lantern"},"components": {
                "minecraft:geometry":{"identifier":"minecraft:geometry.full_block"},
                "minecraft:material_instances":{"*":{"texture":"sea_lantern_behavior","render_method":"opaque"}}
            }}
        }))
        .unwrap(),
    );
    (root, records)
}

fn read(
    root: &tempfile::TempDir,
    records: &[RegistryRecord],
) -> Result<pack_compile_input::PackSources, AssetError> {
    pack_compile_input::pack::read_pack_with_behavior(
        &root.path().join("resource_pack"),
        &root.path().join("behavior_pack"),
        records,
    )
}

fn fixture(
    format_version: &str,
    components: serde_json::Value,
) -> (assets::CompiledAssets, Vec<RegistryRecord>) {
    let (root, records) = write_fixture(format_version, components);
    let pack = read(&root, &records).unwrap();
    let resource = root.path().join("resource_pack");
    let count = records
        .iter()
        .map(|record| record.sequential_id as usize + 1)
        .max()
        .unwrap();
    let (compiled, _) = super::super::compile_pack_sources(
        &resource,
        pack,
        &records,
        &vec![assets::LightProperties::default(); count],
        CompiledBiomeAssets::diagnostic(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    (compiled, records)
}

fn components() -> serde_json::Value {
    serde_json::json!({
        "minecraft:geometry":{"identifier":"minecraft:geometry.full_block"},
        "minecraft:material_instances":{"*":{"texture":"polished_calcite","render_method":"opaque"}}
    })
}

/// The first texel of the material `record` draws face `face` with, in both id modes.
fn face_pixel(
    runtime: &RuntimeAssets,
    record: &RegistryRecord,
    mode: NetworkIdMode,
    face: BlockFace,
) -> [u8; 4] {
    let id = match mode {
        NetworkIdMode::Sequential => record.sequential_id,
        NetworkIdMode::Hashed => record.network_hash,
    };
    let visual = runtime.resolve(mode, id);
    assert_eq!(visual.kind(), VisualKind::Cube);
    let material = runtime.material(visual.face(face).material_id());
    let page = runtime
        .texture_pages()
        .get(material.texture.page() as usize)
        .expect("material page");
    let mip = &page.texture.mips[0];
    let start = material.texture.layer() as usize * (mip.size * mip.size * 4) as usize;
    mip.rgba8[start..start + 4].try_into().unwrap()
}

#[test]
fn behavior_full_block_material_textures_a_sound_only_block() {
    let (compiled, records) = fixture("1.26.0", components());
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    let polished = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:polished_calcite")
        .unwrap();
    let dirt = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:dirt")
        .unwrap();
    let sea_lantern = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:sea_lantern")
        .unwrap();
    // The fixture's sea lantern must be eligible for the behavior binding, or the
    // resource-art assertion below could pass without the guard being exercised.
    assert_eq!(sea_lantern.model_family, ModelFamily::Cube);
    for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
        for face in BlockFace::ALL {
            assert_eq!(
                face_pixel(&runtime, polished, mode, face),
                POLISHED_PIXEL,
                "polished calcite {mode:?} face {face:?}"
            );
            assert_eq!(
                face_pixel(&runtime, dirt, mode, face),
                DIRT_PIXEL,
                "dirt {mode:?} face {face:?}"
            );
            assert_eq!(
                face_pixel(&runtime, sea_lantern, mode, face),
                SEA_LANTERN_RESOURCE_PIXEL,
                "sea lantern {mode:?} face {face:?} keeps its legacy-alias resource art"
            );
        }
    }
}

#[test]
fn qualified_world_binding_keeps_distinct_face_pixels_and_carried_art() {
    use pack_compile_input::pack::{
        resolve_carried_down_key, resolve_carried_fallback_key, runtime_binding_identity,
    };

    let (root, records) = write_fixture("1.26.0", components());
    let resource = root.path().join("resource_pack");
    write(
        resource.join("blocks.json"),
        r#"{"minecraft:sea_lantern":{"textures":{"up":"sea_lantern_art","down":"dirt","side":"polished_calcite"},"carried_textures":"sea_lantern_art"}}"#,
    );
    let lantern = records
        .iter()
        .find(|r| r.name.as_ref() == "minecraft:sea_lantern")
        .unwrap();
    let pack = read(&root, &records).unwrap();
    let binding_name = runtime_binding_identity(&pack.blocks, lantern).0;
    let carried = resolve_carried_down_key(&pack.blocks, lantern).map(std::borrow::Cow::into_owned);
    let carried_fallback = resolve_carried_fallback_key(&pack.blocks, lantern, BlockFace::Down);

    let count = records
        .iter()
        .map(|record| record.sequential_id as usize + 1)
        .max()
        .unwrap();
    let (compiled, _) = super::super::compile_pack_sources(
        &resource,
        pack,
        &records,
        &vec![assets::LightProperties::default(); count],
        CompiledBiomeAssets::diagnostic(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    for (face, pixel) in [
        (BlockFace::Up, SEA_LANTERN_RESOURCE_PIXEL),
        (BlockFace::Down, DIRT_PIXEL),
        (BlockFace::East, POLISHED_PIXEL),
    ] {
        assert_eq!(
            face_pixel(&runtime, lantern, NetworkIdMode::Sequential, face),
            pixel
        );
    }
    assert_eq!(binding_name.as_ref(), "minecraft:sea_lantern");
    assert_eq!(carried.as_deref(), Some("sea_lantern_art"));
    assert_eq!(carried_fallback.as_deref(), Some("dirt"));
}

#[test]
fn unsupported_behavior_full_block_material_keeps_the_missing_tile() {
    let mut unsupported = components();
    unsupported["minecraft:material_instances"]["*"]["render_method"] =
        serde_json::json!("alpha_test_single_sided");
    let (compiled, records) = fixture("1.26.0", unsupported);
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    let polished = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:polished_calcite")
        .unwrap();
    for face in BlockFace::ALL {
        assert_eq!(
            face_pixel(&runtime, polished, NetworkIdMode::Hashed, face),
            MISSING_PIXEL,
            "unsupported material face {face:?}"
        );
    }
}

/// Before format 1.26.0 the full-block down face keeps an orientation scalar cube art cannot carry.
#[test]
fn pre_1_26_behavior_full_block_material_keeps_the_missing_tile() {
    let (compiled, records) = fixture("1.21.0", components());
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    let polished = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:polished_calcite")
        .unwrap();
    for face in BlockFace::ALL {
        assert_eq!(
            face_pixel(&runtime, polished, NetworkIdMode::Hashed, face),
            MISSING_PIXEL,
            "pre-1.26 full block face {face:?}"
        );
    }
}

/// A second definition of one cube must not let traversal order pick its texture.
#[test]
fn duplicate_behavior_full_block_definitions_are_rejected() {
    let (root, records) = write_fixture("1.26.0", components());
    let mut other = components();
    other["minecraft:material_instances"]["*"]["texture"] = serde_json::json!("dirt");
    write(
        root.path()
            .join("behavior_pack/blocks/old/polished_calcite.block.json"),
        serde_json::to_vec(&serde_json::json!({
            "format_version": "1.26.0",
            "minecraft:block": {"description":{"identifier":"minecraft:polished_calcite"},"components": other}
        }))
        .unwrap(),
    );
    assert!(matches!(
        read(&root, &records),
        Err(AssetError::DuplicateBlockKey { ref key, .. }) if &**key == "minecraft:polished_calcite"
    ));
}

#[test]
fn a_carried_override_keeps_the_default_opaque_world_material() {
    use pack_compile_input::pack::{resolve_carried_down_key, resolve_texture_key};
    let mut material = components();
    material["minecraft:material_instances"]["*"]
        .as_object_mut()
        .unwrap()
        .remove("render_method");
    let (root, records) = write_fixture("1.26.0", material);
    write(
        root.path().join("resource_pack/blocks.json"),
        r#"{"polished_calcite":{"carried_textures":"dirt"},"dirt":{"textures":"dirt"},"seaLantern":{"carried_textures":"sea_lantern_art"}}"#,
    );
    let pack = read(&root, &records).unwrap();
    let lantern = records
        .iter()
        .find(|r| r.name.as_ref() == "minecraft:sea_lantern")
        .unwrap();
    assert_eq!(
        pack_compile_input::pack::runtime_binding_identity(&pack.blocks, lantern)
            .0
            .as_ref(),
        "seaLantern"
    );
    assert_eq!(
        resolve_carried_down_key(&pack.blocks, lantern).as_deref(),
        Some("sea_lantern_art")
    );
    let block = records
        .iter()
        .find(|r| r.name.as_ref() == "minecraft:polished_calcite")
        .unwrap();
    assert_eq!(
        resolve_carried_down_key(&pack.blocks, block).as_deref(),
        Some("dirt")
    );
    assert_eq!(
        resolve_texture_key(&pack.blocks, block, BlockFace::Down)
            .key
            .as_deref(),
        Some("polished_calcite")
    );
}

#[test]
fn offset_geometry_cannot_use_a_fixed_cube() {
    let mut material = components();
    material["minecraft:random_offset"] = serde_json::json!({"x":{"range":{"min":-2, "max":2}}});
    let (compiled, records) = fixture("1.26.0", material);
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    let block = records
        .iter()
        .find(|r| r.name.as_ref() == "minecraft:polished_calcite")
        .unwrap();
    assert_eq!(
        face_pixel(&runtime, block, NetworkIdMode::Hashed, BlockFace::Down),
        MISSING_PIXEL
    );
}

#[test]
fn exact_carried_art_wins_over_a_carried_only_alias() {
    let (root, records) = write_fixture("1.26.0", components());
    for source in [
        r#"{"seaLantern":{"textures":"dirt","carried_textures":"dirt"},"sea_lantern":{"textures":"sea_lantern_art"}}"#,
        r#"{"seaLantern":{"carried_textures":"dirt"},"sea_lantern":{"textures":"dirt","carried_textures":"sea_lantern_art"}}"#,
        r#"{"seaLantern":{"textures":"dirt","carried_textures":"dirt"},"sea_lantern":{"carried_textures":"sea_lantern_art"}}"#,
    ] {
        write(root.path().join("resource_pack/blocks.json"), source);
        let pack = read(&root, &records).unwrap();
        let lantern = records
            .iter()
            .find(|r| r.name.as_ref() == "minecraft:sea_lantern")
            .unwrap();
        assert_eq!(
            pack_compile_input::pack::resolve_carried_down_key(&pack.blocks, lantern).as_deref(),
            Some("sea_lantern_art")
        );
    }
}
