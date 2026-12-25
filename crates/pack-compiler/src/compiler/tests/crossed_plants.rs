//! Plants with a flower or grass outline draw as crossed cutout sprites, never as textured boxes.

use super::*;
use assets::{
    BlockFace, CompiledBiomeAssets, MODEL_QUAD_FLAG_TWO_SIDED, ModelQuad, NetworkIdMode,
    RuntimeAssets, facts::rules,
};

/// Outline classes whose every member vanilla draws as crossed sprite planes.
const CROSSED_OUTLINES: [&str; 14] = [
    "shape:BUSH",
    "shape:CACTUS_FLOWER",
    "shape:CRIMSON_FUNGUS",
    "shape:DOUBLE_PLANT",
    "shape:FLOWER",
    "shape:GRASS",
    "shape:HANGING_MOSS",
    "shape:HANGING_ROOTS",
    "shape:MUSHROOM",
    "shape:NETHER_SPROUTS",
    "shape:PITCHER_PLANT",
    "shape:SHORT_DRY_GRASS",
    "shape:TALL_DRY_GRASS",
    "shape:WARPED_FUNGUS",
];

/// Non-plant records a compile needs: canonical air, and the stone that untextured boxes borrow.
fn is_support(record: &RegistryRecord) -> bool {
    matches!(record.name.as_ref(), "minecraft:air" | "minecraft:stone")
}

/// Every pinned state whose outline rule names a crossed plant, plus the support records.
fn crossed_plants() -> Vec<RegistryRecord> {
    let outlines = rules::policy()
        .block_rules
        .iter()
        .filter(|rule| CROSSED_OUTLINES.contains(&rule.fact.as_str()))
        .collect::<Vec<_>>();
    assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap()
    .into_vec()
    .into_iter()
    .filter(|record| {
        let state = serde_json::from_str(&record.canonical_state).unwrap();
        is_support(record)
            || outlines
                .iter()
                .any(|rule| rule.matches(&record.name, &state, record.model_family))
    })
    .collect()
}

/// Compiles `records` against a pack whose sprites are opaque tiles of one distinct red each.
fn compile(
    records: &[RegistryRecord],
    blocks: &serde_json::Value,
    terrain: &serde_json::Value,
    sprites: &[(&str, u8)],
) -> RuntimeAssets {
    let directory = tempfile::tempdir().unwrap();
    write(
        directory.path().join("blocks.json"),
        serde_json::to_vec(blocks).unwrap(),
    );
    write(
        directory.path().join("textures/terrain_texture.json"),
        serde_json::to_vec(&serde_json::json!({ "texture_data": terrain })).unwrap(),
    );
    write(
        directory.path().join("textures/flipbook_textures.json"),
        "[]",
    );
    for (name, red) in sprites {
        write_png(
            directory.path().join(format!("textures/blocks/{name}.png")),
            TILE_SIZE,
            TILE_SIZE,
            &[*red, 90, 40, 255].repeat((TILE_SIZE * TILE_SIZE) as usize),
        );
    }
    let span = records
        .iter()
        .map(|record| record.sequential_id as usize + 1)
        .max()
        .unwrap();
    let (compiled, _) = super::super::compile_pack_inner(
        directory.path(),
        records,
        &vec![assets::LightProperties::default(); span],
        CompiledBiomeAssets::diagnostic(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap()
}

/// Borrows the placed model of one compiled record.
fn quads<'a>(runtime: &'a RuntimeAssets, record: &RegistryRecord) -> &'a [ModelQuad] {
    let visual = runtime.resolve(NetworkIdMode::Sequential, record.sequential_id);
    let template = runtime.model_templates()[visual.model_template().unwrap() as usize];
    &runtime.model_quads()[template.quad_start as usize..][..template.quad_count as usize]
}

