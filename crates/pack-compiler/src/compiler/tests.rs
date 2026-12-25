use std::{collections::BTreeMap, fs, path::Path};

use ::image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

use super::CompileRuleResult;
use super::inspect_animation_inventory;
use assets::{RegistryRecord, TILE_SIZE, VisualKind, VisualSupport};

#[path = "tests/anvil.rs"]
mod anvil;
#[path = "tests/authored_models.rs"]
mod authored_models;
#[path = "tests/azalea.rs"]
mod azalea;
#[path = "tests/barrel.rs"]
pub(crate) mod barrel;
#[path = "tests/beacon.rs"]
mod beacon;
#[path = "tests/bell.rs"]
mod bell;
#[path = "tests/brewing_stand.rs"]
mod brewing_stand;
#[path = "tests/bubble_column.rs"]
mod bubble_column;
#[path = "tests/campfire.rs"]
mod campfire;
#[path = "tests/candle.rs"]
mod candle;
#[path = "tests/candle_cake.rs"]
mod candle_cake;
#[path = "tests/chorus_flower.rs"]
mod chorus_flower;
#[path = "tests/command_block.rs"]
mod command_block;
#[path = "tests/component_cross.rs"]
mod component_cross;
#[path = "tests/component_full_block.rs"]
mod component_full_block;
#[path = "tests/coral.rs"]
mod coral;
#[path = "tests/crop_families.rs"]
mod crop_families;
#[path = "tests/crops.rs"]
mod crops;
#[path = "tests/crossed_plants.rs"]
mod crossed_plants;
#[path = "tests/crystal_texture.rs"]
mod crystal_texture;
#[path = "tests/dragon_egg.rs"]
mod dragon_egg;
#[path = "tests/dried_ghast.rs"]
mod dried_ghast;
#[path = "tests/end_rod.rs"]
mod end_rod;
#[path = "tests/entity_particles.rs"]
mod entity_particles;
#[path = "tests/facing.rs"]
mod facing;
#[path = "tests/facing_cube.rs"]
mod facing_cube;
#[path = "tests/flowerbed.rs"]
mod flowerbed;
#[path = "tests/grass_side_mips.rs"]
mod grass_side_mips;
#[path = "tests/grindstone.rs"]
mod grindstone;
#[path = "tests/heavy_core.rs"]
mod heavy_core;
#[path = "tests/hollow_containers.rs"]
mod hollow_containers;
#[path = "tests/hopper.rs"]
mod hopper;
#[path = "tests/isotropic.rs"]
mod isotropic;
#[path = "tests/lantern.rs"]
mod lantern;
#[path = "tests/lectern.rs"]
mod lectern;
#[path = "tests/lever.rs"]
mod lever;
#[path = "tests/lightning_rod.rs"]
mod lightning_rod;
#[path = "tests/mapped_face.rs"]
mod mapped_face;
#[path = "tests/potted_plants.rs"]
mod potted_plants;
#[path = "tests/sculk.rs"]
mod sculk;
#[path = "tests/sea_pickle.rs"]
mod sea_pickle;
#[path = "tests/shelf_cake.rs"]
mod shelf_cake;
#[path = "tests/shelf_tiles.rs"]
mod shelf_tiles;
#[path = "tests/speleothem.rs"]
mod speleothem;
#[path = "tests/spore_blossom.rs"]
mod spore_blossom;
#[path = "tests/stonecutter.rs"]
mod stonecutter;
#[path = "tests/straw_beds.rs"]
mod straw_beds;
#[path = "tests/sunflower.rs"]
mod sunflower;
#[path = "tests/torch.rs"]
mod torch;
#[path = "tests/trapdoor.rs"]
mod trapdoor;
#[path = "tests/tripwire_hook.rs"]
mod tripwire_hook;
#[path = "tests/vine_stem.rs"]
mod vine_stem;

fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, contents).expect("write fixture");
}

