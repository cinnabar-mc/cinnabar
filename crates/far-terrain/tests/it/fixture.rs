//! A synthetic pack and column builder for surface extraction tests.

use std::{collections::BTreeMap, sync::Arc};

use assets::{
    BlockFlags, BlockVisual, CompiledAssets, CompiledBiomeAssets, ContributorRole,
    DIAGNOSTIC_MATERIAL, LinearBiomeTints, MATERIAL_FLAG_FOLIAGE_TINT, MATERIAL_FLAG_GRASS_TINT,
    MATERIAL_FLAG_WATER_TINT, Material, NO_ANIMATION, NO_MODEL_TEMPLATE, NetworkIdMode,
    ResolvedBiomeTints, RuntimeAssets, TextureArray, TextureMip, TexturePage, TextureRef,
    VisualKind,
};
use far_terrain::{
    ColumnSnapshot, MaterialId, SurfaceColours, SurfaceColumn, SurfaceContext, SurfacePalette,
    SurfaceResolver, TerrainForm, summarise_column,
};
use world::{RawBlockIds, SubChunk};

pub const AIR: u32 = 0;
pub const GRASS: u32 = 1;
pub const SAND: u32 = 2;
pub const WATER: u32 = 3;
pub const FLOWER: u32 = 4;
pub const LEAVES: u32 = 5;
pub const SLAB: u32 = 6;
pub const TORCH: u32 = 7;
/// A floating 8×8 cube, whose top and bottom together are half a block.
pub const NUB: u32 = 8;
/// A full-block model with a sand top over grass-material sides.
pub const CAPPED: u32 = 9;
/// Seasonal leaves whose sky-exposed top material is sand.
pub const SEASONAL_LEAVES: u32 = 10;
/// Ice, whose blended texture is half transparent.
pub const ICE: u32 = 11;
/// A seasonal foliage-tinted material, after the leaf materials.
pub const SEASONAL_MATERIAL: u32 = LEAF_MATERIAL_BASE + assets::SEASONAL_LEAF_MATERIAL_COUNT;

pub const SAND_RGB: [u8; 3] = [200, 180, 100];
pub const LEAF_RGB: [u8; 3] = [60, 160, 60];
pub const ICE_RGBA: [u8; 4] = [160, 190, 250, 128];
/// Untinted colour of the water texture.
pub const WATER_RGB: [u8; 3] = [128; 3];
pub const GRASS_TINT: [f32; 3] = [0.2, 0.5, 0.1];
pub const FOLIAGE_TINT: [f32; 3] = [0.1, 0.4, 0.1];
pub const WATER_TINT: [f32; 3] = [0.1, 0.2, 0.8];

/// Light a torch gives off, and what a block of water takes from the sky.
pub const TORCH_EMISSION: u8 = 14;
pub const WATER_FILTER: u8 = 1;

const LEAF_MATERIAL_BASE: u32 = 4;
/// Network hashes are the sequential IDs above this.
const HASH_BASE: u32 = 0x10000;

/// The canonical identity of a fixture block.
pub fn material_id(block: u32) -> MaterialId {
    MaterialId::from_network_hash(HASH_BASE + block)
}

fn visual(kind: VisualKind, flags: BlockFlags, material: u32, variant: u32) -> BlockVisual {
    BlockVisual {
        native_material: assets::native_material::NativeMaterialFacts::Unresolved,
        faces: [material; 6],
        flags,
        kind,
        support: assets::VisualSupport::Exact,
        contributor_role: match kind {
            VisualKind::Invisible => ContributorRole::Air,
            VisualKind::Liquid => ContributorRole::LiquidAdditional,
            _ => ContributorRole::Primary,
        },
        model_template: NO_MODEL_TEMPLATE,
        animation: NO_ANIMATION,
        variant,
        destroy: assets::compiled::block_destroy::BlockDestroyFacts::Unresolved,
    }
}

/// Layers: white, `sand`, grey, a leaf texture whose transparent half must not count, and ice.
fn textures(sand: [u8; 3]) -> TextureArray {
    let layers: [Box<dyn Fn(u32) -> [u8; 4]>; 5] = [
        Box::new(|_| [255; 4]),
        Box::new(move |_| [sand[0], sand[1], sand[2], 255]),
        Box::new(|_| [WATER_RGB[0], WATER_RGB[1], WATER_RGB[2], 255]),
        Box::new(|texel| {
            if texel % 2 == 0 {
                [LEAF_RGB[0], LEAF_RGB[1], LEAF_RGB[2], 255]
            } else {
                [0; 4]
            }
        }),
        Box::new(|_| ICE_RGBA),
    ];
    TextureArray {
        layers: layers.len() as u32,
        mips: [16_u32, 8, 4, 2, 1]
            .into_iter()
            .map(|size| {
                let mut rgba8 = Vec::new();
                for layer in &layers {
                    for texel in 0..size * size {
                        rgba8.extend_from_slice(&layer(texel));
                    }
                }
                TextureMip {
                    size,
                    rgba8: rgba8.into_boxed_slice(),
                }
            })
            .collect(),
    }
}

