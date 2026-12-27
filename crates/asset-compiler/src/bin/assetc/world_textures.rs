//! Completeness guards for direct compilation of the pinned world carrier.

use std::{collections::BTreeSet, path::Path};

use assets::{
    CompiledAssets, DIAGNOSTIC_MATERIAL, RegistryRecord, VisualKind,
    facts::pack::{PINNED_BEHAVIOR_CUBES, PINNED_BEHAVIOR_NON_CUBES},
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
        .map(|&id| compiled.materials[id as usize].texture)
        .collect::<BTreeSet<_>>();
    let is_fallback = |id| {
        id == DIAGNOSTIC_MATERIAL
            || missing_textures.contains(&compiled.materials[id as usize].texture)
    };

    for (name, kind) in PINNED_BEHAVIOR_CUBES
        .map(|name| (name, VisualKind::Cube))
        .into_iter()
        .chain(PINNED_BEHAVIOR_NON_CUBES)
    {
        let mut states = records
            .iter()
            .filter(|record| record.name.as_ref() == name)
            .peekable();
        if states.peek().is_none() {
            return Err(format!("pinned vanilla registry is missing {name}"));
        }
        for record in states {
            let visual = &compiled.visuals[record.sequential_id as usize];
            let textured = visual.kind == kind
                && if kind == VisualKind::Cube {
                    !visual.faces.into_iter().any(is_fallback)
                } else {
                    compiled
                        .model_templates
                        .get(visual.model_template as usize)
                        .is_some_and(|template| {
                            let quads = &compiled.model_quads[template.quad_start as usize
                                ..(template.quad_start + template.quad_count) as usize];
                            !quads.is_empty()
                                && !quads.iter().any(|quad| is_fallback(quad.material))
                        })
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