fn write_png(path: impl AsRef<Path>, width: u32, height: u32, rgba8: &[u8]) {
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(rgba8, width, height, ExtendedColorType::Rgba8)
        .expect("encode synthetic PNG");
    write(path, png);
}

#[test]
fn animation_inventory_inspects_a_bounded_pack_without_installing_it() {
    let directory = tempfile::tempdir().expect("create inventory fixture");
    write(directory.path().join("blocks.json"), "{}");
    write(
        directory.path().join("textures/terrain_texture.json"),
        r#"{"texture_data":{
                "still":{"textures":"textures/blocks/still"},
                "animated":{"textures":"textures/blocks/animated"}
            }}"#,
    );
    write(
        directory.path().join("textures/flipbook_textures.json"),
        r#"[{"flipbook_texture":"textures/blocks/animated","atlas_tile":"animated"}]"#,
    );
    write_png(
        directory.path().join("textures/blocks/still.png"),
        TILE_SIZE,
        TILE_SIZE,
        &vec![7; (TILE_SIZE * TILE_SIZE * 4) as usize],
    );
    let mut strip = vec![0; (TILE_SIZE * TILE_SIZE * 2 * 4) as usize];
    for pixel in strip
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .take((TILE_SIZE * TILE_SIZE) as usize)
    {
        pixel.copy_from_slice(&[10, 20, 30, 255]);
    }
    for pixel in strip
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .skip((TILE_SIZE * TILE_SIZE) as usize)
    {
        pixel.copy_from_slice(&[40, 50, 60, 255]);
    }
    write_png(
        directory.path().join("textures/blocks/animated.png"),
        TILE_SIZE,
        TILE_SIZE * 2,
        &strip,
    );

    let inventory = inspect_animation_inventory(directory.path(), 3, 2)
        .expect("inspect synthetic animation inventory");

    assert_eq!(inventory.static_sources, 1);
    assert_eq!(inventory.reachable_animations, 1);
    assert_eq!(inventory.physical_animation_frames, 2);
    assert_eq!(inventory.deduplicated_layers, 4);
    assert_eq!(inventory.page_layers.as_ref(), [3, 1]);
}

#[test]
fn animation_inventory_counts_catalog_only_missing_static_aliases() {
    let directory = tempfile::tempdir().expect("create missing-static fixture");
    write(directory.path().join("blocks.json"), "{}");
    write(
        directory.path().join("textures/terrain_texture.json"),
        r#"{"texture_data":{
                "virtual":{"textures":"textures/blocks/not_a_physical_file"}
            }}"#,
    );
    write(
        directory.path().join("textures/flipbook_textures.json"),
        "[]",
    );

    let inventory = inspect_animation_inventory(directory.path(), 8, 2)
        .expect("catalog-only static aliases are measurable, not animation failures");

    assert_eq!(inventory.catalog_static_sources, 1);
    assert_eq!(inventory.static_sources, 0);
    assert_eq!(inventory.missing_static_sources, 1);
    assert_eq!(inventory.deduplicated_layers, 1, "diagnostic only");
}

#[test]
fn animation_inventory_counts_non_tile_static_uv_sheets_without_paging_them() {
    let directory = tempfile::tempdir().expect("create non-tile fixture");
    write(directory.path().join("blocks.json"), "{}");
    write(
        directory.path().join("textures/terrain_texture.json"),
        r#"{"texture_data":{
                "model_uv":{"textures":"textures/blocks/model_uv"}
            }}"#,
    );
    write(
        directory.path().join("textures/flipbook_textures.json"),
        "[]",
    );
    write_png(
        directory.path().join("textures/blocks/model_uv.png"),
        24,
        12,
        &vec![255; 24 * 12 * 4],
    );

    let inventory = inspect_animation_inventory(directory.path(), 8, 2)
        .expect("non-tile model sheets remain outside texture pages");

    assert_eq!(inventory.catalog_static_sources, 1);
    assert_eq!(inventory.static_sources, 0);
    assert_eq!(inventory.missing_static_sources, 0);
    assert_eq!(inventory.non_tile_static_sources, 1);
    assert_eq!(inventory.deduplicated_layers, 1, "diagnostic only");
}

