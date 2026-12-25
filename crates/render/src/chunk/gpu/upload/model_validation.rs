use crate::chunk::*;
use render_scene::{ChunkRenderInstance, ChunkTextureAssets};
use std::sync::Weak;

/// Retains validation results only while the same immutable upload is waiting.
#[derive(Default)]
pub(in crate::chunk) struct ModelValidationCache {
    entries: HashMap<Entity, ValidatedModelStreams>,
}

struct ValidatedModelStreams {
    generation: u64,
    assets: Weak<RuntimeAssets>,
    asset_revision: u64,
    refs: Weak<[PackedModelRef]>,
    lighting: Weak<[PackedQuadLighting]>,
    opaque: Weak<[PackedModelDrawRef]>,
    blend: Weak<[PackedModelDrawRef]>,
    valid: bool,
}

impl ValidatedModelStreams {
    /// Allows weak identities only while other owners still retain every input allocation.
    fn has_owners(&self) -> bool {
        self.assets.strong_count() > 0
            && self.refs.strong_count() > 0
            && self.lighting.strong_count() > 0
            && self.opaque.strong_count() > 0
            && self.blend.strong_count() > 0
    }
}

impl ModelValidationCache {
    /// Returns validity and whether validation ran, invalidating on any stream or asset change.
    pub(in crate::chunk) fn validate(
        &mut self,
        entity: Entity,
        instance: &ChunkRenderInstance,
        assets: &ChunkTextureAssets,
        limit: usize,
    ) -> (bool, bool) {
        if let Some(entry) = self.entries.get(&entity)
            && entry.generation == instance.generation
            && entry.asset_revision == assets.revision
            && same_allocation(&entry.assets, assets.assets())
            && same_allocation(&entry.refs, &instance.model_refs)
            && same_allocation(&entry.lighting, &instance.model_lighting)
            && same_allocation(&entry.opaque, &instance.model_draw_refs)
            && same_allocation(&entry.blend, &instance.transparent_model_draw_refs)
        {
            return (entry.valid, false);
        }
        let valid = validate_partitioned_model_streams(
            &instance.model_refs,
            &instance.model_lighting,
            &instance.model_draw_refs,
            &instance.transparent_model_draw_refs,
            assets.assets().model_templates(),
            assets.assets().model_quads(),
            assets.assets().materials(),
        );
        if self.entries.len() < limit || self.entries.contains_key(&entity) {
            self.entries.insert(
                entity,
                ValidatedModelStreams {
                    generation: instance.generation,
                    assets: Arc::downgrade(assets.assets()),
                    asset_revision: assets.revision,
                    refs: Arc::downgrade(&instance.model_refs),
                    lighting: Arc::downgrade(&instance.model_lighting),
                    opaque: Arc::downgrade(&instance.model_draw_refs),
                    blend: Arc::downgrade(&instance.transparent_model_draw_refs),
                    valid,
                },
            );
        }
        (valid, true)
    }

    /// Drops completed entries and releases obsolete allocations even while uploads are blocked.
    pub(in crate::chunk) fn retain_waiters(&mut self, waiters: &HashMap<Entity, u32>) {
        self.entries
            .retain(|entity, entry| waiters.contains_key(entity) && entry.has_owners());
    }
}

/// Compares allocation identities while weak references prevent address reuse.
fn same_allocation<T: ?Sized>(previous: &Weak<T>, current: &Arc<T>) -> bool {
    std::ptr::eq(previous.as_ptr(), Arc::as_ptr(current))
}

