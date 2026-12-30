//! Face rebinding for plain cubes, fences and invisible terrain markers.

use crate::{AssetError, BlockFlags, BlockVisual, Material, VisualKind};

/// Replaces face materials without moving models or their material groups.
pub(super) fn apply(
    replacements: &[(u32, [Option<u32>; 6])],
    visuals: &mut [BlockVisual],
    templates: &[crate::ModelTemplate],
    materials: &[Material],
    material_range: std::ops::Range<u32>,
) -> Result<(), AssetError> {
    let local_materials = material_range.end - material_range.start;
    let mut seen = std::collections::HashSet::new();
    for &(id, replacement) in replacements {
        if !seen.insert(id)
            || replacement
                .iter()
                .flatten()
                .any(|&id| id >= local_materials)
        {
            return Err(invalid(
                "base face override is duplicated or references an invalid material",
            ));
        }
        let visual = visuals
            .get_mut(id as usize)
            .ok_or_else(|| invalid("base face override visual is out of bounds"))?;
        let marker = crate::TerrainMarker::from_variant(visual.kind, visual.variant).is_some();
        // The held and inventory fence shapes read the visual's face materials directly.
        let fence = visual.kind == VisualKind::Model
            && templates
                .get(visual.model_template as usize)
                .is_some_and(|template| {
                    matches!(
                        template.flags,
                        crate::MODEL_TEMPLATE_FLAG_FENCE_WOOD
                            | crate::MODEL_TEMPLATE_FLAG_FENCE_NETHER
                    )
                });
        if !marker
            && !fence
            && (visual.kind != VisualKind::Cube
                || visual.model_template != crate::NO_MODEL_TEMPLATE
                || visual.variant != 0
                || visual.flags.contains(BlockFlags::LEAF_MODEL)
                || visual
                    .faces
                    .iter()
                    .any(|&id| materials[id as usize].flags & crate::MATERIAL_FLAG_TINT_MASK != 0))
        {
            continue;
        }
        for (face, material) in replacement.iter().enumerate() {
            if let Some(material) = material {
                visual.faces[face] = material_range.start + material;
            }
        }
    }
    Ok(())
}

/// Names rejected bindings without exposing unchecked runtime references.
fn invalid(detail: &str) -> AssetError {
    AssetError::InvalidCompiledAssets {
        detail: detail.into(),
    }
}

/// Moves models whose sheet a pack replaced to their whole-sheet templates. Replacement art is one
/// overlay layer at its own resolution, while the sheet-tile layers still hold the base art.
pub(super) fn rebind_replaced_sheets(
    base: &super::RuntimeAssets,
    visuals: &mut [BlockVisual],
    materials: &[Material],
) {
    for visual in visuals {
        let tiled = base
            .model_templates
            .get(visual.model_template as usize)
            .is_some_and(|template| template.flags & crate::MODEL_TEMPLATE_FLAG_SHEET_TILES != 0);
        if tiled
            && visual
                .faces
                .iter()
                .any(|&face| base.materials.get(face as usize) != materials.get(face as usize))
        {
            visual.model_template += 1;
        }
    }
}

/// Lists, in ascending order, the base visuals whose art differs between the base carrier
/// and an overlaid state: a rebound face, or a face or model-quad material, or one of its
/// weighted variations, that now samples another texture. Base templates and quads are
/// shared by both states.
pub(super) fn retextured_visuals(
    base: &super::RuntimeAssets,
    visuals: &[BlockVisual],
    materials: &[Material],
) -> Box<[u32]> {
    fn art(table: &[Material], id: u32) -> Option<(&Material, &[Material])> {
        let material = table.get(id as usize)?;
        let start = material.variation_start as usize;
        let leaves = table.get(start..start + material.variation_count as usize)?;
        Some((material, leaves))
    }
    let mut material_changes = vec![None; base.materials.len()];
    let mut changed = |id: u32| {
        let compare =
            || id != crate::DIAGNOSTIC_MATERIAL && art(&base.materials, id) != art(materials, id);
        match material_changes.get_mut(id as usize) {
            Some(entry) => *entry.get_or_insert_with(compare),
            None => compare(),
        }
    };
    let mut model_changes = vec![None; base.model_templates.len()];
    let mut model_changed = |template: u32, changed: &mut dyn FnMut(u32) -> bool| {
        let Some(entry) = model_changes.get_mut(template as usize) else {
            return false;
        };
        *entry.get_or_insert_with(|| {
            crate::model_template_parts(&base.model_templates, template)
                .into_iter()
                .flatten()
                .filter_map(|part| {
                    let start = part.quad_start as usize;
                    base.model_quads
                        .get(start..start + part.quad_count as usize)
                })
                .flatten()
                .any(|quad| changed(quad.material))
        })
    };
    base.visuals
        .iter()
        .zip(visuals)
        .enumerate()
        .filter(|(_, (before, after))| {
            before.faces != after.faces
                || before.model_template != after.model_template
                || before.faces.iter().any(|&face| changed(face))
                || (before.model_template != crate::NO_MODEL_TEMPLATE
                    && model_changed(before.model_template, &mut changed))
        })
        .map(|(index, _)| index as u32)
        .collect()
}

#[test]
fn shared_weighted_faces_compare_leaves_once_without_copying_them() {
    let mut base = super::RuntimeAssets::diagnostic();
    base.materials = vec![Material::unvaried(); 3].into();
    base.materials[1].variation_start = 2;
    base.materials[1].variation_count = 1;
    base.visuals[0].faces = [1; 6];
    base.visuals = vec![base.visuals[0]; 256].into();
    let mut overlay = base.materials.clone();
    let (same, allocations) =
        test_alloc::count(|| retextured_visuals(&base, &base.visuals, &overlay));
    assert!(same.is_empty());
    assert!(
        allocations <= 3,
        "{allocations} allocations for repeated faces"
    );
    overlay[2].variation_weight = 1.0_f32.to_bits();
    let changed = retextured_visuals(&base, &base.visuals, &overlay);
    assert!(changed.iter().copied().eq(0..256));
}
