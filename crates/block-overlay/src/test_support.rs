//! Custom blocks and packs shared with the tests of crates that consume compiled overlays.

use std::{io::Write, sync::Arc};

use protocol::{
    CustomBlock, CustomBlockVisuals, CustomBlocks, CustomMaterialInstance, CustomPermutation,
    CustomStateAxis, CustomStateValue, CustomTransformation, CustomVisualComponents,
};
use resource_pack::LayeredPackView;

use crate::CompiledBlockOverlay;

pub mod carriers;

pub use crate::compiler::SURFACE_BUDGET_LIMIT;

/// Compiles non-device fixtures against the full reference capacity.
pub fn compile_block_overlay(
    view: &LayeredPackView,
    blocks: &CustomBlocks,
    hashed: bool,
    keys: Option<&assets::material_keys::MaterialKeys>,
) -> Option<CompiledBlockOverlay> {
    crate::compile_block_overlay(
        view,
        blocks,
        hashed,
        keys,
        assets::MAX_TEXTURE_LAYERS as u32,
        None,
    )
}

/// Encodes an image whose pixels `pixel` supplies.
pub fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba(pixel(x, y)));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .expect("encode fixture png");
    bytes.into_inner()
}

/// The `geometry.gen` model: a full body, a top plate and a turned cube.
pub const GEOMETRY: &str = r#"{"format_version": "1.12.0", "minecraft:geometry": [{
    "description": {"identifier": "geometry.gen", "texture_width": 32, "texture_height": 32},
    "bones": [{"name": "block", "pivot": [0, 0, 0], "cubes": [
        {"origin": [-8, 0, -8], "size": [16, 16, 16], "uv": {
            "north": {"uv": [0, 0], "uv_size": [16, 16]},
            "east": {"uv": [16, 0], "uv_size": [16, 16]},
            "south": {"uv": [16, 0], "uv_size": [16, 16]},
            "west": {"uv": [16, 0], "uv_size": [16, 16]},
            "up": {"uv": [16, 32], "uv_size": [16, -16]},
            "down": {"uv": [0, 32], "uv_size": [16, -16]}}},
        {"origin": [-4, 16, -4], "size": [8, 1, 8], "uv": {"up": {"uv": [20, 20], "uv_size": [8, 8]}}},
        {"origin": [0, 0, 0], "size": [1, 1, 1], "rotation": [0, 45, 0], "uv": [0, 0]}
    ]}]}]}"#;

/// A pack with the `lucky` image, the animated `gen` texture and [`GEOMETRY`].
pub fn view() -> LayeredPackView {
    view_with_geometry(GEOMETRY.as_bytes())
}

/// Builds the normal overlay fixture with an alternate geometry document.
pub fn view_with_geometry(geometry: &[u8]) -> LayeredPackView {
    view_with_catalog(
        geometry,
        r#"{"texture_data": {
        "lucky": {"textures": "textures/blocks/lucky"},
        "gen": {"textures": ["textures/blocks/gen"]}}}"#,
    )
}

/// Builds the overlay fixture with an alternate geometry document and terrain catalog.
pub fn view_with_catalog(geometry: &[u8], terrain: &str) -> LayeredPackView {
    view_with_files(geometry, terrain, &[])
}

/// Builds the overlay fixture with further pack files.
pub fn view_with_files(geometry: &[u8], terrain: &str, files: &[(&str, &[u8])]) -> LayeredPackView {
    let id = "00000000-0000-0000-0000-000000000001";
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}]}}"#
    );
    let flipbook = r#"[{"flipbook_texture": "textures/blocks/gen", "atlas_tile": "gen",
        "frames": [1, 0], "ticks_per_frame": 15}]"#;
    let lucky = png(16, 16, |x, _| [x as u8 * 16, 200, 0, 255]);
    let gen_strip = png(32, 64, |_, y| {
        if y < 32 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        }
    });
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, bytes) in [
        ("manifest.json", manifest.as_bytes()),
        ("textures/terrain_texture.json", terrain.as_bytes()),
        ("textures/flipbook_textures.json", flipbook.as_bytes()),
        ("textures/blocks/lucky.png", &lucky),
        ("textures/blocks/gen.png", &gen_strip),
        ("models/blocks/gen.geo.json", geometry),
    ]
    .into_iter()
    .chain(files.iter().copied())
    {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    let archive = protocol::ResourcePackArchive::unencrypted(
        id.parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        writer.finish().unwrap().into_inner(),
    );
    LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(vec![archive]),
    ))
}

/// One default material instance drawing `texture` on every face.
pub fn materials(texture: &str) -> Option<Box<[CustomMaterialInstance]>> {
    Some(Box::new([CustomMaterialInstance::with_authored_defaults(
        "*", texture,
    )]))
}

/// A solid custom block with no physics or mining overrides.
pub fn block(name: &str, state_count: u32, visual: CustomBlockVisuals) -> CustomBlock {
    CustomBlock {
        mining: Default::default(),
        sound: None,
        state_physics_complete: false,
        state_physics: Default::default(),
        state_mining: Default::default(),
        player_interact: false,
        name: name.into(),
        tags: Default::default(),
        tags_complete: true,
        state_count,
        collides: true,
        collision_boxes: None,
        selection: Default::default(),
        friction: None,
        visual: Arc::new(visual),
    }
}

/// Components that rotate a block by `quarters` turns about Y.
pub fn turn(quarters: i32) -> CustomVisualComponents {
    CustomVisualComponents {
        transformation: Some(CustomTransformation {
            rotation: [0, quarters, 0],
            scale: [1.0; 3],
            translation: [0.0; 3],
        }),
        ..CustomVisualComponents::default()
    }
}

/// A `geometry.gen` block with four cardinal directions, two of them permutations.
pub fn generator() -> CustomBlock {
    let direction = |value: &str, quarters| CustomPermutation {
        physical: Default::default(),
        condition: format!("q.block_state('minecraft:cardinal_direction') == '{value}'").into(),
        components: turn(quarters),
    };
    block(
        "test:generator",
        4,
        CustomBlockVisuals {
            base: CustomVisualComponents {
                geometry: Some("geometry.gen".into()),
                materials: materials("gen"),
                ..CustomVisualComponents::default()
            },
            permutations: Box::new([direction("west", 1), direction("north", 0)]),
            state_axes: Box::new([CustomStateAxis {
                name: "minecraft:cardinal_direction".into(),
                values: ["south", "west", "north", "east"]
                    .map(|value| CustomStateValue::String(value.into()))
                    .into(),
            }]),
            ..CustomBlockVisuals::default()
        },
    )
}

/// Compiles a full cube, the four-state generator and a block whose texture is missing.
pub fn compiled() -> CompiledBlockOverlay {
    let lucky = block(
        "test:lucky",
        1,
        CustomBlockVisuals {
            base: CustomVisualComponents {
                geometry: Some("minecraft:geometry.full_block".into()),
                materials: materials("lucky"),
                ..CustomVisualComponents::default()
            },
            ..CustomBlockVisuals::default()
        },
    );
    let missing = block(
        "test:missing",
        1,
        CustomBlockVisuals {
            base: CustomVisualComponents {
                materials: materials("absent"),
                ..CustomVisualComponents::default()
            },
            ..CustomBlockVisuals::default()
        },
    );
    let blocks = CustomBlocks {
        blocks: vec![lucky, generator(), missing].into(),
        vanilla_blocks: Default::default(),
        skipped: 0,
    };
    compile_block_overlay(&view(), &blocks, false, None).expect("overlay")
}