#[test]
fn animation_inventory_rejects_a_missing_flipbook_strip() {
    let directory = tempfile::tempdir().expect("create missing-animation fixture");
    write(directory.path().join("blocks.json"), "{}");
    write(
        directory.path().join("textures/terrain_texture.json"),
        r#"{"texture_data":{
                "animated":{"textures":"textures/blocks/missing_strip"}
            }}"#,
    );
    write(
        directory.path().join("textures/flipbook_textures.json"),
        r#"[{
                "flipbook_texture":"textures/blocks/missing_strip",
                "atlas_tile":"animated"
            }]"#,
    );

    let error = inspect_animation_inventory(directory.path(), 8, 2)
        .expect_err("a missing physical animation strip must fail closed");
    assert!(matches!(
        error,
        assets::AssetError::MissingAnimationTexture { ref source_path }
            if source_path.as_ref() == "textures/blocks/missing_strip"
    ));
}

#[test]
fn visual_family_dispatch_uses_explicit_ordered_outcomes() {
    assert!(matches!(
        CompileRuleResult::NoMatch,
        CompileRuleResult::NoMatch
    ));
    assert!(matches!(
        CompileRuleResult::Reject,
        CompileRuleResult::Reject
    ));
    let visual = assets::BlockVisual::diagnostic(
        assets::BlockFlags::empty(),
        assets::ContributorRole::Primary,
    );
    assert!(matches!(
        CompileRuleResult::Compiled(visual),
        CompileRuleResult::Compiled(observed) if observed == visual
    ));
}

/// Builds one canonical-shaped air record at an arbitrary wire identity.
fn synthetic_air_record(sequential_id: u32, network_hash: u32) -> RegistryRecord {
    RegistryRecord {
        beacon_tint: assets::BeaconTint::Unresolved,
        traits: assets::registry::BlockTraits::empty(),
        survival: assets::registry::SurvivalRule::None,
        properties: Box::new([]),
        sequential_id,
        network_hash,
        name: "minecraft:air".into(),
        canonical_state: "{}".into(),
        flags: assets::BlockFlags::AIR,
        model_family: assets::ModelFamily::Air,
        contributor_role: assets::ContributorRole::Air,
        model_state: Default::default(),
        face_coverage: 0,
        collision_seed: Default::default(),
        provenance: assets::RegistryProvenance::PMMP,
    }
}

fn empty_pack_sources() -> pack_compile_input::PackSources {
    let directory = tempfile::tempdir().expect("create empty-pack fixture");
    // `read_pack` borrows nothing from the directory after parsing, so leak
    // the temporary directory for the lifetime of the returned sources.
    let root = directory.path().to_path_buf();
    std::mem::forget(directory);
    write(root.join("blocks.json"), "{}");
    write(
        root.join("textures/terrain_texture.json"),
        r#"{"texture_data":{}}"#,
    );
    write(root.join("textures/flipbook_textures.json"), "[]");
    pack_compile_input::pack::read_pack(&root).expect("parse synthetic empty pack")
}

fn no_exact_admissions() -> super::visuals::dispatcher::ExactAdmissions {
    super::visuals::dispatcher::ExactAdmissions {
        mineral_cubes: false,
        chiseled_bookshelves: false,
        resin_clumps: false,
        selector_alias_cubes: false,
        cacti: false,
        cakes: false,
        farmland: false,
        bee_housing: false,
    }
}

