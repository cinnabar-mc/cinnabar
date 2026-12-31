/// Greedy-mesh cube/model streams from one sub-chunk and six face neighbours.
///
/// Occupancy is represented as three sets of 16x16 `u64` axis columns. Face
/// masks are calculated with shifts/AND-NOT operations, then coplanar runs of
/// equal face material are merged before emitting one 8-byte record per quad.
/// This legacy API cannot supply the diagonal/vertical 23-slot snapshot needed
/// for correct liquids, so its liquid streams are explicitly empty. Liquid
/// callers must use [`mesh_sub_chunk_in_neighbourhood`].
#[must_use]
pub fn mesh_sub_chunk(
    classifier: &BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbours: &Neighbourhood<'_>,
    sub_chunk: &SubChunk,
) -> ChunkMesh {
    mesh_sub_chunk_with_lighting(
        classifier,
        visuals,
        network_id_mode,
        neighbours,
        sub_chunk,
        &crate::lighting::FullBrightLightSampler,
    )
}

/// Greedy-mesh with allocation-free solved block/sky light sampling.
#[must_use]
pub fn mesh_sub_chunk_with_lighting<S: crate::lighting::MeshLightSampler + ?Sized>(
    classifier: &BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbours: &Neighbourhood<'_>,
    sub_chunk: &SubChunk,
    light_sampler: &S,
) -> ChunkMesh {
    let mut neighbourhood = MeshNeighbourhood::new(sub_chunk);
    for face in Face::ALL {
        if let Some(neighbour) = neighbours.get(face) {
            let _ = neighbourhood.insert(face_offset(face), neighbour);
        }
    }
    mesh_sub_chunk_core::<false, S>(
        classifier,
        visuals,
        network_id_mode,
        &neighbourhood,
        light_sampler,
        (MeshOptions::default(), || false),
        &mut crate::MeshScratch::default(),
    )
}

/// Greedy-mesh from the shared bounded 3x3x3 palette-native snapshot.
#[must_use]
pub fn mesh_sub_chunk_in_neighbourhood(
    classifier: &BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
) -> ChunkMesh {
    mesh_sub_chunk_in_neighbourhood_with_lighting(
        classifier,
        visuals,
        network_id_mode,
        neighbourhood,
        &crate::lighting::FullBrightLightSampler,
    )
}

/// Meshing choices that depend on data outside the block snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshOptions<'a> {
    /// User choices that change the emitted geometry or lighting.
    pub rendering: crate::MeshRenderSettings,
    /// Keeps every biome-tinted cube face one block wide. Set when the sub-chunk's biome
    /// record is mixed, so the renderer can blend its tint once per face instead of per pixel.
    pub split_tinted_faces: bool,
    /// Draws every leaf with its cutout, two-sided material, keeping one quad per shared
    /// plane instead of opaque deep leaves. Set while a shader pack renders the world.
    pub cutout_leaves: bool,
    /// Network values, sorted, of the blocks Java fills with water (seagrass, kelp, bubble
    /// columns), toward which water then draws no face, as Java's. Set while a shader pack
    /// renders the world; empty keeps Bedrock's faces beside them.
    pub water_filled: &'a [u32],
    /// The cell overlays of the sub-chunk's own cells, drawn in order after its block models.
    pub overlays: &'a [crate::CellOverlay],
    /// Visual-only, caller-resolved coverage rules for full block model faces.
    pub surface_rules: &'a [crate::surface::SurfaceRule],
}

/// Greedy-mesh the bounded palette snapshot with solved block/sky light.
#[must_use]
pub fn mesh_sub_chunk_in_neighbourhood_with_lighting<
    S: crate::lighting::MeshLightSampler + ?Sized,
>(
    classifier: &BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
) -> ChunkMesh {
    mesh_sub_chunk_in_neighbourhood_with_options(
        classifier,
        visuals,
        network_id_mode,
        neighbourhood,
        light_sampler,
        MeshOptions::default(),
    )
}

/// Greedy-mesh the bounded palette snapshot with solved light and explicit [`MeshOptions`].
#[must_use]
pub fn mesh_sub_chunk_in_neighbourhood_with_options<
    S: crate::lighting::MeshLightSampler + ?Sized,