/// Checks that local model references consume exactly their lighting and draw records.
#[cfg(test)]
pub(in crate::chunk) fn validate_local_model_streams(
    model_refs: &[PackedModelRef],
    model_lighting: &[PackedQuadLighting],
    model_draw_refs: &[PackedModelDrawRef],
    model_templates: &[ModelTemplate],
) -> bool {
    let present = [
        !model_refs.is_empty(),
        !model_lighting.is_empty(),
        !model_draw_refs.is_empty(),
    ];
    if present.iter().any(|&value| value) && !present.iter().all(|&value| value) {
        return false;
    }
    if !present[0] {
        return true;
    }

    let mut draw_index = 0;
    let mut expected_lighting_base = 0_usize;
    for (model_ref_index, model_ref) in model_refs.iter().copied().enumerate() {
        let Ok(model_ref_index) = u32::try_from(model_ref_index) else {
            return false;
        };
        let words = model_ref.words();
        let lighting_base = words[2] as usize;
        let visible_mask = words[3];
        let Some(template) = model_templates.get(words[1] as usize) else {
            return false;
        };
        let Ok(template_quad_count) = usize::try_from(template.quad_count) else {
            return false;
        };
        if !(1..=32).contains(&template_quad_count)
            || visible_mask == 0
            || !model_lighting_base_matches(words, model_lighting, expected_lighting_base)
        {
            return false;
        }
        let valid_mask = if template_quad_count == 32 {
            u32::MAX
        } else {
            (1_u32 << template_quad_count) - 1
        };
        if visible_mask & !valid_mask != 0 {
            return false;
        }
        let Some(lighting_end) = lighting_base.checked_add(template_quad_count) else {
            return false;
        };
        if lighting_end > model_lighting.len() {
            return false;
        }
        expected_lighting_base = lighting_end;
        let mut visible = words[3];
        while visible != 0 {
            let quad_index = visible.trailing_zeros();
            if !consume_surface_draws(
                model_draw_refs,
                &mut draw_index,
                model_ref_index,
                quad_index,
            ) {
                return false;
            }
            visible &= visible - 1;
        }
    }
    draw_index == model_draw_refs.len() && expected_lighting_base == model_lighting.len()
}

/// Checks that opaque and blend draws exactly partition the visible model quads.
pub(in crate::chunk) fn validate_partitioned_model_streams(
    model_refs: &[PackedModelRef],
    model_lighting: &[PackedQuadLighting],
    opaque_draw_refs: &[PackedModelDrawRef],
    blend_draw_refs: &[PackedModelDrawRef],
    model_templates: &[ModelTemplate],
    model_quads: &[assets::ModelQuad],
    materials: &[Material],
) -> bool {
    let any_draw = !opaque_draw_refs.is_empty() || !blend_draw_refs.is_empty();
    if model_refs.is_empty() != model_lighting.is_empty() || model_refs.is_empty() == any_draw {
        return false;
    }
    if model_refs.is_empty() {
        return true;
    }

    let mut opaque_index = 0;
    let mut blend_index = 0;
    let mut expected_lighting_base = 0_usize;
    for (model_ref_index, model_ref) in model_refs.iter().copied().enumerate() {
        let Ok(model_ref_index) = u32::try_from(model_ref_index) else {
            return false;
        };
        let words = model_ref.words();
        let lighting_base = words[2] as usize;
        let visible_mask = words[3];
        let Some(template) = model_templates.get(words[1] as usize) else {
            return false;
        };
        let Ok(template_quad_count) = usize::try_from(template.quad_count) else {
            return false;
        };
        let template_start = template.quad_start as usize;
        let Some(template_end) = template_start.checked_add(template_quad_count) else {
            return false;
        };
        let Some(template_quads) = model_quads.get(template_start..template_end) else {
            return false;
        };
        if !(1..=32).contains(&template_quad_count)
            || visible_mask == 0
            || !model_lighting_base_matches(words, model_lighting, expected_lighting_base)
        {
            return false;
        }
        let valid_mask = if template_quad_count == 32 {
            u32::MAX
        } else {
            (1_u32 << template_quad_count) - 1
        };
        if visible_mask & !valid_mask != 0 {
            return false;
        }
        let Some(lighting_end) = lighting_base.checked_add(template_quad_count) else {
            return false;
        };
        if lighting_end > model_lighting.len() {
            return false;
        }
        expected_lighting_base = lighting_end;

        let mut visible = visible_mask;
        while visible != 0 {
            let quad_index = visible.trailing_zeros();
            let Some(quad) = template_quads.get(quad_index as usize) else {
                return false;
            };
            let is_blend = if quad.material == assets::DIAGNOSTIC_MATERIAL {
                false
            } else {
                let Some(material) = materials.get(quad.material as usize) else {
                    return false;
                };
                material.flags & assets::MATERIAL_FLAG_ALPHA_BLEND != 0
            };
            let (draw_refs, draw_index) = if is_blend {
                (blend_draw_refs, &mut blend_index)
            } else {
                (opaque_draw_refs, &mut opaque_index)
            };
            if !consume_surface_draws(draw_refs, draw_index, model_ref_index, quad_index) {
                return false;
            }
            visible &= visible - 1;
        }
    }
    opaque_index == opaque_draw_refs.len()
        && blend_index == blend_draw_refs.len()
        && expected_lighting_base == model_lighting.len()
}

