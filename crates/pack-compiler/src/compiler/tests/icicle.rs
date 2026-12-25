use super::*;
use assets::{
    BlockFace, CompiledBiomeAssets, MATERIAL_FLAG_ALPHA_CUTOUT, MODEL_QUAD_FLAG_FACE_MASK,
    MODEL_QUAD_FLAG_TWO_SIDED, MODEL_TEMPLATE_FLAG_SPELEOTHEM, NetworkIdMode, RuntimeAssets,
    VisualKind,
};

const THICKNESSES: [&str; 5] = ["tip", "frustum", "middle", "base", "merge"];
const CROSS_KEYS: [&str; 5] = [
    "icicle_tip",
    "icicle_frustrum",
    "icicle_middle",
    "icicle_base",
    "icicle_tip_merge",
];
const TOP_MARKER: u8 = 40;
const SIDE_MARKER: u8 = 80;
const MISSING_MARKER: u8 = 200;

/// Red channel of one thickness's cross art, unique across the fixture.
fn marker(thickness: usize) -> u8 {
    100 + thickness as u8 * 10
}

/// Builds a pack whose icicle block entry is sound-only, as vanilla's is, while the
/// terrain atlas names the shell and thickness arts the compiler resolves directly.
fn fixture(omitted: &[&str]) -> (assets::CompiledAssets, Vec<RegistryRecord>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../../../assets/bedrock-target.json"))
            .unwrap();
    let protocol = target["wire_protocol"].as_u64().unwrap() as u32;
    let registry_bytes =
        fs::read(root.join(target["artifacts"]["block_registry"].as_str().unwrap())).unwrap();
    let registry = assets::read_registry_for_protocol(&registry_bytes, protocol).unwrap();
    let lights = assets::read_light_registry_for_protocol(
        &fs::read(root.join(target["artifacts"]["light_registry"].as_str().unwrap())).unwrap(),
        &registry_bytes,
        registry.len(),
        protocol,
    )
    .unwrap();
    let records = registry
        .into_vec()
        .into_iter()
        .filter(|record| {
            matches!(
                record.name.as_ref(),
                "minecraft:air" | "minecraft:stone" | "minecraft:icicle"
            )
        })
        .collect::<Vec<_>>();
    let span = records
        .iter()
        .map(|record| record.sequential_id as usize + 1)
        .max()
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut texture_data = serde_json::Map::new();
    let mut blocks = serde_json::Map::new();
    for (key, red) in [("icicle_top", TOP_MARKER), ("icicle_side", SIDE_MARKER)]
        .into_iter()
        .chain(
            CROSS_KEYS
                .into_iter()
                .enumerate()
                .map(|(index, key)| (key, marker(index))),
        )
    {
        if omitted.contains(&key) {
            continue;
        }
        let path = format!("textures/blocks/{key}");
        write_png(
            directory.path().join(format!("{path}.png")),
            TILE_SIZE,
            TILE_SIZE,
            &[red, 90, 40, 255].repeat((TILE_SIZE * TILE_SIZE) as usize),
        );
        texture_data.insert(key.to_owned(), serde_json::json!({"textures": path}));
    }
    if !omitted.contains(&"missing_tile") {
        write_png(
            directory.path().join("textures/blocks/missing.png"),
            TILE_SIZE,
            TILE_SIZE,
            &[MISSING_MARKER, 90, 40, 255].repeat((TILE_SIZE * TILE_SIZE) as usize),
        );
        texture_data.insert(
            "missing_tile".to_owned(),
            serde_json::json!({"textures": "textures/blocks/missing"}),
        );
    }
    // Provisional fallback records need the canonical stone material to exist.
    write_png(
        directory.path().join("textures/blocks/stone.png"),
        TILE_SIZE,
        TILE_SIZE,
        &[1, 1, 1, 255].repeat((TILE_SIZE * TILE_SIZE) as usize),
    );
    texture_data.insert(
        "stone".to_owned(),
        serde_json::json!({"textures": "textures/blocks/stone"}),
    );
    blocks.insert("stone".to_owned(), serde_json::json!({"textures": "stone"}));
    blocks.insert("icicle".to_owned(), serde_json::json!({"sound": "icicle"}));
    write(
        directory.path().join("blocks.json"),
        serde_json::Value::Object(blocks).to_string(),
    );
    write(
        directory.path().join("textures/terrain_texture.json"),
        serde_json::json!({"texture_data": texture_data}).to_string(),
    );
    write(
        directory.path().join("textures/flipbook_textures.json"),
        "[]",
    );
    let (compiled, _) = super::super::compile_pack_inner(
        directory.path(),
        &records,
        &lights[..span],
        CompiledBiomeAssets::diagnostic(),
        protocol,
    )
    .unwrap();
    (compiled, records)
}