>(
    classifier: &BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
    options: MeshOptions<'_>,
) -> ChunkMesh {
    mesh_sub_chunk_in_neighbourhood_with_scratch(
        classifier,
        visuals,
        network_id_mode,
        neighbourhood,
        light_sampler,
        options,
        &mut crate::MeshScratch::default(),
    )
}

/// Meshes with worker-owned temporary storage, resetting it before and after every job.
/// Returned streams own their bytes and remain valid across reuse or release of `scratch`.
#[must_use]
pub fn mesh_sub_chunk_in_neighbourhood_with_scratch<
    S: crate::lighting::MeshLightSampler + ?Sized,
>(
    classifier: &BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
    options: MeshOptions<'_>,
    scratch: &mut crate::MeshScratch,
) -> ChunkMesh {
    mesh_with_lazy_tint(
        classifier,
        visuals,
        network_id_mode,
        neighbourhood,
        light_sampler,
        (options, || false),
        scratch,
    )
}

/// Resolves the tinted-face split policy only when the first exposed cube plane needs it.
#[must_use]
pub fn mesh_with_lazy_tint<S: crate::lighting::MeshLightSampler + ?Sized>(
    classifier: &BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
    options: (MeshOptions<'_>, impl FnOnce() -> bool),
    scratch: &mut crate::MeshScratch,
) -> ChunkMesh {
    scratch.reset();
    let output = mesh_sub_chunk_core::<true, S>(
        classifier,
        visuals,
        network_id_mode,
        neighbourhood,
        light_sampler,
        options,
        scratch,
    );
    scratch.reset();
    output
}

/// Builds independent streams; legacy callers omit liquids that need the full neighbourhood.
fn mesh_sub_chunk_core<
    const INCLUDE_LIQUIDS: bool,
    S: crate::lighting::MeshLightSampler + ?Sized,
>(
    classifier: &BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
    (options, split_tinted_faces): (MeshOptions<'_>, impl FnOnce() -> bool),
    scratch: &mut crate::MeshScratch,
) -> ChunkMesh {
    let split_tinted_faces = std::cell::LazyCell::new(split_tinted_faces);
    let sub_chunk = neighbourhood
        .sub_chunk([0, 0, 0])
        .expect("MeshNeighbourhood always contains its center");
    let mut facts = PaletteFacts::with_scratch(
        *classifier,
        visuals,
        network_id_mode,
        sub_chunk,
        std::mem::take(&mut scratch.palette),
    );
    // Every pass below asks about each voxel and its neighbours, so the section decodes once.
    facts.decode_voxels();
    if facts.is_air() {
        scratch.palette = facts.scratch;
        return ChunkMesh {
            cube_streams: Box::default(),
            model_refs: Arc::from([]),
            model_lighting: Arc::from([]),
            model_draw_refs: Box::default(),
            liquid_quads: Arc::from([]),
            liquid_lighting: Arc::from([]),
            terrain_markers: Arc::from([]),
            connectivity: FaceConnectivity::all(),
        };
    }
    let masks = VisibilityMasks::from_facts(&facts);
    let connectivity = cave_connectivity(masks.vertical_occluders());
    let block_bits = crate::palette_bits::NeighbourhoodBlockBits::new(
        *classifier,
        visuals,
        network_id_mode,
        neighbourhood,
    );
    let lighting = crate::lighting::MeshLightingCache::new(
        classifier,
        visuals,
        network_id_mode,
        neighbourhood,
        light_sampler,
        &block_bits,
        options.rendering.smooth_lighting,
    );
    let neighbour_facts: [OnceCell<PaletteFacts<'_>>; Face::ALL.len()] =
        std::array::from_fn(|_| OnceCell::new());
    let palette_context = PaletteResolutionContext {
        classifier: *classifier,
        visuals,
        network_id_mode,
        neighbourhood,
    };

    let seasonal_coverage =
        crate::lighting::mesh_dependency_mask(classifier, visuals, network_id_mode, sub_chunk)
            .seasonal_foliage
            .then(|| super::seasonal_foliage::SeasonalCoverage::new(palette_context));

    let leaves = super::leaves::LeafOcclusion::new(
        &block_bits,
        options.rendering.transparent_leaves,
        options.cutout_leaves,
    );
    let cube_streams = &mut scratch.cubes;
    let mut diagnostic_geometry = DiagnosticGeometryAccumulator::default();
    // Greedy merging reads lighting only at the current slice's visible cells, which are
    // all rewritten before it runs, so one scratch serves every slice.
    let mut lighting_scratch = [PackedQuadLighting::default(); SIDE * SIDE];
    // Runs of one block share emission; only registered values are memoized, so an
    // unregistered value is still resolved, and counted as missing, once per face.
    let mut known_emission: Option<(u32, bool)> = None;
    for face in Face::ALL {
        let (columns, mut slices) =
            exposed_columns(palette_context, face, &masks, &neighbour_facts, &leaves);
        while slices != 0 {
            let slice = slices.trailing_zeros() as usize;
            slices &= slices - 1;
            let mut rows = [0_u64; SIDE];
            for (v, row) in rows.iter_mut().enumerate() {
                for (u, column) in columns[v].iter().enumerate() {
                    *row |= ((*column >> slice) & 1) << u;
                }
                let mut visible = *row;
                while visible != 0 {
                    let u = visible.trailing_zeros() as usize;
                    visible &= visible - 1;
                    let coordinate = block_coordinate(face, slice, u, v);
                    let entry = facts.at(coordinate[0], coordinate[1], coordinate[2]);
                    let emitting = match known_emission {
                        Some((value, emitting)) if value == entry.network_value => emitting,
                        _ => {
                            let block = visuals.resolve(network_id_mode, entry.network_value);
                            let emitting = block.light_properties().emission() > 0;
                            if block.is_known() {
                                known_emission = Some((entry.network_value, emitting));
                            }
                            emitting
                        }
                    };
                    lighting_scratch[v * SIDE + u] = crate::lighting::bake_quad(
                        &lighting,
                        coordinate.map(|value| value as i32),
                        face,
                        crate::lighting::cube_face_positions(face),
                        emitting,
                    );
                }
            }
            greedy_slice(
                &CubeMaterialResolver {
                    context: palette_context,
                    facts: &facts,
                    neighbour_facts: &neighbour_facts,
                    seasonal_coverage: seasonal_coverage.as_ref(),
                    leaves: &leaves,
                },
                face,
                slice,
                &mut rows,
                &lighting_scratch,
                &mut CubeMeshOutput::new(
                    cube_streams,
                    &mut diagnostic_geometry,
                    visuals.materials(),
                    options.split_tinted_faces || *split_tinted_faces,
                ),
            );
        }
    }
    let model_streams = &mut scratch.models;
    for x in if facts.has_model_geometry() {
        0..SIDE
    } else {
        0..0
    } {
        for y in 0..SIDE {
            for z in 0..SIDE {
                if !facts.may_have_model_at(x, y, z) {
                    continue;
                }
                for entry in facts.model_entries_at(x, y, z).into_iter().flatten() {
                    if !matches!(entry.kind, VisualKind::Cross | VisualKind::Model)
                        || entry.model_template == NO_MODEL_TEMPLATE
                    {
                        continue;
                    }
                    let (selected_templates, selected_template_count) = select_model_templates(
                        palette_context,
                        &facts,
                        &neighbour_facts,
                        [x, y, z],
                        entry,
                    );
                    for &selected_template in
                        &selected_templates[..usize::from(selected_template_count)]
                    {
                        let Some(parts) = assets::model_template_parts(
                            visuals.model_templates(),
                            selected_template,
                        ) else {
                            continue;
                        };
                        for (part, template) in parts.iter().enumerate() {
                            let part_template = selected_template + part as u32;
                            if template.quad_count == 0 {
                                continue;
                            }
                            let quad_start = template.quad_start as usize;
                            let Some(template_quads) = visuals.model_quads().get(
                                quad_start..quad_start.saturating_add(template.quad_count as usize),
                            ) else {
                                continue;
                            };
                            let mut surface_coverage = [None; 32];
                            let mut visible_quad_mask =
                                if template.flags & MODEL_TEMPLATE_FLAG_KELP != 0 {
                                    let above = if y + 1 < SIDE {
                                        Some(facts.at(x, y + 1, z))
                                    } else {
                                        neighbourhood.sub_chunk([0, 1, 0]).map(|sub_chunk| {
                                            neighbour_facts[Face::PositiveY.index()]
                                                .get_or_init(|| {
                                                    PaletteFacts::new(
                                                        *classifier,
                                                        visuals,
                                                        network_id_mode,
                                                        sub_chunk,
                                                    )
                                                })
                                                .at(x, 0, z)
                                        })
                                    };
                                    if above.is_some_and(|entry| is_kelp_entry(visuals, entry)) {
                                        0b00_1111
                                    } else {
                                        0b11_0000
                                    }
                                } else {
                                    vine_quad_mask(
                                        palette_context,
                                        &facts,
                                        &neighbour_facts,
                                        [x, y, z],
                                        template.flags,
                                    )
                                    .unwrap_or_else(|| quad_visibility_mask(template.quad_count))
                                };
                            for (quad_index, quad) in template_quads.iter().enumerate() {
                                // A u32 mask addresses at most 32 quads; stop rather
                                // than overflow the shift on a larger template.
                                let Some(bit) = 1_u32.checked_shl(quad_index as u32) else {
                                    break;
                                };
                                if visible_quad_mask & bit == 0 {
                                    continue;
                                }
                                let cull_flags = if template.flags
                                    & (MODEL_TEMPLATE_FLAG_TRANSPARENT_CUBE
                                        | assets::MODEL_TEMPLATE_FLAG_NETHER_PORTAL)
                                    != 0
                                {
                                    (quad.flags & MODEL_QUAD_FLAG_FACE_MASK) << 4
                                } else {
                                    quad.flags
                                };
                                let Some(cull_face) =
                                    model_quad_cull_face(cull_flags, entry.variant & 3)
                                else {
                                    continue;
                                };
                                let neighbour = adjacent_palette_entry(
                                    palette_context,
                                    &facts,
                                    &neighbour_facts,
                                    [x, y, z],
                                    cull_face,
                                );
                                let equal_transparent_cube =
                                    template.flags & MODEL_TEMPLATE_FLAG_TRANSPARENT_CUBE != 0
                                        && model_template_flags(visuals, neighbour)
                                            & MODEL_TEMPLATE_FLAG_TRANSPARENT_CUBE
                                            != 0
                                        && neighbour.network_value == entry.network_value;
                                let equal_portal =
                                    template.flags & assets::MODEL_TEMPLATE_FLAG_NETHER_PORTAL != 0
                                        && model_template_flags(visuals, neighbour)
                                            & assets::MODEL_TEMPLATE_FLAG_NETHER_PORTAL
                                            != 0;
                                let inset_portal_face =
                                    template.flags & assets::MODEL_TEMPLATE_FLAG_NETHER_PORTAL != 0
                                        && quad.flags & assets::MODEL_QUAD_FLAG_CULL_FACE_MASK == 0;
                                if (neighbour.flags.contains(BlockFlags::OCCLUDES_FULL_FACE)
                                    && !inset_portal_face
                                    && quad.flags & assets::MODEL_QUAD_FLAG_IGNORE_OPAQUE == 0)
                                    || visuals.cull_condition_holds(
                                        quad.flags,
                                        entry.sequential_id,
                                        neighbour.sequential_id,
                                    )
                                    || equal_transparent_cube
                                    || equal_portal
                                    || snow_side_is_covered(visuals, entry, neighbour, cull_face)
                                {
                                    visible_quad_mask &= !bit;
                                }
                            }
                            if entry.variant == 0
                                && !entry.flags.contains(BlockFlags::OCCLUDES_FULL_FACE)
                                && visuals.model_random_offset(part_template).is_none()
                                && let Some(rule) = options.surface_rules.iter().find(|rule| {
                                    rule.states.binary_search(&entry.network_value).is_ok()
                                })
                            {
                                let mut neighbours = crate::surface::Neighbours::new(
                                    rule,
                                    neighbourhood,
                                    [x as i32, y as i32, z as i32],
                                    classifier.air_network_id(),
                                );
                                for (index, quad) in template_quads.iter().enumerate() {
                                    if visible_quad_mask & (1 << index) == 0 {
                                        continue;
                                    }
                                    if quad.material == DIAGNOSTIC_MATERIAL
                                        || visuals.material(quad.material).flags
                                            & (assets::MATERIAL_FLAG_ALPHA_BLEND
                                                | assets::MATERIAL_FLAG_ALPHA_CUTOUT)
                                            == 0
                                    {
                                        continue;
                                    }
                                    if let Some(face) = crate::surface::full_face(quad) {
                                        let coverage = rule.coverage(&mut neighbours, face);
                                        if coverage.tiles == 0 {
                                            visible_quad_mask &= !(1 << index);
                                        } else if coverage.tiles != crate::surface::ALL_TILES {
                                            surface_coverage[index] = Some(coverage);
                                        }
                                    }
                                }
                            }
                            if visible_quad_mask == 0 {
                                continue;
                            }
                            let random_offset =
                                visuals.model_random_offset(part_template).map(|component| {
                                    let origin = neighbourhood.block_origin();
                                    component.offset([
                                        origin[0].wrapping_add(x as i32),
                                        origin[1].wrapping_add(y as i32),
                                        origin[2].wrapping_add(z as i32),
                                    ])
                                });
                            let Ok(model_ref_index) = u32::try_from(model_streams.refs.len())
                            else {
                                continue;
                            };
                            let lighting_start = model_streams.lighting.len();
                            if let Some(offset) = random_offset {
                                model_streams
                                    .lighting
                                    .extend(PackedQuadLighting::offset_prefix(offset));
                            }
                            let Ok(lighting_base_index) =
                                u32::try_from(model_streams.lighting.len())
                            else {
                                model_streams.lighting.truncate(lighting_start);
                                continue;
                            };
                            let emission = visuals
                                .resolve(network_id_mode, entry.network_value)
                                .light_properties()
                                .emission();
                            let baked = if template.flags
                                & assets::MODEL_TEMPLATE_FLAG_NETHER_PORTAL
                                != 0
                            {
                                crate::lighting::bake_portal_template(
                                    &lighting,
                                    visuals,
                                    [x as i32, y as i32, z as i32],
                                    part_template,
                                    emission,
                                    &mut model_streams.lighting,
                                )
                            } else {
                                crate::lighting::bake_template(
                                    &lighting,
                                    visuals,
                                    [x as i32, y as i32, z as i32],
                                    part_template,
                                    entry.variant & 3,
                                    visible_quad_mask,
                                    crate::lighting::TemplateLighting::Stored(emission > 0),
                                    &mut model_streams.lighting,
                                )
                            };
                            if !baked {
                                model_streams.lighting.truncate(lighting_start);
                                continue;
                            }
                            model_streams.refs.push(PackedModelRef::new(
                                pack_model_transform(
                                    [x as u8, y as u8, z as u8],
                                    if entry.kind == VisualKind::Cross {
                                        0
                                    } else {
                                        let origin = neighbourhood.block_origin();
                                        assets::bamboo::transform_for_template(
                                            template.flags,
                                            entry.variant,
                                            [
                                                origin[0].wrapping_add(x as i32),
                                                0,
                                                origin[2].wrapping_add(z as i32),
                                            ],
                                        )
                                    },
                                ) | if random_offset.is_some() {
                                    crate::MODEL_REF_FLAG_RANDOM_OFFSET
                                } else {
                                    0
                                },
                                part_template,
                                lighting_base_index,
                                visible_quad_mask,
                            ));
                            let mut remaining = visible_quad_mask;
                            while remaining != 0 {
                                let quad_index = remaining.trailing_zeros();
                                let draw_ref = PackedModelDrawRef::new(model_ref_index, quad_index);
                                if template_quads[quad_index as usize].material
                                    != DIAGNOSTIC_MATERIAL
                                    && visuals
                                        .material(template_quads[quad_index as usize].material)
                                        .flags
                                        & MATERIAL_FLAG_ALPHA_BLEND
                                        != 0
                                {
                                    crate::surface::push_draws(
                                        &mut model_streams.transparent,
                                        draw_ref,
                                        surface_coverage[quad_index as usize],
                                    );
                                } else {
                                    crate::surface::push_draws(
                                        &mut model_streams.opaque,
                                        draw_ref,
                                        surface_coverage[quad_index as usize],
                                    );
                                }
                                remaining &= remaining - 1;
                            }
                        }
                    }
                }
            }
        }
    }
    crate::overlays::mesh_overlays(
        options.overlays,
        visuals,
        network_id_mode,
        &lighting,
        &mut crate::overlays::ModelOutput {
            refs: &mut model_streams.refs,
            lighting: &mut model_streams.lighting,
            opaque: &mut model_streams.opaque,
            transparent: &mut model_streams.transparent,
        },
    );

    if INCLUDE_LIQUIDS {
        mesh_liquids(
            *classifier,
            visuals,
            network_id_mode,
            neighbourhood,
            &facts,
            &lighting,
            options.water_filled,
            &mut scratch.liquids,
        );
    }
    let terrain_markers = crate::markers::collect(&facts, &lighting);
    let (quads, cube_lighting, layout) = cube_streams.finish();
    scratch.palette = facts.scratch;
    ChunkMesh {
        cube_streams: Box::new(CubeStreams {
            cube_quads: quads.into(),
            cube_lighting: cube_lighting.into(),
            layout,
            diagnostic_geometry: diagnostic_geometry.finish(),
        }),
        model_refs: Arc::from(model_streams.refs.as_slice()),
        model_lighting: Arc::from(model_streams.lighting.as_slice()),
        model_draw_refs: Box::new(ModelDrawRefs {
            opaque: Arc::from(model_streams.opaque.as_slice()),
            transparent: Arc::from(model_streams.transparent.as_slice()),
        }),
        liquid_quads: Arc::from(scratch.liquids.quads()),
        liquid_lighting: Arc::from(scratch.liquids.lighting()),
        terrain_markers,
        connectivity,
    }
}
use std::{cell::OnceCell, sync::Arc};

use assets::{
    BlockFlags, DIAGNOSTIC_MATERIAL, MATERIAL_FLAG_ALPHA_BLEND, MODEL_QUAD_FLAG_FACE_MASK,
    MODEL_TEMPLATE_FLAG_KELP, MODEL_TEMPLATE_FLAG_TRANSPARENT_CUBE, NO_MODEL_TEMPLATE,
    NetworkIdMode, RuntimeAssets, VisualKind,
};
use world::{MeshNeighbourhood, SubChunk};

use super::{
    cube_materials::CubeMaterialResolver,
    liquids::mesh_liquids,
    models::{
        PaletteResolutionContext, adjacent_palette_entry, is_kelp_entry, model_quad_cull_face,
        model_template_flags, select_model_templates, snow_side_is_covered, vine_quad_mask,
    },
    opaque::{
        CubeMeshOutput, DiagnosticGeometryAccumulator, VisibilityMasks, block_coordinate,
        exposed_columns, face_offset, greedy_slice,
    },
};
use crate::{
    BlockClassifier, ChunkMesh, Face, FaceConnectivity, Neighbourhood, PackedModelDrawRef,
    PackedModelRef, PackedQuadLighting, SIDE,
    connectivity::cave_connectivity,
    contributors::{PaletteFacts, pack_model_transform},
    types::{CubeStreams, ModelDrawRefs},
};

/// Returns the initial per-quad visibility bitmask for a model template.
///
/// The mask carries one bit per quad. A `u32` addresses at most 32 quads, which
/// every real template respects; a larger count saturates to all-visible rather
/// than overflowing the shift on a rayon mesh worker, and the meshing loop only
/// addresses the first 32 quads.
pub(crate) fn quad_visibility_mask(quad_count: u32) -> u32 {
    match quad_count {
        0 => 0,
        count if count >= 32 => u32::MAX,
        count => (1_u32 << count) - 1,
    }
}

#[cfg(test)]
mod tests {
    use super::quad_visibility_mask;

    #[test]
    fn quad_visibility_mask_saturates_beyond_u32_width() {
        assert_eq!(quad_visibility_mask(0), 0);
        assert_eq!(quad_visibility_mask(1), 0b1);
        assert_eq!(quad_visibility_mask(31), (1_u32 << 31) - 1);
        assert_eq!(quad_visibility_mask(32), u32::MAX);
        // Templates never legitimately exceed 32 quads, but an out-of-range
        // count must saturate instead of overflowing the shift.
        assert_eq!(quad_visibility_mask(40), u32::MAX);
        assert_eq!(quad_visibility_mask(63), u32::MAX);
    }
}
