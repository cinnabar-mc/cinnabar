use super::*;
use assets::{BlockFace, CompiledBiomeAssets, NetworkIdMode, RuntimeAssets};

const ICE_PIXEL: [u8; 4] = [170, 220, 245, 255];
const AMETHYST_PIXEL: [u8; 4] = [180, 120, 220, 255];
const DIRT_PIXEL: [u8; 4] = [120, 85, 58, 255];
const MISSING_PIXEL: [u8; 4] = [255, 0, 255, 255];

/// Builds a pack whose `blocks.json` names ice crystal with only a sound (and, when
/// `carried`, a carried texture instead of world textures), while the terrain atlas
/// carries its same-named texture and amethyst cluster keeps its entry. Also returns
/// the carried face and down keys resolved from the read pack for an ice crystal.
fn fixture(
    carried: bool,
) -> (
    assets::CompiledAssets,
    Vec<RegistryRecord>,
    Option<String>,
    Option<String>,
) {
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
                        | "minecraft:amethyst_cluster"
                        | "minecraft:dirt"
                        | "minecraft:ice_crystal"
                )
            })
            .collect::<Vec<_>>();
    let root = tempfile::tempdir().unwrap();
    let resource = root.path().join("resource_pack");
    let behavior = root.path().join("behavior_pack");
    let ice_entry = if carried {
        r#"{"sound":"ice_crystal","carried_textures":"ice_carried"}"#
    } else {
        r#"{"sound":"ice_crystal"}"#
    };
    write(
        resource.join("blocks.json"),
        format!(
            r#"{{"ice_crystal":{ice_entry},"amethyst_cluster":{{"textures":"amethyst_cluster"}},"dirt":{{"textures":"dirt"}}}}"#
        ),
    );
    write(
        resource.join("textures/terrain_texture.json"),
        r#"{"texture_data":{
            "ice_crystal":{"textures":"textures/blocks/ice"},
            "ice_carried":{"textures":"textures/blocks/carried"},
            "amethyst_cluster":{"textures":"textures/blocks/amethyst"},
            "dirt":{"textures":"textures/blocks/dirt"},
            "missing_tile":{"textures":"textures/blocks/missing"}
        }}"#,
    );
    write(resource.join("textures/flipbook_textures.json"), "[]");
    for (name, pixel) in [
        ("ice", ICE_PIXEL),
        ("carried", [90, 200, 170, 255]),
        ("amethyst", AMETHYST_PIXEL),
        ("dirt", DIRT_PIXEL),
        ("missing", MISSING_PIXEL),
    ] {
        write_png(
            resource.join(format!("textures/blocks/{name}.png")),
            TILE_SIZE,
            TILE_SIZE,
            &pixel.repeat((TILE_SIZE * TILE_SIZE) as usize),
        );
    }
    let pack =
        pack_compile_input::pack::read_pack_with_behavior(&resource, &behavior, &records).unwrap();
    let ice_sample = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:ice_crystal")
        .unwrap();
    let carried_face = pack_compile_input::pack::resolve_carried_face_key(
        &pack.blocks,
        ice_sample,
        BlockFace::Down,
    );
    let carried_down = pack_compile_input::pack::resolve_carried_down_key(&pack.blocks, ice_sample)
        .map(|key| key.into_owned());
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
        protocol,
    )
    .unwrap();
    (compiled, records, carried_face, carried_down)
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
    let material = runtime.material(visual.face(face).material_id());
    let page = runtime
        .texture_pages()
        .get(material.texture.page() as usize)
        .expect("material page");
    let mip = &page.texture.mips[0];
    let start = material.texture.layer() as usize * (mip.size * mip.size * 4) as usize;
    mip.rgba8[start..start + 4].try_into().unwrap()
}

fn assert_ice_crystal_visual(compiled: &assets::CompiledAssets, records: &[RegistryRecord]) {
    let runtime = RuntimeAssets::decode(&assets::encode_blob(compiled).unwrap()).unwrap();
    let ice = records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:ice_crystal")
        .collect::<Vec<_>>();
    assert_eq!(ice.len(), 6, "one record per block_face direction");
    for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
        for record in &ice {
            let id = match mode {
                NetworkIdMode::Sequential => record.sequential_id,
                NetworkIdMode::Hashed => record.network_hash,
            };
            let visual = runtime.resolve(mode, id);
            assert_eq!(
                visual.kind(),
                VisualKind::Model,
                "ice crystal {} in {mode:?} must draw crossed crystal planes",
                record.canonical_state
            );
            let template = compiled.model_templates[visual.model_template().unwrap() as usize];
            assert_eq!(template.quad_count, 2, "crystal planes in {mode:?}");
            assert_eq!(
                face_pixel(&runtime, record, mode, BlockFace::Up),
                ICE_PIXEL,
                "ice crystal {} in {mode:?}",
                record.canonical_state
            );
        }
    }
}

#[test]
fn sound_only_crystal_draws_its_same_named_terrain_texture() {
    let (compiled, records, carried_face, carried_down) = fixture(false);
    assert_ice_crystal_visual(&compiled, &records);
    assert_eq!(carried_face, None, "no carried texture declared");
    assert_eq!(
        carried_down.as_deref(),
        Some("ice_crystal"),
        "the installed world binding is the carried fallback"
    );
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    let amethyst = records
        .iter()
        .find(|record| record.name.as_ref() == "minecraft:amethyst_cluster")
        .unwrap();
    for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
        assert_eq!(
            face_pixel(&runtime, amethyst, mode, BlockFace::Up),
            AMETHYST_PIXEL,
            "amethyst cluster keeps its blocks.json art in {mode:?}"
        );
    }
}

#[test]
fn carried_only_crystal_keeps_its_carried_art_and_gains_the_world_binding() {
    let (compiled, records, carried_face, carried_down) = fixture(true);
    assert_ice_crystal_visual(&compiled, &records);
    assert_eq!(
        carried_face.as_deref(),
        Some("ice_carried"),
        "the declared carried texture still resolves for item artwork"
    );
    assert_eq!(
        carried_down.as_deref(),
        Some("ice_carried"),
        "carried art wins over the installed world binding"
    );
}
