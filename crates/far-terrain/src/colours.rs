//! Average texture colours of the active pack's materials, and biome tints in sRGB.

use std::collections::HashMap;

use assets::{
    BIOME_TINT_FLAG_SEASONAL_FOLIAGE, BLOCK_VISUAL_VARIANT_MATERIAL_MASK,
    BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF, BLOCK_VISUAL_VARIANT_SEASONAL_LEAF,
    BLOCK_VISUAL_VARIANT_TOP_SNOW, BlockFace, LinearBiomeTints, MATERIAL_FLAG_ALPHA_BLEND,
    MATERIAL_FLAG_BIRCH_FOLIAGE, MATERIAL_FLAG_DRY_FOLIAGE, MATERIAL_FLAG_EVERGREEN_FOLIAGE,
    MATERIAL_FLAG_EXPOSED_FOLIAGE, MATERIAL_FLAG_FOLIAGE_CLASS_MASK, MATERIAL_FLAG_FOLIAGE_TINT,
    MATERIAL_FLAG_GRASS_TINT, MATERIAL_FLAG_SEASONAL_FOLIAGE, MATERIAL_FLAG_TINT_MASK,
    MATERIAL_FLAG_WATER_TINT, NetworkIdMode, ResolvedBlock, RuntimeAssets,
    SEASONAL_LEAF_EXPOSED_OFFSET, VisualKind,
    seasonal_foliage::{SEASONAL_FOLIAGE_COUNT, seasonal_foliage_palette_index},
};

use crate::MaterialId;

