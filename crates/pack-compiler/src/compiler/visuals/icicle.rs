//! Icicles draw a thin top shell and crossed planes when attached, or only the crossed planes.

use super::context::{
    ModelStorage, RuleInputs, diagnostic_visual, push_model_template, set_model_visual,
};
use super::dispatcher::CompileRuleResult;
use assets::facts::pack::{PackBlock as B, PackTexture as T};
use assets::facts::{BlockProperty, PropertyDomain};
use pack_compile_input::pack::MISSING_TILE_TEXTURE_KEY;
use {super::super::*, assets::BlockFace};

/// Crossed art in the thickness property's domain order: tip, frustum, middle, base and merge.
const CROSS_TEXTURES: [T; 5] = [
    T::IcicleTip,
    T::IcicleFrustum,
    T::IcicleMiddle,
    T::IcicleBase,
    T::IcicleTipMerge,
];

const FULL: i16 = 256;
const UV_FULL: u16 = 4096;
/// Quantized 0.1-pixel shell walls and the 15-pixel top shell.
const WALL: i16 = 2;
const TOP_BASE: i16 = 240;
/// Quantized endpoints of the crossed planes after the authored 45-degree turn.
const CROSS_LOW: i16 = 13;
const CROSS_HIGH: i16 = 243;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::compiler) struct TemplateKey {
    materials: [u32; 3],
    attached: bool,
    hanging: bool,
}

/// Reads the cross thickness index, shell attachment and direction from the canonical state.
fn state(record: &RegistryRecord) -> Option<(usize, bool, bool)> {
    let PropertyDomain::String(thicknesses) = BlockProperty::DripstoneThickness.domain() else {
        return None;
    };
    let thickness = canonical_state_str(
        &record.canonical_state,
        BlockProperty::DripstoneThickness.name(),
    )?;
    let index = thicknesses
        .iter()
        .position(|value| *value == thickness.as_ref())?;
    let attached =
        canonical_state_u32(&record.canonical_state, BlockProperty::AttachedBit.name())? != 0;
    let hanging = canonical_state_u32(&record.canonical_state, BlockProperty::Hanging.name())? != 0;
    Some((index, attached, hanging))
}

/// Whether the record is an icicle, whose exact rule replaces the crossed provisional envelope.
pub(in crate::compiler) fn is_record(record: &RegistryRecord) -> bool {
    record.name.as_ref() == B::Icicle.identifier()
}

/// Resolves one terrain key to an alpha-cutout descriptor, using the missing tile when absent.
fn descriptor(pack: &PackSources, key: &str) -> Option<(Descriptor, Box<str>)> {
    let (texture_key, path, state_variant) = match pack.terrain.get_clamped_untinted_variant(key, 0)
    {
        Some((path, state_variant)) => (key, path, state_variant),
        None => {
            let (path, state_variant) = pack
                .terrain
                .get_clamped_untinted_variant(MISSING_TILE_TEXTURE_KEY, 0)?;
            (MISSING_TILE_TEXTURE_KEY, path, state_variant)
        }
    };
    Some((
        Descriptor {
            path: path.into(),
            texture_key: texture_key.into(),
            flags: MATERIAL_FLAG_ALPHA_CUTOUT,
            state_variant,
            flipbook_selector: None,
        },
        texture_key.into(),
    ))
}

/// Resolves the top, side and five thickness arts an icicle can draw.
pub(in crate::compiler) fn material_descriptors(
    pack: &PackSources,
) -> Option<Vec<(Descriptor, Box<str>)>> {
    [T::IcicleTop, T::IcicleSide]
        .into_iter()
        .chain(CROSS_TEXTURES)
        .map(|texture| descriptor(pack, texture.key()))
        .collect()
}

/// Builds a single-sided shell face, optionally advertising its outer cull face.
fn shell_face(
    material: u32,
    positions: [[i16; 3]; 4],
    uvs: [[u16; 2]; 4],
    face: BlockFace,
    cull: Option<BlockFace>,
) -> ModelQuad {
    let face_id = face.model_quad_face_id();
    let cull_id = cull.map_or(0, |face| face.model_quad_face_id() << 4);
    ModelQuad {
        positions,
        uvs,
        material,
        flags: face_id | cull_id,
    }
}

