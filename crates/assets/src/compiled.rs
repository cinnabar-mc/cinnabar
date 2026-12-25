pub mod block_destroy;

use crate::{
    Animation, BlockFlags, CompiledBiomeAssets, ContributorRole, LightProperties, ModelQuad,
    ModelTemplate, NO_ANIMATION, NO_MODEL_TEMPLATE, TexturePage, TextureRef, VisualKind,
    VisualSupport, provenance::BlobProvenance,
};

/// Bedrock block-face order, matching the packed renderer's face discriminants.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockFace {
    West = 0,
    East = 1,
    Down = 2,
    Up = 3,
    North = 4,
    South = 5,
}

impl BlockFace {
    pub const ALL: [Self; 6] = [
        Self::West,
        Self::East,
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
    ];

    /// Faces in the native facing order (down, up, north, south, west, east) that
    /// `facing_direction` state values index.
    pub const FACING_ORDER: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];

    /// This face's index in [`Self::FACING_ORDER`].
    #[must_use]
    pub const fn facing_index(self) -> usize {
        match self {
            Self::Down => 0,
            Self::Up => 1,
            Self::North => 2,
            Self::South => 3,
            Self::West => 4,
            Self::East => 5,
        }
    }

    /// Encodes this face for the model carrier's face flag field.
    #[must_use]
    pub const fn model_quad_face_id(self) -> u32 {
        match self {
            Self::Down => 1,
            Self::Up => 2,
            Self::West => 3,
            Self::East => 4,
            Self::North => 5,
            Self::South => 6,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::West | Self::East | Self::North | Self::South)
    }
}

pub const DIAGNOSTIC_MATERIAL: u32 = 0;
/// Layer capacity of a texture reference. Runtime pages also check the device limit.
pub const MAX_TEXTURE_LAYERS: usize = 8_192;
/// Offline page budget for carriers on every platform.
///
/// Common Android GPUs such as Mali-G52 report `max_texture_array_layers = 1024`, so
/// larger pages are rejected at upload there.
pub const MAX_CARRIER_TEXTURE_LAYERS: usize = 1_024;
/// Compiled carriers carry the base page plus at most one vanilla page.
pub const MAX_CARRIER_TEXTURE_PAGES: usize = 2;
/// Layer bits shared by carrier references and GPU shader encoders.
pub const TEXTURE_LAYER_MASK: u32 = MAX_TEXTURE_LAYERS as u32 - 1;
pub const MAX_MATERIALS: usize = 65_536;
/// The value within `MATERIAL_FLAG_UV_ROTATION_MASK` that turns a face's UVs by a quarter turn.
pub const MATERIAL_FLAG_ROTATE_UV: u32 = 1 << 0;
pub const MATERIAL_FLAG_UV_MASK: u32 = 0x0000_000f;
/// The value within `MATERIAL_FLAG_UV_MASK` that turns a face's UVs by 180 degrees.
pub const MATERIAL_FLAG_UV_ROTATE_180: u32 = 2;
/// The value within `MATERIAL_FLAG_UV_MASK` that turns a face's UVs by three quarter turns.
pub const MATERIAL_FLAG_UV_ROTATE_270: u32 = 3;
/// The rotation code within `MATERIAL_FLAG_UV_MASK`; the remaining bits reflect U and V.
pub const MATERIAL_FLAG_UV_ROTATION_MASK: u32 = 0x0000_0003;
/// Reflects both UV axes, keeping a half-turn independent of positional rotation.
pub const MATERIAL_FLAG_UV_INVERT: u32 = MATERIAL_FLAG_UV_MASK & !MATERIAL_FLAG_UV_ROTATION_MASK;
pub const MATERIAL_FLAG_TINT_MASK: u32 = 0x0000_0030;
pub const MATERIAL_FLAG_GRASS_TINT: u32 = 1 << 4;
pub const MATERIAL_FLAG_FOLIAGE_TINT: u32 = 1 << 5;
pub const MATERIAL_FLAG_WATER_TINT: u32 = MATERIAL_FLAG_GRASS_TINT | MATERIAL_FLAG_FOLIAGE_TINT;
pub const MATERIAL_FLAG_OVERLAY_MASK: u32 = 1 << 6;
pub const MATERIAL_FLAG_ALPHA_BLEND: u32 = 1 << 7;
pub const MATERIAL_FLAG_ALPHA_CUTOUT: u32 = 1 << 8;
pub const MATERIAL_FLAG_FOLIAGE_CLASS_MASK: u32 = 0x0000_0600;
pub const MATERIAL_FLAG_BIRCH_FOLIAGE: u32 = 1 << 9;
pub const MATERIAL_FLAG_EVERGREEN_FOLIAGE: u32 = 1 << 10;
pub const MATERIAL_FLAG_DRY_FOLIAGE: u32 = MATERIAL_FLAG_FOLIAGE_CLASS_MASK;
/// Selects the opaque, depth-writing liquid pipeline used by lava.
pub const MATERIAL_FLAG_LIQUID_DEPTH_WRITE: u32 = 1 << 11;
/// World-only seasonal leaf palette selector; carried leaves keep their ordinary tint.
pub const MATERIAL_FLAG_SEASONAL_FOLIAGE: u32 = 1 << 12;
/// Selects the exposed half of the native seasonal palette.
pub const MATERIAL_FLAG_EXPOSED_FOLIAGE: u32 = 1 << 13;
/// World cutout leaf faces are visible from either side of their shared plane.
pub const MATERIAL_FLAG_TWO_SIDED: u32 = 1 << 14;
/// World leaf RGB follows native UNORM material, lighting and fog composition.
pub const MATERIAL_FLAG_NATIVE_LEAF_COLOUR: u32 = 1 << 15;
/// Applies the pack-authored positional quarter-turn to this world cube face.
pub const MATERIAL_FLAG_ISOTROPIC: u32 = 1 << 16;
/// Omits ambient occlusion while preserving solved block and sky light.
pub const MATERIAL_FLAG_DISABLE_AO: u32 = 1 << 25;
/// Omits the directional face coefficient while preserving the lightmap.
pub const MATERIAL_FLAG_DISABLE_FACE_DIMMING: u32 = 1 << 26;
/// Shades each face by its true normal, and light emitters no differently, as vanilla draws
/// blocks whose model or material comes from their components.
pub const MATERIAL_FLAG_NORMAL_DIMMING: u32 = 1 << 22;
/// Selects the fixed, non-biome colour of ordinary cauldron water.
pub const MATERIAL_FLAG_CAULDRON_WATER: u32 = 1 << 27;
/// Packed vertex colour used by ordinary cauldron water, including its translucency.
pub const CAULDRON_WATER_COLOUR: [u8; 4] = [52, 81, 89, 191];
/// Unassigned flag bits; valid materials leave them clear.
pub const MATERIAL_FLAGS_RESERVED: u32 =
    0xff << 17 & !crate::redstone_wire::SIGNAL_MASK & !MATERIAL_FLAG_NORMAL_DIMMING;