/// Per-material average sRGB colour and tint flags, and which models read as a surface from
/// above, for one runtime asset set.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceColours {
    materials: Box<[MaterialColour]>,
    /// Indexed by model template.
    model_tops: Box<[ModelTop]>,
    /// The pack material on top of each block state the assets name.
    tops: HashMap<MaterialId, u32>,
    /// Identities of sequential block IDs.
    identities: HashMap<u32, MaterialId>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ModelTop {
    covers: bool,
    material: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MaterialColour {
    rgb: [f32; 3],
    /// Mean alpha of the texture.
    opacity: f32,
    flags: u32,
}

impl SurfaceColours {
    /// Averages each material's base texture layer, weighting texels by alpha.
    #[must_use]
    pub fn new(assets: &RuntimeAssets) -> Self {
        let mut layers = HashMap::<(u32, u32), ([f32; 3], f32)>::new();
        let materials = assets
            .materials()
            .iter()
            .map(|material| {
                let key = (material.texture.page(), material.texture.layer());
                let (rgb, opacity) = *layers
                    .entry(key)
                    .or_insert_with(|| layer_average(assets, key.0, key.1));
                MaterialColour {
                    rgb,
                    opacity,
                    flags: material.flags,
                }
            })
            .collect();
        let templates = assets.model_templates();
        let model_tops = (0..templates.len() as u32)
            .map(|first| model_top(assets, first))
            .collect();
        let mut colours = Self {
            materials,
            model_tops,
            tops: HashMap::new(),
            identities: HashMap::new(),
        };
        for (hash, sequential) in assets.network_hashes() {
            let material = MaterialId::from_network_hash(hash);
            if let Some(block) = assets.resolve_known(NetworkIdMode::Sequential, sequential) {
                let top = colours.top_material(block);
                colours.tops.insert(material, top);
                colours.identities.entry(sequential).or_insert(material);
            }
        }
        colours
    }

    /// The canonical identity of a session's block ID.
    #[must_use]
    pub fn material_id(&self, mode: NetworkIdMode, runtime_id: u32) -> MaterialId {
        match mode {
            NetworkIdMode::Hashed => MaterialId::from_network_hash(runtime_id),
            NetworkIdMode::Sequential => self
                .identities
                .get(&runtime_id)
                .copied()
                .unwrap_or(MaterialId::UNKNOWN),
        }
    }

    /// Average sRGB of a stored block's top tinted by `tints`, if these assets name it.
    #[must_use]
    pub fn surface(
        &self,
        material: MaterialId,
        tints: Option<&LinearBiomeTints>,
    ) -> Option<[f32; 3]> {
        Some(self.tinted(*self.tops.get(&material)?, tints))
    }

    /// Mean texture alpha of a stored block's top, if these assets name it.
    #[must_use]
    pub fn opacity(&self, material: MaterialId) -> Option<f32> {
        let top = *self.tops.get(&material)?;
        Some(
            self.materials
                .get(top as usize)
                .map_or(1.0, |colour| colour.opacity),
        )
    }

    /// The pack material seen on top of `block`.
    #[must_use]
    pub fn top_material(&self, block: ResolvedBlock) -> u32 {
        let variant = block.variant();
        if variant & (BLOCK_VISUAL_VARIANT_SEASONAL_LEAF | BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF)
            != 0
        {
            // A surface leaf has open sky above it, so seasonal ones take their exposed
            // material, as the terrain mesher picks for sky-exposed leaves.
            let exposed = if variant & BLOCK_VISUAL_VARIANT_SEASONAL_LEAF != 0 {
                SEASONAL_LEAF_EXPOSED_OFFSET
            } else {
                0
            };
            return (variant & BLOCK_VISUAL_VARIANT_MATERIAL_MASK) + BlockFace::Up as u32 + exposed;
        }
        let top = block.face(BlockFace::Up).material_id();
        if block.kind() == VisualKind::Model && variant & BLOCK_VISUAL_VARIANT_TOP_SNOW == 0 {
            block
                .model_template()
                .and_then(|template| self.model_top_material(template))
                .unwrap_or(top)
        } else {
            top
        }
    }

    /// True when the model's raised horizontal faces cover at least half a block from above,
    /// as slabs, stairs and snow layers do and torches, fences and flower pots do not.
    #[must_use]
    pub fn model_covers_top(&self, template: u32) -> bool {
        self.model_tops
            .get(template as usize)
            .is_some_and(|top| top.covers)
    }

    /// The material covering most of the model's top, which can differ from its sides.
    #[must_use]
    pub fn model_top_material(&self, template: u32) -> Option<u32> {
        self.model_tops.get(template as usize)?.material
    }

    /// Average sRGB of `material` tinted by `tints`, in 0..=1; unknown materials are grey.
    #[must_use]
    pub fn tinted(&self, material: u32, tints: Option<&LinearBiomeTints>) -> [f32; 3] {
        let Some(colour) = self.materials.get(material as usize) else {
            return crate::config::UNKNOWN_SURFACE_RGB.map(|value| f32::from(value) / 255.0);
        };
        let Some(tint) = tints.and_then(|tints| tint_for(colour.flags, tints)) else {
            return colour.rgb;
        };
        std::array::from_fn(|channel| colour.rgb[channel] * linear_to_srgb(tint[channel]))
    }

    /// True when `material` is tinted as water.
    #[must_use]
    pub fn is_water(&self, material: u32) -> bool {
        self.materials.get(material as usize).is_some_and(|colour| {
            colour.flags & MATERIAL_FLAG_TINT_MASK == MATERIAL_FLAG_WATER_TINT
        })
    }

    /// True when `material` blends over what is behind it, as ice and stained glass do.
    #[must_use]
    pub fn is_translucent(&self, material: u32) -> bool {
        self.materials
            .get(material as usize)
            .is_some_and(|colour| colour.flags & MATERIAL_FLAG_ALPHA_BLEND != 0)
    }
}

/// Full block faces in 1/256-block squared units.
const BLOCK_AREA: f32 = 256.0 * 256.0;

/// Face field value of a quad facing down; see [`assets::MODEL_QUAD_FLAG_FACE_MASK`].
const FACE_DOWN: u32 = 1;

/// How a model reads from above: whether its raised flat faces not facing down cover at least
/// half a block, and the material covering the most of them.
fn model_top(assets: &RuntimeAssets, first: u32) -> ModelTop {
    let Some(parts) = assets::model_template_parts(assets.model_templates(), first) else {
        return ModelTop::default();
    };
    let quads = assets.model_quads();
    let mut areas: Vec<(u32, f32)> = Vec::new();
    for quad in parts.iter().flat_map(|part| {
        let start = part.quad_start as usize;
        quads
            .get(start..start + part.quad_count as usize)
            .unwrap_or(&[])
    }) {
        let y = quad.positions[0][1];
        if y <= 0
            || quad.flags & assets::MODEL_QUAD_FLAG_FACE_MASK == FACE_DOWN
            || quad.positions.iter().any(|corner| corner[1] != y)
        {
            continue;
        }
        let p = quad.positions.map(|[x, _, z]| (f32::from(x), f32::from(z)));
        let twice: f32 = (0..4)
            .map(|i| {
                let (a, b) = (p[i], p[(i + 1) % 4]);
                a.0 * b.1 - b.0 * a.1
            })
            .sum();
        match areas
            .iter_mut()
            .find(|(material, _)| *material == quad.material)
        {
            Some((_, area)) => *area += twice.abs() / 2.0,
            None => areas.push((quad.material, twice.abs() / 2.0)),
        }
    }
    let area: f32 = areas.iter().map(|(_, area)| area).sum();
    ModelTop {
        covers: area >= BLOCK_AREA / 2.0,
        material: areas
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(material, _)| *material)
            .filter(|material| *material != assets::DIAGNOSTIC_MATERIAL),
    }
}

