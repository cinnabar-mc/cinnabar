//! Completeness guards for direct compilation of the pinned world carrier.

use std::{collections::BTreeSet, path::Path};

use assets::{
    CompiledAssets, RegistryRecord, VisualKind,
    facts::{
        block::RESERVED_BLOCK_NAME,
        pack::{
            PINNED_BEHAVIOR_CUBES, PINNED_BEHAVIOR_NON_CUBES, cube_variant_materials,
            material_texture_refs, model_quads_are_textured, uses_invalid_texture,
        },
    },
    material_keys::MaterialKeys,
    vanilla_pack::BEHAVIOR_BLOCKS_DIR,
};
use pack_compile_input::pack::MISSING_TILE_TEXTURE_KEY;

/// Checks for block definitions before attempting to compile the pinned pack.
pub(super) fn require_behavior_blocks(pack_root: &Path) -> Result<(), String> {
    let blocks = pack_root.join(BEHAVIOR_BLOCKS_DIR);
    if !blocks.is_dir() {
        return Err(format!(
            "pinned vanilla source requires a block definition directory at {}; restore the complete pack with `make vanilla-assets`",
            blocks.display()
        ));
    }
    Ok(())
}

/// Checks all registry states and the materials those states actually draw.
pub(super) fn verify(
    compiled: &CompiledAssets,
    keys: &MaterialKeys,
    records: &[RegistryRecord],
) -> Result<(), String> {
    let missing_textures = keys
        .materials(MISSING_TILE_TEXTURE_KEY)
        .iter()
        .flat_map(|&id| {
            material_texture_refs(
                compiled.materials[id as usize],
                &compiled.animations,
                &compiled.animation_frames,
            )
        })
        .collect::<BTreeSet<_>>();
    if missing_textures.is_empty() {
        return Err(format!(
            "pinned vanilla compilation produced no missing_tile fallback texture for {RESERVED_BLOCK_NAME}"
        ));
    }

    for (name, kind) in std::iter::once((RESERVED_BLOCK_NAME, VisualKind::Cube))
        .chain(PINNED_BEHAVIOR_CUBES.map(|name| (name, VisualKind::Cube)))
        .chain(PINNED_BEHAVIOR_NON_CUBES)
    {
        let mut states = records
            .iter()
            .filter(|record| record.name.as_ref() == name)
            .peekable();
        if states.peek().is_none() {
            return Err(format!("pinned vanilla registry is missing {name}"));
        }
        let reserved = name == RESERVED_BLOCK_NAME;
        let rejects = |id| {
            uses_invalid_texture(
                &compiled.materials,
                &compiled.animations,
                &compiled.animation_frames,
                id,
                |texture| missing_textures.contains(&texture) != reserved,
            )
        };
        for record in states {
            let visual = &compiled.visuals[record.sequential_id as usize];
            let textured = visual.kind == kind
                && if kind == VisualKind::Cube {
                    !visual
                        .faces
                        .into_iter()
                        .chain(cube_variant_materials(visual.variant))
                        .any(rejects)
                } else {
                    model_quads_are_textured(
                        &compiled.model_templates,
                        &compiled.model_quads,
                        visual.model_template,
                        rejects,
                    )
                };
            if !textured {
                return Err(format!(
                    "pinned vanilla compilation produced a missing or fallback texture for {name} state {}",
                    record.canonical_state
                ));
            }
        }
    }
    Ok(())
}