/// The ten shell faces of an attached icicle pointing down, before its state rotation.
fn shell_quads(top: u32, side: u32) -> [ModelQuad; 10] {
    use BlockFace::{Down, East, North, South, Up, West};
    [
        shell_face(
            top,
            [
                [0, FULL, 0],
                [0, FULL, FULL],
                [FULL, FULL, FULL],
                [FULL, FULL, 0],
            ],
            [[0, 0], [0, UV_FULL], [UV_FULL, UV_FULL], [UV_FULL, 0]],
            Up,
            Some(Up),
        ),
        shell_face(
            top,
            [
                [0, TOP_BASE, 0],
                [FULL, TOP_BASE, 0],
                [FULL, TOP_BASE, FULL],
                [0, TOP_BASE, FULL],
            ],
            [[0, 0], [UV_FULL, 0], [UV_FULL, UV_FULL], [0, UV_FULL]],
            Down,
            None,
        ),
        shell_face(
            side,
            [[0, 0, 0], [0, FULL, 0], [FULL, FULL, 0], [FULL, 0, 0]],
            [[UV_FULL, UV_FULL], [UV_FULL, 0], [0, 0], [0, UV_FULL]],
            North,
            Some(North),
        ),
        shell_face(
            side,
            [
                [0, 0, WALL],
                [FULL, 0, WALL],
                [FULL, FULL, WALL],
                [0, FULL, WALL],
            ],
            [[UV_FULL, UV_FULL], [0, UV_FULL], [0, 0], [UV_FULL, 0]],
            South,
            None,
        ),
        shell_face(
            side,
            [
                [0, 0, FULL - WALL],
                [0, FULL, FULL - WALL],
                [FULL, FULL, FULL - WALL],
                [FULL, 0, FULL - WALL],
            ],
            [[0, UV_FULL], [0, 0], [UV_FULL, 0], [UV_FULL, UV_FULL]],
            North,
            None,
        ),
        shell_face(
            side,
            [
                [0, 0, FULL],
                [FULL, 0, FULL],
                [FULL, FULL, FULL],
                [0, FULL, FULL],
            ],
            [[0, UV_FULL], [UV_FULL, UV_FULL], [UV_FULL, 0], [0, 0]],
            South,
            Some(South),
        ),
        shell_face(
            side,
            [[0, 0, 0], [0, 0, FULL], [0, FULL, FULL], [0, FULL, 0]],
            [[0, UV_FULL], [UV_FULL, UV_FULL], [UV_FULL, 0], [0, 0]],
            West,
            Some(West),
        ),
        shell_face(
            side,
            [
                [WALL, 0, 0],
                [WALL, FULL, 0],
                [WALL, FULL, FULL],
                [WALL, 0, FULL],
            ],
            [[0, UV_FULL], [0, 0], [UV_FULL, 0], [UV_FULL, UV_FULL]],
            East,
            None,
        ),
        shell_face(
            side,
            [
                [FULL - WALL, 0, 0],
                [FULL - WALL, 0, FULL],
                [FULL - WALL, FULL, FULL],
                [FULL - WALL, FULL, 0],
            ],
            [[UV_FULL, UV_FULL], [0, UV_FULL], [0, 0], [UV_FULL, 0]],
            West,
            None,
        ),
        shell_face(
            side,
            [
                [FULL, 0, 0],
                [FULL, FULL, 0],
                [FULL, FULL, FULL],
                [FULL, 0, FULL],
            ],
            [[UV_FULL, UV_FULL], [UV_FULL, 0], [0, 0], [0, UV_FULL]],
            East,
            Some(East),
        ),
    ]
}