/// The first texel of a compiled material's atlas layer.
fn pixel(compiled: &assets::CompiledAssets, material: u32) -> [u8; 4] {
    let texture = compiled.materials[material as usize].texture;
    let mip = &compiled.texture_pages[texture.page() as usize].texture.mips[0];
    let start = texture.layer() as usize * (mip.size * mip.size * 4) as usize;
    mip.rgba8[start..start + 4].try_into().unwrap()
}

/// The first texel of a runtime visual's face material.
fn face_pixel(runtime: &RuntimeAssets, visual: assets::ResolvedBlock, face: BlockFace) -> [u8; 4] {
    let material = runtime.material(visual.face(face).material_id());
    let mip = &runtime
        .texture_pages()
        .get(material.texture.page() as usize)
        .unwrap()
        .texture
        .mips[0];
    let start = material.texture.layer() as usize * (mip.size * mip.size * 4) as usize;
    mip.rgba8[start..start + 4].try_into().unwrap()
}

fn state(record: &RegistryRecord) -> (usize, bool, bool) {
    let state: serde_json::Value = serde_json::from_str(&record.canonical_state).unwrap();
    let thickness = state["dripstone_thickness"]["value"].as_str().unwrap();
    let thickness = THICKNESSES
        .iter()
        .position(|value| *value == thickness)
        .unwrap();
    let attached = state["attached_bit"]["value"].as_u64().unwrap() != 0;
    let hanging = state["hanging"]["value"].as_u64().unwrap() != 0;
    (thickness, attached, hanging)
}

fn find(
    records: &[RegistryRecord],
    attached: bool,
    hanging: bool,
    thickness: usize,
) -> &RegistryRecord {
    records
        .iter()
        .find(|record| {
            record.name.as_ref() == "minecraft:icicle"
                && state(record) == (thickness, attached, hanging)
        })
        .unwrap()
}

/// The ten authored shell quads of a downward-attached icicle, before state rotation.
type ExpectedQuad = (u32, [[i16; 3]; 4], [[u16; 2]; 4]);

const SHELL_DOWN: [ExpectedQuad; 10] = [
    (
        2 | (2 << 4),
        [[0, 256, 0], [0, 256, 256], [256, 256, 256], [256, 256, 0]],
        [[0, 0], [0, 4096], [4096, 4096], [4096, 0]],
    ),
    (
        1,
        [[0, 240, 0], [256, 240, 0], [256, 240, 256], [0, 240, 256]],
        [[0, 0], [4096, 0], [4096, 4096], [0, 4096]],
    ),
    (
        5 | (5 << 4),
        [[0, 0, 0], [0, 256, 0], [256, 256, 0], [256, 0, 0]],
        [[4096, 4096], [4096, 0], [0, 0], [0, 4096]],
    ),
    (
        6,
        [[0, 0, 2], [256, 0, 2], [256, 256, 2], [0, 256, 2]],
        [[4096, 4096], [0, 4096], [0, 0], [4096, 0]],
    ),
    (
        5,
        [[0, 0, 254], [0, 256, 254], [256, 256, 254], [256, 0, 254]],
        [[0, 4096], [0, 0], [4096, 0], [4096, 4096]],
    ),
    (
        6 | (6 << 4),
        [[0, 0, 256], [256, 0, 256], [256, 256, 256], [0, 256, 256]],
        [[0, 4096], [4096, 4096], [4096, 0], [0, 0]],
    ),
    (
        3 | (3 << 4),
        [[0, 0, 0], [0, 0, 256], [0, 256, 256], [0, 256, 0]],
        [[0, 4096], [4096, 4096], [4096, 0], [0, 0]],
    ),
    (
        4,
        [[2, 0, 0], [2, 256, 0], [2, 256, 256], [2, 0, 256]],
        [[0, 4096], [0, 0], [4096, 0], [4096, 4096]],
    ),
    (
        3,
        [[254, 0, 0], [254, 0, 256], [254, 256, 256], [254, 256, 0]],
        [[4096, 4096], [0, 4096], [0, 0], [4096, 0]],
    ),
    (
        4 | (4 << 4),
        [[256, 0, 0], [256, 256, 0], [256, 256, 256], [256, 0, 256]],
        [[4096, 4096], [4096, 0], [0, 0], [0, 4096]],
    ),
];