fn model_quad(positions: [[i16; 3]; 4]) -> assets::ModelQuad {
    faced_quad(positions, 0)
}

/// `face` is 1..=6 for down/up/west/east/north/south.
fn faced_quad(positions: [[i16; 3]; 4], face: u32) -> assets::ModelQuad {
    assets::ModelQuad {
        positions,
        uvs: [[0; 2]; 4],
        material: 2,
        flags: face,
    }
}

fn material(layer: u32, flags: u32) -> Material {
    Material {
        texture: TextureRef::new(0, layer).unwrap(),
        flags,
        animation: NO_ANIMATION,
        ..Material::unvaried()
    }
}

/// The fixture pack with its sand texture recoloured.
pub fn runtime_assets(sand: [u8; 3]) -> RuntimeAssets {
    let cube = BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE;
    let visuals = vec![
        visual(
            VisualKind::Invisible,
            BlockFlags::AIR,
            DIAGNOSTIC_MATERIAL,
            0,
        ),
        visual(VisualKind::Cube, cube, 1, 0),
        visual(VisualKind::Cube, cube, 2, 0),
        visual(VisualKind::Liquid, BlockFlags::empty(), 3, 0),
        visual(VisualKind::Cross, BlockFlags::empty(), 2, 0),
        visual(
            VisualKind::Cube,
            BlockFlags::CUBE_GEOMETRY | BlockFlags::LEAF_MODEL,
            DIAGNOSTIC_MATERIAL,
            assets::BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF | LEAF_MATERIAL_BASE,
        ),
    ];
    let mut visuals = visuals;
    visuals[FLOWER as usize].model_template = 0;
    let mut slab = visual(VisualKind::Model, BlockFlags::empty(), 2, 0);
    slab.model_template = 1;
    let mut torch = slab;
    torch.model_template = 2;
    let mut nub = slab;
    nub.model_template = 3;
    let mut capped = visual(VisualKind::Model, BlockFlags::empty(), 1, 0);
    capped.model_template = 4;
    let seasonal_leaves = visual(
        VisualKind::Cube,
        BlockFlags::CUBE_GEOMETRY | BlockFlags::LEAF_MODEL,
        DIAGNOSTIC_MATERIAL,
        assets::BLOCK_VISUAL_VARIANT_SEASONAL_LEAF | LEAF_MATERIAL_BASE,
    );
    let ice = visual(
        VisualKind::Cube,
        BlockFlags::CUBE_GEOMETRY,
        SEASONAL_MATERIAL + 1,
        0,
    );
    visuals.extend([slab, torch, nub, capped, seasonal_leaves, ice]);
    let mut materials = vec![
        Material::unvaried(),
        material(0, MATERIAL_FLAG_GRASS_TINT),
        material(1, 0),
        material(2, MATERIAL_FLAG_WATER_TINT),
    ];
    materials.extend((0..assets::SEASONAL_LEAF_MATERIAL_COUNT).map(|index| {
        if index == assets::SEASONAL_LEAF_EXPOSED_OFFSET + assets::BlockFace::Up as u32 {
            material(1, 0)
        } else {
            material(3, MATERIAL_FLAG_FOLIAGE_TINT)
        }
    }));
    materials.push(material(
        3,
        MATERIAL_FLAG_FOLIAGE_TINT | assets::MATERIAL_FLAG_SEASONAL_FOLIAGE,
    ));
    materials.push(material(4, assets::MATERIAL_FLAG_ALPHA_BLEND));
    let compiled = CompiledAssets {
        light_properties: (0..visuals.len() as u32)
            .map(|block| {
                match block {
                    TORCH => assets::LightProperties::new(TORCH_EMISSION, 0),
                    WATER => assets::LightProperties::new(0, WATER_FILTER),
                    _ => Ok(assets::LightProperties::default()),
                }
                .unwrap()
            })
            .collect(),
        hashed: (0..visuals.len() as u32)
            .map(|id| (HASH_BASE + id, id))
            .collect(),
        visuals: visuals.into_boxed_slice(),
        materials: materials.into_boxed_slice(),
        model_templates: Box::new([(0, 1), (1, 2), (3, 1), (4, 2), (6, 1)].map(
            |(quad_start, quad_count)| assets::ModelTemplate {
                quad_start,
                quad_count,
                flags: 0,
            },
        )),
        model_quads: Box::new([
            // A cross plane, a half slab's top and bottom, and a torch's small cap.
            model_quad([[0, 0, 0], [256, 0, 256], [256, 256, 256], [0, 256, 0]]),
            model_quad([[0, 128, 0], [0, 128, 256], [256, 128, 256], [256, 128, 0]]),
            model_quad([[0, 0, 0], [256, 0, 0], [256, 0, 256], [0, 0, 256]]),
            model_quad([
                [112, 160, 112],
                [112, 160, 144],
                [144, 160, 144],
                [144, 160, 112],
            ]),
            faced_quad(
                [
                    [64, 192, 64],
                    [64, 192, 192],
                    [192, 192, 192],
                    [192, 192, 64],
                ],
                2,
            ),
            faced_quad(
                [[64, 64, 64], [192, 64, 64], [192, 64, 192], [64, 64, 192]],
                1,
            ),
            faced_quad(
                [[0, 256, 0], [0, 256, 256], [256, 256, 256], [256, 256, 0]],
                2,
            ),
        ]),
        animations: Box::new([]),
        animation_frames: Box::new([]),
        texture_pages: vec![TexturePage::new(textures(sand))].into_boxed_slice(),
        biomes: CompiledBiomeAssets::diagnostic(),
        provenance: assets::BlobProvenance {
            source_manifest_sha256: [0xA5; 32],
            block_registry_sha256: [0x5A; 32],
            light_registry_sha256: [0x33; 32],
            biome_registry_sha256: [0x3C; 32],
        },
    };
    RuntimeAssets::decode(&assets::encode_blob(&compiled).expect("encode far-terrain assets"))
        .expect("decode far-terrain assets")
}