#[test]
fn canonical_air_at_an_arbitrary_identity_compiles_to_the_exact_invisible_route() {
    let pack = empty_pack_sources();
    const ARBITRARY_ID: u32 = 7_004;
    const ARBITRARY_HASH: u32 = 0x1234_5678;
    let records = vec![synthetic_air_record(ARBITRARY_ID, ARBITRARY_HASH)];
    let fallback = super::visuals::fallback::inventory(assets::active_content_registry_protocol())
        .expect("resolve the fallback inventory");

    let (visuals, hashed, _, _) = super::visuals::dispatcher::compile_visuals(
        &records,
        &pack,
        &BTreeMap::new(),
        0,
        fallback,
        &Default::default(),
        no_exact_admissions(),
    )
    .expect("compile a single-air synthetic registry");

    assert_eq!(hashed.as_ref(), &[(ARBITRARY_HASH, ARBITRARY_ID)]);
    assert_eq!(visuals[ARBITRARY_ID as usize].kind, VisualKind::Invisible);
    assert_eq!(visuals[ARBITRARY_ID as usize].support, VisualSupport::Exact);
}

#[test]
fn non_canonical_air_flagged_decoys_keep_the_stripped_diagnostic_route() {
    let pack = empty_pack_sources();
    const CANONICAL_ID: u32 = 9_000;
    let mut decoy = synthetic_air_record(9_001, 0x0bad_f00d);
    decoy.name = "custom:air".into();
    let records = vec![synthetic_air_record(CANONICAL_ID, 0x5afe_0000), decoy];
    let fallback = super::visuals::fallback::inventory(assets::active_content_registry_protocol())
        .expect("resolve the fallback inventory");

    let (visuals, _, _, _) = super::visuals::dispatcher::compile_visuals(
        &records,
        &pack,
        &BTreeMap::new(),
        0,
        fallback,
        &Default::default(),
        no_exact_admissions(),
    )
    .expect("compile a canonical-plus-decoy-air synthetic registry");

    assert_eq!(visuals[CANONICAL_ID as usize].kind, VisualKind::Invisible);
    assert_eq!(visuals[CANONICAL_ID as usize].support, VisualSupport::Exact);
    let visual = &visuals[9_001];
    assert_eq!(visual.kind, VisualKind::Diagnostic);
    assert_eq!(visual.support, VisualSupport::Diagnostic);
    assert!(!visual.flags.contains(assets::BlockFlags::AIR));
    assert_eq!(visual.contributor_role, assets::ContributorRole::Primary);
}

#[test]
fn every_current_registry_button_uses_the_family_route() {
    let records = assets::read_registry_for_protocol(
        include_bytes!("../../../assets/data/block-registry-v2259.bin"),
        2259,
    )
    .unwrap();
    let unsupported = records
        .iter()
        .filter(|record| record.model_family == assets::ModelFamily::Button)
        .filter(|record| !super::classification::is_button(record))
        .map(|record| record.name.as_ref())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(unsupported.is_empty(), "{unsupported:?}");
}

#[test]
fn current_heads_never_emit_terrain_geometry_over_the_block_actor() {
    let bytes = include_bytes!("../../../assets/data/block-registry-v2259.bin");
    let protocol = assets::registry_header_protocol(bytes).unwrap();
    let records = assets::read_registry_for_protocol(bytes, protocol).unwrap();
    let fallback = super::visuals::fallback::inventory(protocol).unwrap();
    let (visuals, _, _, _) = super::visuals::dispatcher::compile_visuals(
        &records,
        &empty_pack_sources(),
        &BTreeMap::new(),
        0,
        fallback,
        &Default::default(),
        no_exact_admissions(),
    )
    .unwrap();
    let heads: Vec<_> = records
        .iter()
        .filter(|record| assets::vanilla_skull_type(&record.name).is_some())
        .collect();
    assert!(!heads.is_empty());
    for record in heads {
        let visual = &visuals[record.sequential_id as usize];
        assert_eq!(visual.kind, VisualKind::Invisible, "{}", record.name);
        assert_eq!(visual.support, VisualSupport::Exact);
        assert_eq!(visual.model_template, assets::NO_MODEL_TEMPLATE);
    }
}