/// Pack-authored leaf metadata carried in the flags word.
pub const MATERIAL_LEAF_METADATA_MASK: u32 = MATERIAL_FLAG_ISOTROPIC;
/// The AO exponent of a material that names none, as vanilla terrain draws.
pub const DEFAULT_AO_EXPONENT: f32 = 1.0;

/// Coverage flags one block render method selects: blend, cutout, or neither for opaque layers.
/// Two-sidedness depends on the caller's geometry; see [`protocol_ids::BlockRenderMethod::two_sided`].
#[must_use]
pub const fn block_render_method_flags(method: protocol_ids::BlockRenderMethod) -> u32 {
    if method.blends() {
        MATERIAL_FLAG_ALPHA_BLEND
    } else if method.alpha_tests() {
        MATERIAL_FLAG_ALPHA_CUTOUT
    } else {
        0
    }
}

/// The block render method closest to drawing `raster` with or without an alpha test, and
/// whether it draws it exactly. Block passes draw opaque, cutout or alpha-blended faces, one- or
/// two-sided, with the default depth test and every channel written; blended faces are always
/// two-sided.
#[must_use]
pub fn block_render_method_for(
    raster: &render_api::render_state::RenderState,
    alpha_test: bool,
) -> (protocol_ids::BlockRenderMethod, bool) {
    use protocol_ids::BlockRenderMethod as Method;
    use render_api::render_state::{BlendState, CompareFunction, CullMode};
    let two_sided = raster.cull == CullMode::None;
    let method = match (raster.blend.is_some(), alpha_test, two_sided) {
        (true, _, _) => Method::Blend,
        (false, true, true) => Method::AlphaTest,
        (false, true, false) => Method::AlphaTestSingleSided,
        (false, false, true) => Method::DoubleSided,
        (false, false, false) => Method::Opaque,
    };
    let exact = method.two_sided() == two_sided
        && raster.cull != CullMode::Front
        && raster.blend.is_none_or(|blend| blend == BlendState::ALPHA)
        && matches!(
            raster.depth.compare,
            Some(CompareFunction::Less | CompareFunction::LessEqual)
        )
        && (raster.depth.write || method.blends())
        && raster.stencil.is_none()
        && raster.write_color
        && raster.write_alpha
        && !raster.alpha_to_coverage;
    (method, exact)
}