fn rgba(rgb: [f32; 3]) -> [f32; 4] {
    [rgb[0], rgb[1], rgb[2], 1.0]
}

pub fn tints() -> ResolvedBiomeTints {
    ResolvedBiomeTints {
        skipped_definitions: 0,
        records: Box::new([LinearBiomeTints {
            raw_id: 0,
            flags: 0,
            grass: rgba(GRASS_TINT),
            foliage: rgba(FOLIAGE_TINT),
            birch: rgba(FOLIAGE_TINT),
            evergreen: rgba(FOLIAGE_TINT),
            water: rgba(WATER_TINT),
            dry_foliage: rgba(FOLIAGE_TINT),
            seasonal_foliage: [[1.0; 4]; assets::seasonal_foliage::SEASONAL_FOLIAGE_COUNT],
        }]),
        biomes: Box::new([None]),
        swamp_grass_palette: Box::new([]),
        raw_id_to_dense: Box::new([0]),
    }
}

pub fn context() -> SurfaceContext {
    repacked_context(SAND_RGB)
}

/// The same session under a pack whose sand is `sand`.
pub fn repacked_context(sand: [u8; 3]) -> SurfaceContext {
    let assets = Arc::new(runtime_assets(sand));
    SurfaceContext {
        air: AIR,
        colours: Arc::new(SurfaceColours::new(&assets)),
        assets,
        mode: NetworkIdMode::Sequential,
        default_biome: 0,
        form: TerrainForm::Ground,
    }
}

/// The same pack in a dimension of floating islands.
pub fn islands_context() -> SurfaceContext {
    SurfaceContext {
        form: TerrainForm::Islands,
        ..context()
    }
}

/// The colours of `context`'s pack under the fixture's biome tints.
pub fn palette(context: &SurfaceContext) -> SurfacePalette {
    SurfacePalette::new(Arc::clone(&context.colours), Arc::new(tints()))
}

/// Summarises `column` and resolves what is seen of it from above.
pub fn surface(context: &SurfaceContext, column: &ColumnSnapshot) -> SurfaceColumn {
    SurfaceResolver::new(&palette(context))
        .with_form(context.form)
        .column(&summarise_column(context, column))
}

fn zig_zag(value: u32) -> Vec<u8> {
    let mut value = (value << 1) ^ ((value as i32 >> 31) as u32);
    let mut bytes = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            bytes.push(byte);
            return bytes;
        }
        bytes.push(byte | 0x80);
    }
}

/// One v9 network sub-chunk whose two layers are `block(x, y, z)`.
pub fn section(block: impl Fn(u8, u8, u8) -> [u32; 2]) -> Arc<SubChunk> {
    let mut bytes = vec![9, 2, 0];
    for layer in 0..2 {
        let mut palette = Vec::<u32>::new();
        let mut indices = [0_u32; 4096];
        for (linear, index) in indices.iter_mut().enumerate() {
            let (x, z, y) = (
                (linear >> 8) as u8,
                ((linear >> 4) & 15) as u8,
                (linear & 15) as u8,
            );
            let id = block(x, y, z)[layer];
            *index = palette
                .iter()
                .position(|&known| known == id)
                .unwrap_or_else(|| {
                    palette.push(id);
                    palette.len() - 1
                }) as u32;
        }
        bytes.push((8 << 1) | 1);
        for word in indices.as_chunks::<4>().0 {
            let packed = word
                .iter()
                .enumerate()
                .fold(0_u32, |packed, (slot, &index)| {
                    packed | (index << (slot * 8))
                });
            bytes.extend_from_slice(&packed.to_le_bytes());
        }
        bytes.extend(zig_zag(palette.len() as u32));
        for id in palette {
            bytes.extend(zig_zag(id));
        }
    }
    Arc::new(SubChunk::decode(&bytes, &RawBlockIds { air: AIR }))
}

pub fn column(sections: impl IntoIterator<Item = (i32, Arc<SubChunk>)>) -> ColumnSnapshot {
    ColumnSnapshot::new(
        Arc::new(sections.into_iter().collect::<BTreeMap<_, _>>()),
        Vec::new(),
    )
}