/// The two crossed planes, each drawing both sides.
fn cross_quads(material: u32) -> [ModelQuad; 2] {
    let uvs = [[UV_FULL, UV_FULL], [UV_FULL, 0], [0, 0], [0, UV_FULL]];
    [
        ModelQuad {
            positions: [
                [CROSS_LOW, 0, CROSS_HIGH],
                [CROSS_LOW, FULL, CROSS_HIGH],
                [CROSS_HIGH, FULL, CROSS_LOW],
                [CROSS_HIGH, 0, CROSS_LOW],
            ],
            uvs,
            material,
            flags: MODEL_QUAD_FLAG_TWO_SIDED,
        },
        ModelQuad {
            positions: [
                [CROSS_LOW, 0, CROSS_LOW],
                [CROSS_LOW, FULL, CROSS_LOW],
                [CROSS_HIGH, FULL, CROSS_HIGH],
                [CROSS_HIGH, 0, CROSS_HIGH],
            ],
            uvs,
            material,
            flags: MODEL_QUAD_FLAG_TWO_SIDED,
        },
    ]
}

/// Rotates a quad's face and optional cull-face ids together with its positions.
fn rotate_face_ids(quad: &mut ModelQuad, map: impl Fn(u32) -> u32) {
    let face = map(quad.flags & MODEL_QUAD_FLAG_FACE_MASK);
    let cull = map((quad.flags >> 4) & MODEL_QUAD_FLAG_FACE_MASK);
    quad.flags = (quad.flags & !(MODEL_QUAD_FLAG_FACE_MASK | (MODEL_QUAD_FLAG_FACE_MASK << 4)))
        | face
        | (cull << 4);
}

/// Turns an icicle by the blockstate's 180-degree X rotation for an upward attachment.
fn turn_about_x(quad: &mut ModelQuad) {
    for position in &mut quad.positions {
        position[1] = FULL - position[1];
        position[2] = FULL - position[2];
    }
    rotate_face_ids(quad, |face| match face {
        1 => 2,
        2 => 1,
        5 => 6,
        6 => 5,
        face => face,
    });
}

/// Turns an unattached icicle by the blockstate's 180-degree Z rotation when pointing up.
fn turn_about_z(quad: &mut ModelQuad) {
    for position in &mut quad.positions {
        position[0] = FULL - position[0];
        position[1] = FULL - position[1];
    }
    rotate_face_ids(quad, |face| match face {
        1 => 2,
        2 => 1,
        3 => 4,
        4 => 3,
        face => face,
    });
}

/// Emits the state quads: crossed planes always, and the shell only when attached.
fn icicle_quads(attached: bool, hanging: bool, top: u32, side: u32, cross: u32) -> Vec<ModelQuad> {
    let mut quads = Vec::with_capacity(if attached { 12 } else { 2 });
    if attached {
        quads.extend(shell_quads(top, side));
    }
    quads.extend(cross_quads(cross));
    if !hanging {
        for quad in &mut quads {
            if attached {
                turn_about_x(quad);
            } else {
                turn_about_z(quad);
            }
        }
    }
    quads
}

/// Compiles an icicle from its shell and crossed art; packs without that art stay unmatched.
pub(in crate::compiler) fn compile_rule(
    record: &RegistryRecord,
    inputs: &RuleInputs<'_>,
    templates: &mut BTreeMap<TemplateKey, u32>,
    storage: &mut ModelStorage<'_>,
) -> Result<CompileRuleResult, AssetError> {
    if !is_record(record) {
        return Ok(CompileRuleResult::NoMatch);
    }
    let Some((thickness, attached, hanging)) = state(record) else {
        return Ok(CompileRuleResult::Reject);
    };
    let Some(descriptors) = material_descriptors(inputs.pack) else {
        return Ok(CompileRuleResult::NoMatch);
    };
    let Some(materials) = descriptors
        .iter()
        .map(|(descriptor, _)| inputs.material_by_descriptor.get(descriptor).copied())
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(CompileRuleResult::NoMatch);
    };
    let top = materials[0];
    let side = materials[1];
    let cross = materials[2 + thickness];
    let key = TemplateKey {
        materials: [top, side, cross],
        attached,
        hanging,
    };
    let template = if let Some(&template) = templates.get(&key) {
        template
    } else {
        let template = push_model_template(
            icicle_quads(attached, hanging, top, side, cross),
            // Unlike other spikes, icicles never slide around their column.
            0,
            storage.templates,
            storage.quads,
        )?;
        templates.insert(key, template);
        template
    };
    let mut visual = diagnostic_visual(record);
    set_model_visual(&mut visual, [side, side, top, top, side, side], template);
    Ok(CompileRuleResult::Compiled(visual))
}