/// The v2259 fallback inventory carries cube envelopes for these blocks; they must not win.
#[test]
fn render_invisible_blocks_compile_invisible_even_with_a_fallback_entry() {
    let records = assets::read_registry_for_protocol(
        include_bytes!("../../../assets/data/block-registry-v2259.bin"),
        2259,
    )
    .unwrap();
    let fallback = super::visuals::fallback::inventory(2259).expect("v2259 fallback inventory");
    let (visuals, _, _, _) = super::visuals::dispatcher::compile_visuals(
        &records,
        &empty_pack_sources(),
        &BTreeMap::new(),
        0,
        fallback,
        &Default::default(),
        no_exact_admissions(),
    )
    .expect("compile the pinned v2259 registry");
    let invisible = records
        .iter()
        .filter(|record| super::visuals::literal::is_default_invisible(&record.name))
        .collect::<Vec<_>>();
    for name in [
        "minecraft:barrier",
        "minecraft:structure_void",
        "minecraft:invisible_bedrock",
        "minecraft:moving_block",
        "minecraft:piston_arm_collision",
        "minecraft:sticky_piston_arm_collision",
        "minecraft:light_block_0",
        "minecraft:light_block_15",
    ] {
        assert!(
            invisible.iter().any(|record| record.name.as_ref() == name),
            "{name}"
        );
    }
    assert_eq!(invisible.len(), 32);
    for record in invisible {
        let visual = &visuals[record.sequential_id as usize];
        assert_eq!(visual.kind, VisualKind::Invisible, "{}", record.name);
        assert!(
            !visual.flags.intersects(
                assets::BlockFlags::CUBE_GEOMETRY | assets::BlockFlags::OCCLUDES_FULL_FACE
            ),
            "{} must not cull its neighbours",
            record.name
        );
    }
}

// Packaged installs delete the unpacked pack, so the sidecar must carry every vanilla alias.
#[test]
fn material_keys_carry_every_vanilla_terrain_alias() {
    let directory = tempfile::tempdir().expect("create alias fixture");
    write(directory.path().join("blocks.json"), "{}");
    write(
        directory.path().join("textures/terrain_texture.json"),
        r#"{"texture_data":{
                "stone":{"textures":"textures/blocks/stone"},
                "variants":{"textures":["textures/blocks/first","textures/blocks/second"]}
            }}"#,
    );
    write(
        directory.path().join("textures/flipbook_textures.json"),
        r#"[{"flipbook_texture":"textures/blocks/animated", "atlas_tile":"stone",
            "frames":[1,0], "ticks_per_frame":7, "replicate":2, "blend_frames":false}]"#,
    );
    let (_, keys) = super::compile_pack_inner(
        directory.path(),
        &[synthetic_air_record(0, 0)],
        &[assets::LightProperties::default()],
        assets::CompiledBiomeAssets::diagnostic(),
        assets::active_content_registry_protocol(),
    )
    .expect("compile alias fixture");
    let terrain = keys
        .terrain_entries()
        .find(|(key, _)| *key == "variants")
        .unwrap()
        .1;
    assert_eq!(
        terrain["textures"],
        serde_json::json!(["textures/blocks/first", "textures/blocks/second"])
    );
    assert_eq!(
        keys.aliases().collect::<Vec<_>>(),
        [
            ("stone", "textures/blocks/stone"),
            ("variants", "textures/blocks/first")
        ]
    );
    let source = &keys.flipbooks()[0];
    assert_eq!(
        keys.flipbook_destinations()
            .map(|(key, counts)| (key, counts.to_vec()))
            .collect::<Vec<_>>(),
        [("stone", vec![1]), ("variants", vec![1, 1])]
    );
    assert_eq!(source.texture_path.as_ref(), "textures/blocks/animated");
    assert_eq!(source.frames.as_ref(), [1, 0]);
    assert_eq!(
        (
            source.ticks_per_frame,
            source.replicate,
            source.blend_frames
        ),
        (7, 2, false)
    );
    let round_trip = assets::material_keys::MaterialKeys::from_json(&keys.to_json(1), 1).unwrap();
    assert_eq!(round_trip.flipbooks(), keys.flipbooks());
}