/// The biome colour the terrain shader multiplies into a material with these flags, seasonal
/// foliage included.
fn tint_for(flags: u32, tints: &LinearBiomeTints) -> Option<[f32; 4]> {
    match flags & MATERIAL_FLAG_TINT_MASK {
        MATERIAL_FLAG_GRASS_TINT => Some(tints.grass),
        MATERIAL_FLAG_WATER_TINT => Some(tints.water),
        MATERIAL_FLAG_FOLIAGE_TINT
            if flags & MATERIAL_FLAG_SEASONAL_FOLIAGE != 0
                && tints.flags & BIOME_TINT_FLAG_SEASONAL_FOLIAGE != 0 =>
        {
            let index =
                seasonal_foliage_palette_index(flags, flags & MATERIAL_FLAG_EXPOSED_FOLIAGE != 0);
            Some(tints.seasonal_foliage[index.min(SEASONAL_FOLIAGE_COUNT - 1)])
        }
        MATERIAL_FLAG_FOLIAGE_TINT => Some(match flags & MATERIAL_FLAG_FOLIAGE_CLASS_MASK {
            MATERIAL_FLAG_BIRCH_FOLIAGE => tints.birch,
            MATERIAL_FLAG_EVERGREEN_FOLIAGE => tints.evergreen,
            MATERIAL_FLAG_DRY_FOLIAGE => tints.dry_foliage,
            _ => tints.foliage,
        }),
        _ => None,
    }
}

fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        12.92 * value
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// Alpha-weighted mean of one layer's base mip, in sRGB 0..=1, and its mean alpha.
fn layer_average(assets: &RuntimeAssets, page: u32, layer: u32) -> ([f32; 3], f32) {
    let grey = (
        crate::config::UNKNOWN_SURFACE_RGB.map(|value| f32::from(value) / 255.0),
        1.0,
    );
    let Some(mip) = assets
        .texture_pages()
        .get(page as usize)
        .and_then(|page| page.texture.mips.first())
    else {
        return grey;
    };
    let layer_bytes = (mip.size as usize).pow(2) * 4;
    let start = layer as usize * layer_bytes;
    let Some(texels) = mip.rgba8.get(start..start + layer_bytes) else {
        return grey;
    };
    let mut sum = [0_u64; 3];
    let mut weight = 0_u64;
    for texel in texels.as_chunks::<4>().0 {
        let alpha = u64::from(texel[3]);
        for channel in 0..3 {
            sum[channel] += u64::from(texel[channel]) * alpha;
        }
        weight += alpha;
    }
    if weight == 0 {
        return grey;
    }
    (
        sum.map(|channel| channel as f32 / (weight as f32 * 255.0)),
        weight as f32 / (layer_bytes as f32 / 4.0 * 255.0),
    )
}