/// Requires contiguous lighting, with exactly two finite displacement records for flagged models.
fn model_lighting_base_matches(
    words: [u32; 4],
    lighting: &[PackedQuadLighting],
    expected: usize,
) -> bool {
    if words[0] & meshing::MODEL_REF_FLAG_RANDOM_OFFSET == 0 {
        return words[2] as usize == expected;
    }
    let Some(base) = expected.checked_add(2) else {
        return false;
    };
    let Some(prefix) = lighting.get(expected..base) else {
        return false;
    };
    words[2] as usize == base
        && prefix[1].samples()[2..] == [0, 0]
        && PackedQuadLighting::offset_from_prefix([prefix[0], prefix[1]])
            .iter()
            .all(|value| value.is_finite())
}

/// Admits one original face or its strictly ordered, non-overlapping partition rectangles.
fn consume_surface_draws(
    draws: &[PackedModelDrawRef],
    index: &mut usize,
    model: u32,
    quad: u32,
) -> bool {
    let start = *index;
    let mut covered = 0;
    let mut previous = None;
    let mut border = None;
    while let Some(draw) = draws.get(*index).copied() {
        let words = draw.words();
        if words[0] != model || draw.quad_index() != quad {
            break;
        }
        if words[1] <= meshing::surface::QUAD_INDEX_MASK {
            if *index != start {
                return false;
            }
            *index += 1;
            return true;
        }
        let Some(patch) = draw.surface_patch() else {
            return false;
        };
        let first = patch.tiles().trailing_zeros();
        if covered & patch.tiles() != 0
            || previous.is_some_and(|previous| first <= previous)
            || border.is_some_and(|border| border != patch.border)
        {
            return false;
        }
        covered |= patch.tiles();
        previous = Some(first);
        border = Some(patch.border);
        *index += 1;
    }
    *index > start
}

#[cfg(test)]
mod surface_tests {
    use super::*;

    #[test]
    fn surface_tiles_allow_distinct_patches_but_reject_overlap_and_mixed_widths() {
        let draw = PackedModelDrawRef::new(0, 3);
        let tile = |tile: u32, border| meshing::surface::Patch {
            start: [tile % 3, tile / 3],
            size: [1, 1],
            border,
        };
        let patches = [
            draw.with_surface_patch(tile(0, 16)),
            draw.with_surface_patch(tile(8, 16)),
        ];
        let mut index = 0;
        assert!(consume_surface_draws(&patches, &mut index, 0, 3));
        assert_eq!(index, 2);
        assert!(!consume_surface_draws(
            &[patches[0], patches[0]],
            &mut 0,
            0,
            3
        ));
        assert!(!consume_surface_draws(
            &[
                draw.with_surface_patch(meshing::surface::Patch {
                    size: [3, 1],
                    ..tile(0, 16)
                }),
                draw.with_surface_patch(tile(2, 16)),
            ],
            &mut 0,
            0,
            3
        ));
        assert!(!consume_surface_draws(
            &[patches[0], draw.with_surface_patch(tile(8, 8))],
            &mut 0,
            0,
            3
        ));
    }
}