pub const MATERIAL_FLAGS_MASK: u32 = MATERIAL_FLAG_UV_MASK
    | MATERIAL_FLAG_TINT_MASK
    | MATERIAL_FLAG_OVERLAY_MASK
    | MATERIAL_FLAG_ALPHA_BLEND
    | MATERIAL_FLAG_ALPHA_CUTOUT
    | MATERIAL_FLAG_FOLIAGE_CLASS_MASK
    | MATERIAL_FLAG_LIQUID_DEPTH_WRITE
    | MATERIAL_FLAG_SEASONAL_FOLIAGE
    | MATERIAL_FLAG_EXPOSED_FOLIAGE
    | MATERIAL_FLAG_TWO_SIDED
    | MATERIAL_FLAG_NATIVE_LEAF_COLOUR
    | MATERIAL_LEAF_METADATA_MASK
    | MATERIAL_FLAG_DISABLE_AO
    | MATERIAL_FLAG_DISABLE_FACE_DIMMING
    | MATERIAL_FLAG_NORMAL_DIMMING
    | MATERIAL_FLAG_CAULDRON_WATER
    | crate::stem::MATERIAL_FLAG
    | crate::stem::GROWTH_MASK
    | crate::redstone_wire::SIGNAL_MASK;

// Every flag bit is assigned or reserved, so validity depends only on the rules below.
const _: () = assert!(MATERIAL_FLAGS_MASK | MATERIAL_FLAGS_RESERVED == u32::MAX);
const _: () = assert!(MATERIAL_FLAGS_MASK & MATERIAL_FLAGS_RESERVED == 0);

/// Whether `flags` is a combination the carrier, overlay and shaders accept.
pub const fn material_flags_are_valid(flags: u32) -> bool {
    flags & MATERIAL_FLAGS_RESERVED == 0
        && (flags & crate::stem::GROWTH_MASK == 0 || flags & crate::stem::MATERIAL_FLAG != 0)
        && (flags & crate::redstone_wire::SIGNAL_MASK == 0
            || flags & crate::stem::MATERIAL_FLAG != 0)
        && (flags & crate::stem::MATERIAL_FLAG == 0
            || (flags
                & (MATERIAL_FLAG_TINT_MASK
                    | MATERIAL_LEAF_METADATA_MASK
                    | MATERIAL_FLAG_NATIVE_LEAF_COLOUR
                    | MATERIAL_FLAG_CAULDRON_WATER)
                == 0
                && match crate::redstone_wire::encoded_signal(flags) {
                    Some(signal) => {
                        signal <= crate::redstone_wire::MAX_SIGNAL
                            && flags & crate::stem::GROWTH_MASK == 0
                    }
                    None => true,
                }))
        && (flags & MATERIAL_FLAG_CAULDRON_WATER == 0
            || (flags & MATERIAL_FLAG_ALPHA_BLEND != 0 && flags & MATERIAL_FLAG_TINT_MASK == 0))
        && (flags & MATERIAL_FLAG_TWO_SIDED == 0 || flags & MATERIAL_FLAG_ALPHA_CUTOUT != 0)
        && (flags & MATERIAL_FLAG_NATIVE_LEAF_COLOUR == 0 || flags & MATERIAL_FLAG_ALPHA_BLEND == 0)
        && flags & (MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_ALPHA_CUTOUT)
            != MATERIAL_FLAG_ALPHA_BLEND | MATERIAL_FLAG_ALPHA_CUTOUT
        && (flags & MATERIAL_FLAG_FOLIAGE_CLASS_MASK == 0
            || flags & MATERIAL_FLAG_TINT_MASK == MATERIAL_FLAG_FOLIAGE_TINT)
        && (flags & MATERIAL_FLAG_SEASONAL_FOLIAGE == 0
            || (flags & MATERIAL_FLAG_TINT_MASK == MATERIAL_FLAG_FOLIAGE_TINT
                && flags & MATERIAL_FLAG_FOLIAGE_CLASS_MASK != MATERIAL_FLAG_DRY_FOLIAGE))
        && (flags & MATERIAL_FLAG_EXPOSED_FOLIAGE == 0
            || flags & MATERIAL_FLAG_SEASONAL_FOLIAGE != 0)
        && (flags & MATERIAL_FLAG_LIQUID_DEPTH_WRITE == 0
            || flags
                & (MATERIAL_FLAG_ALPHA_BLEND
                    | MATERIAL_FLAG_ALPHA_CUTOUT
                    | MATERIAL_FLAG_TINT_MASK)
                == 0)
}