/// The two authored crossed planes of a downward icicle, each drawn from both sides.
const CROSS_DOWN: [ExpectedQuad; 2] = [
    (
        MODEL_QUAD_FLAG_TWO_SIDED,
        [[13, 0, 243], [13, 256, 243], [243, 256, 13], [243, 0, 13]],
        [[4096, 4096], [4096, 0], [0, 0], [0, 4096]],
    ),
    (
        MODEL_QUAD_FLAG_TWO_SIDED,
        [[13, 0, 13], [13, 256, 13], [243, 256, 243], [243, 0, 243]],
        [[4096, 4096], [4096, 0], [0, 0], [0, 4096]],
    ),
];

fn turn_x(flags: u32) -> u32 {
    let map = |face: u32| match face {
        1 => 2,
        2 => 1,
        5 => 6,
        6 => 5,
        face => face,
    };
    map(flags & MODEL_QUAD_FLAG_FACE_MASK)
        | (map((flags >> 4) & MODEL_QUAD_FLAG_FACE_MASK) << 4)
        | (flags & !(MODEL_QUAD_FLAG_FACE_MASK | (MODEL_QUAD_FLAG_FACE_MASK << 4)))
}

fn turn_z(flags: u32) -> u32 {
    let map = |face: u32| match face {
        1 => 2,
        2 => 1,
        3 => 4,
        4 => 3,
        face => face,
    };
    map(flags & MODEL_QUAD_FLAG_FACE_MASK)
        | (map((flags >> 4) & MODEL_QUAD_FLAG_FACE_MASK) << 4)
        | (flags & !(MODEL_QUAD_FLAG_FACE_MASK | (MODEL_QUAD_FLAG_FACE_MASK << 4)))
}

fn template_quads<'a>(
    compiled: &'a assets::CompiledAssets,
    runtime: &RuntimeAssets,
    record: &RegistryRecord,
) -> &'a [assets::ModelQuad] {
    let visual = runtime.resolve(NetworkIdMode::Sequential, record.sequential_id);
    let template = compiled.model_templates[visual.model_template().unwrap() as usize];
    &compiled.model_quads[template.quad_start as usize..][..template.quad_count as usize]
}

#[test]
fn icicle_states_draw_the_attached_shell_and_crossed_planes() {
    let (compiled, records) = fixture(&[]);
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    let mut attached = 0;
    let mut unattached = 0;
    let mut templates = std::collections::BTreeSet::new();
    for record in records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:icicle")
    {
        let (thickness, is_attached, _) = state(record);
        let expected_quads = if is_attached { 12 } else { 2 };
        if is_attached {
            attached += 1;
        } else {
            unattached += 1;
        }
        for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
            let id = match mode {
                NetworkIdMode::Sequential => record.sequential_id,
                NetworkIdMode::Hashed => record.network_hash,
            };
            let visual = runtime.resolve(mode, id);
            assert_eq!(
                visual.kind(),
                VisualKind::Model,
                "{}",
                record.canonical_state
            );
            let template_id = visual.model_template().unwrap();
            let template = compiled.model_templates[template_id as usize];
            assert_eq!(
                template.quad_count, expected_quads,
                "{} in {mode:?}",
                record.canonical_state
            );
            assert_ne!(template.flags & MODEL_TEMPLATE_FLAG_SPELEOTHEM, 0);
            templates.insert(template_id);
            let quads = &compiled.model_quads[template.quad_start as usize..]
                [..template.quad_count as usize];
            if is_attached {
                for quad in &quads[..2] {
                    assert_eq!(pixel(&compiled, quad.material), [TOP_MARKER, 90, 40, 255]);
                }
                for quad in &quads[2..10] {
                    assert_eq!(pixel(&compiled, quad.material), [SIDE_MARKER, 90, 40, 255]);
                }
            }
            for quad in &quads[if is_attached { 10 } else { 0 }..] {
                assert_eq!(
                    pixel(&compiled, quad.material),
                    [marker(thickness), 90, 40, 255],
                    "{}",
                    record.canonical_state
                );
                assert_eq!(
                    quad.flags & MODEL_QUAD_FLAG_TWO_SIDED,
                    MODEL_QUAD_FLAG_TWO_SIDED
                );
            }
            for quad in quads {
                assert_ne!(
                    compiled.materials[quad.material as usize].flags & MATERIAL_FLAG_ALPHA_CUTOUT,
                    0
                );
            }
            assert_eq!(
                face_pixel(&runtime, visual, BlockFace::Up),
                [TOP_MARKER, 90, 40, 255],
                "{}",
                record.canonical_state
            );
            let offset = runtime.model_random_offset(template_id).unwrap();
            assert_eq!(
                offset.axes.map(|axis| axis.range),
                [[-0.125, 0.125], [0.0, 0.0], [-0.125, 0.125]]
            );
        }
    }
    assert_eq!((attached, unattached), (10, 10));
    assert_eq!(templates.len(), 20, "one template per state");
}