#[test]
fn every_plant_outline_compiles_to_upright_cutout_sprites() {
    let records = crossed_plants();
    let blocks = records
        .iter()
        .filter_map(|record| record.name.strip_prefix("minecraft:"))
        .filter(|name| *name != "air")
        .map(|name| (name.to_owned(), serde_json::json!({ "textures": "plant" })))
        .collect::<serde_json::Map<_, _>>();
    for name in ["closed_eyeblossom", "open_eyeblossom", "pitcher_plant"] {
        assert!(blocks.contains_key(name), "{name} has no plant outline");
    }
    let runtime = compile(
        &records,
        &blocks.into(),
        &serde_json::json!({ "plant": { "textures": "textures/blocks/plant" } }),
        &[("plant", 200)],
    );
    let boxed = records
        .iter()
        .filter(|record| !is_support(record))
        .filter(|record| {
            let visual = runtime.resolve(NetworkIdMode::Sequential, record.sequential_id);
            visual.kind() != VisualKind::Cross || visual.support() != VisualSupport::Exact
        })
        .map(|record| (&record.name, &record.canonical_state))
        .collect::<Vec<_>>();
    assert!(boxed.is_empty(), "plants drawn without a cross: {boxed:?}");
    for record in records.iter().filter(|record| !is_support(record)) {
        for quad in quads(&runtime, record) {
            let heights = quad.positions.map(|position| position[1]);
            assert_ne!(
                heights.iter().min(),
                heights.iter().max(),
                "{} draws a horizontal cap",
                record.name
            );
            assert_ne!(
                runtime.material(quad.material).flags & assets::MATERIAL_FLAG_ALPHA_CUTOUT,
                0,
                "{} is not cut out",
                record.name
            );
        }
    }
}

#[test]
fn eyeblossoms_and_pitcher_plants_draw_two_planes_of_their_own_art() {
    const CLOSED: u8 = 10;
    const OPEN: u8 = 20;
    const EYES: u8 = 30;
    const LOWER: u8 = 40;
    const UPPER: u8 = 50;
    let mut records = crossed_plants();
    records.retain(|record| {
        is_support(record)
            || matches!(
                record.name.as_ref(),
                "minecraft:closed_eyeblossom"
                    | "minecraft:open_eyeblossom"
                    | "minecraft:pitcher_plant"
            )
    });
    let runtime = compile(
        &records,
        &serde_json::json!({
            "stone": { "textures": "lower" },
            "closed_eyeblossom": { "textures": "closed" },
            "open_eyeblossom": { "textures": "open" },
            "pitcher_plant": { "textures": { "down": "lower", "side": "lower", "up": "upper" } }
        }),
        &serde_json::json!({
            "closed": { "textures": ["textures/blocks/closed"] },
            "open": { "textures": ["textures/blocks/open", "textures/blocks/eyes"] },
            "lower": { "textures": "textures/blocks/lower" },
            "upper": { "textures": "textures/blocks/upper" }
        }),
        &[
            ("closed", CLOSED),
            ("open", OPEN),
            ("eyes", EYES),
            ("lower", LOWER),
            ("upper", UPPER),
        ],
    );
    let mut seen = 0;
    for record in &records {
        let art = match (record.name.as_ref(), record.canonical_state.contains(":1}")) {
            ("minecraft:closed_eyeblossom", _) => CLOSED,
            ("minecraft:open_eyeblossom", _) => OPEN,
            ("minecraft:pitcher_plant", false) => LOWER,
            ("minecraft:pitcher_plant", true) => UPPER,
            _ => continue,
        };
        seen += 1;
        let planes = quads(&runtime, record);
        assert_eq!(planes.len(), 2, "{}", record.name);
        for plane in planes {
            assert_eq!(plane.flags, MODEL_QUAD_FLAG_TWO_SIDED);
            let texture = runtime.material(plane.material).texture;
            let mip = &runtime.texture_pages()[texture.page() as usize]
                .texture
                .mips[0];
            let first = (texture.layer() * mip.size * mip.size * 4) as usize;
            assert_eq!(
                mip.rgba8[first], art,
                "{} {}",
                record.name, record.canonical_state
            );
        }
        let visual = runtime.resolve(NetworkIdMode::Hashed, record.network_hash);
        assert_eq!(visual.kind(), VisualKind::Cross);
        assert_eq!(
            visual.face(BlockFace::Up).material_id(),
            planes[0].material,
            "{} keeps one sprite for every face",
            record.name
        );
    }
    assert_eq!(seen, 4, "both eyeblossoms and both pitcher plant halves");
}