/// One immutable GPU material-table entry.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Material {
    pub texture: TextureRef,
    pub flags: u32,
    pub animation: u32,
    /// Contiguous weighted materials selected after the block state and face.
    pub variation_start: u32,
    pub variation_count: u32,
    /// Normalized f32 weight bits; zero for ordinary materials.
    pub variation_weight: u32,
    /// Raw [`TextureRef`] of a Cinnabar glow mask, added after lighting; [`NO_MASK`] for none.
    pub glow_mask: u32,
    /// Raw [`TextureRef`] of a Cinnabar emissive mask, drawn unlit; [`NO_MASK`] for none.
    pub emissive_mask: u32,
    /// f32 bits of the strength scaling both masks.
    pub mask_strength: u32,
    /// f32 bits of the exponent raising this material's ambient occlusion; any finite value, as
    /// Bedrock carries the authored float unchanged. [`DEFAULT_AO_EXPONENT`] draws vanilla AO.
    pub ao_exponent: u32,
}

/// A material texture-reference slot that names no mask.
pub const NO_MASK: u32 = u32::MAX;

impl Material {
    /// Returns an ordinary diagnostic material with no positional alternatives.
    pub const fn unvaried() -> Self {
        Self {
            texture: TextureRef::DIAGNOSTIC,
            flags: 0,
            animation: NO_ANIMATION,
            variation_start: 0,
            variation_count: 0,
            variation_weight: 0,
            glow_mask: NO_MASK,
            emissive_mask: NO_MASK,
            mask_strength: 0,
            ao_exponent: DEFAULT_AO_EXPONENT.to_bits(),
        }
    }
}

const _: () = assert!(std::mem::size_of::<Material>() == 40);

/// Native's wrapping position mix that picks a cell's weighted texture alternative; the
/// terrain shaders' `material_position_random` computes the same value on the GPU.
#[must_use]
pub const fn material_position_random(position: [i32; 3]) -> u32 {
    let [x, y, z] = [position[0] as u32, position[1] as u32, position[2] as u32];
    let hash = z.wrapping_mul(0x06eb_fff5) ^ x.wrapping_mul(0x002f_c20f) ^ y;
    hash.wrapping_mul(0x0285_b825)
        .wrapping_add(11)
        .wrapping_mul(hash)
}

/// The weighted alternative material `id` draws at `position`, or `id` itself when it has
/// none, exactly as the terrain shaders' `positional_material_id` selects it.
#[must_use]
pub fn positional_material_id(materials: &[Material], id: u32, position: [i32; 3]) -> u32 {
    let Some(base) = materials.get(id as usize) else {
        return id;
    };
    match base.variation_count {
        0 => id,
        1 => base.variation_start,
        count => {
            let mut sample = (material_position_random(position) >> 16) as f32 / 65535.0;
            for index in 0..count {
                let candidate = base.variation_start + index;
                let weight = materials
                    .get(candidate as usize)
                    .map_or(0.0, |material| f32::from_bits(material.variation_weight));
                if sample <= weight || index + 1 == count {
                    return candidate;
                }
                sample -= weight;
            }
            id
        }
    }
}

/// Per-face material IDs and registry facts for one sequential block ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BlockVisual {
    pub faces: [u32; 6],
    pub flags: BlockFlags,
    /// Resolved solid/liquid material facts, independent of visual support.
    pub native_material: crate::native_material::NativeMaterialFacts,
    pub kind: VisualKind,
    pub support: VisualSupport,
    pub contributor_role: ContributorRole,
    pub model_template: u32,
    pub animation: u32,
    pub variant: u32,
    pub destroy: block_destroy::BlockDestroyFacts,
}

impl BlockVisual {
    #[must_use]
    pub fn diagnostic(flags: BlockFlags, contributor_role: ContributorRole) -> Self {
        Self {
            native_material: crate::native_material::NativeMaterialFacts::Unresolved,
            faces: [DIAGNOSTIC_MATERIAL; 6],
            flags,
            kind: VisualKind::Diagnostic,
            support: VisualSupport::Diagnostic,
            contributor_role,
            model_template: NO_MODEL_TEMPLATE,
            animation: NO_ANIMATION,
            variant: 0,
            destroy: block_destroy::BlockDestroyFacts::Unresolved,
        }
    }
}