#[test]
fn icicle_quads_match_the_authored_shell_and_state_rotations() {
    let (compiled, records) = fixture(&[]);
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();

    let attached_down = find(&records, true, true, 0);
    let quads = template_quads(&compiled, &runtime, attached_down);
    assert_eq!(quads.len(), 12);
    for (quad, (flags, positions, uvs)) in quads[..10].iter().zip(SHELL_DOWN) {
        assert_eq!(
            (quad.flags, quad.positions, quad.uvs),
            (flags, positions, uvs)
        );
    }
    for (quad, (flags, positions, uvs)) in quads[10..].iter().zip(CROSS_DOWN) {
        assert_eq!(
            (quad.flags, quad.positions, quad.uvs),
            (flags, positions, uvs)
        );
    }

    let unattached_down = find(&records, false, true, 0);
    let quads = template_quads(&compiled, &runtime, unattached_down);
    assert_eq!(quads.len(), 2);
    for (quad, (flags, positions, uvs)) in quads.iter().zip(CROSS_DOWN) {
        assert_eq!(
            (quad.flags, quad.positions, quad.uvs),
            (flags, positions, uvs)
        );
    }

    // The upward attachment applies the blockstate's 180-degree X rotation.
    let attached_up = find(&records, true, false, 0);
    let quads = template_quads(&compiled, &runtime, attached_up);
    assert_eq!(quads.len(), 12);
    for (quad, (flags, positions, uvs)) in quads[..10].iter().zip(SHELL_DOWN) {
        let expected = positions.map(|[x, y, z]| [x, 256 - y, 256 - z]);
        assert_eq!(
            (quad.flags, quad.positions, quad.uvs),
            (turn_x(flags), expected, uvs)
        );
    }
    for (quad, (flags, positions, uvs)) in quads[10..].iter().zip(CROSS_DOWN) {
        let expected = positions.map(|[x, y, z]| [x, 256 - y, 256 - z]);
        assert_eq!(
            (quad.flags, quad.positions, quad.uvs),
            (turn_x(flags), expected, uvs)
        );
    }

    // An unattached upward icicle applies the blockstate's 180-degree Z rotation instead.
    let unattached_up = find(&records, false, false, 0);
    let quads = template_quads(&compiled, &runtime, unattached_up);
    assert_eq!(quads.len(), 2);
    for (quad, (flags, positions, uvs)) in quads.iter().zip(CROSS_DOWN) {
        let expected = positions.map(|[x, y, z]| [256 - x, 256 - y, z]);
        assert_eq!(
            (quad.flags, quad.positions, quad.uvs),
            (turn_z(flags), expected, uvs)
        );
    }
}

#[test]
fn icicle_art_falls_back_to_the_missing_tile_per_key() {
    let (compiled, records) = fixture(&["icicle_tip", "icicle_top"]);
    let runtime = RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap();
    for record in records
        .iter()
        .filter(|record| record.name.as_ref() == "minecraft:icicle")
    {
        let (thickness, attached, _) = state(record);
        let quads = template_quads(&compiled, &runtime, record);
        if attached {
            assert_eq!(
                pixel(&compiled, quads[0].material),
                [MISSING_MARKER, 90, 40, 255],
                "a missing shell top falls back to the missing tile"
            );
            assert_eq!(
                pixel(&compiled, quads[2].material),
                [SIDE_MARKER, 90, 40, 255],
                "present shell art still resolves"
            );
        }
        let cross = if attached { &quads[10] } else { &quads[0] };
        let expected = if thickness == 0 {
            MISSING_MARKER
        } else {
            marker(thickness)
        };
        assert_eq!(
            pixel(&compiled, cross.material),
            [expected, 90, 40, 255],
            "thickness {thickness} with icicle_tip absent"
        );
    }
}