pub(crate) fn visual_semantics_are_valid(
    kind: VisualKind,
    support: VisualSupport,
    flags: BlockFlags,
    role: ContributorRole,
) -> bool {
    if flags.contains(BlockFlags::OCCLUDES_FULL_FACE)
        && !flags.contains(BlockFlags::CUBE_GEOMETRY)
        && !matches!(kind, VisualKind::Model)
    {
        return false;
    }
    if matches!(kind, VisualKind::Diagnostic) != matches!(support, VisualSupport::Diagnostic) {
        return false;
    }
    match kind {
        VisualKind::Diagnostic => true,
        VisualKind::Cube => {
            matches!(role, ContributorRole::Primary) && flags.contains(BlockFlags::CUBE_GEOMETRY)
        }
        VisualKind::Cross | VisualKind::Model => {
            matches!(role, ContributorRole::Primary)
                && !flags.intersects(BlockFlags::AIR | BlockFlags::CUBE_GEOMETRY)
        }
        VisualKind::Liquid => {
            matches!(role, ContributorRole::LiquidAdditional)
                && !flags.intersects(BlockFlags::AIR | BlockFlags::CUBE_GEOMETRY)
        }
        VisualKind::Invisible => {
            !matches!(role, ContributorRole::LiquidAdditional)
                && !flags.contains(BlockFlags::CUBE_GEOMETRY)
                && (matches!(role, ContributorRole::Air) == flags.contains(BlockFlags::AIR))
        }
    }
}

/// Deterministic compiler output ready for checked blob serialization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompiledAssets {
    pub visuals: Box<[BlockVisual]>,
    pub light_properties: Box<[LightProperties]>,
    pub hashed: Box<[(u32, u32)]>,
    pub materials: Box<[Material]>,
    pub model_templates: Box<[ModelTemplate]>,
    pub model_quads: Box<[ModelQuad]>,
    pub animations: Box<[Animation]>,
    pub animation_frames: Box<[TextureRef]>,
    pub texture_pages: Box<[TexturePage]>,
    pub biomes: CompiledBiomeAssets,
    /// Exact source identities bound into the blob header. Encode rejects
    /// incomplete identity, so serialized output always names its inputs.
    pub provenance: BlobProvenance,
}

#[cfg(test)]
#[path = "compiled/tests.rs"]
mod tests;

#[cfg(test)]
mod block_render_method_tests {
    use protocol_ids::BlockRenderMethod as Method;
    use render_api::render_state::{
        BlendComponent, BlendFactor, BlendOperation, BlendState, CompareFunction, CullMode,
        RenderState,
    };

    use super::block_render_method_for;

    #[test]
    fn rasters_lower_to_the_closest_block_render_method() {
        let raster = |cull, blend| RenderState {
            cull,
            blend,
            ..Default::default()
        };
        for (state, alpha_test, expected) in [
            (raster(CullMode::Back, None), false, (Method::Opaque, true)),
            (
                raster(CullMode::None, None),
                false,
                (Method::DoubleSided, true),
            ),
            (
                raster(CullMode::None, None),
                true,
                (Method::AlphaTest, true),
            ),
            (
                raster(CullMode::Back, None),
                true,
                (Method::AlphaTestSingleSided, true),
            ),
            (
                raster(CullMode::None, Some(BlendState::ALPHA)),
                false,
                (Method::Blend, true),
            ),
            // Blended faces are always two-sided, and additive blending has no block pass.
            (
                raster(CullMode::Back, Some(BlendState::ALPHA)),
                false,
                (Method::Blend, false),
            ),
            (
                raster(CullMode::Front, None),
                false,
                (Method::Opaque, false),
            ),
        ] {
            assert_eq!(
                block_render_method_for(&state, alpha_test),
                expected,
                "{state:?}"
            );
        }
        let additive = BlendComponent {
            source: BlendFactor::One,
            destination: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let glow = raster(
            CullMode::None,
            Some(BlendState {
                color: additive,
                alpha: additive,
            }),
        );
        assert_eq!(
            block_render_method_for(&glow, false),
            (Method::Blend, false)
        );
        let mut through = raster(CullMode::Back, None);
        through.depth.compare = Some(CompareFunction::Always);
        assert_eq!(
            block_render_method_for(&through, false),
            (Method::Opaque, false)
        );
    }
}
