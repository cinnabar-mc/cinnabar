//! Transparent water whose faces can never overlap on screen blends the same in any order.
//! When such faces also fill the section and shade alike, one static sheet replaces them.
use crate::chunk::water_sheet::WATER_SHEET_INDICES;
use crate::chunk::*;
use meshing::PackedBiomeRecord;
use meshing::biome_lattice::LATTICE_BIOME_LIMIT;
use render_scene::{BiomeTint, ChunkRenderInstance};

/// Faces of a liquid surface that fills one layer of a section.
const SURFACE_FACES: usize = world::SUB_CHUNK_SIDE * world::SUB_CHUNK_SIDE;

/// The packed vertical inputs to a sheet vertex within its section.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::chunk) struct WaterSheetPlane {
    block: u8,
    height: u8,
    inset: bool,
}

impl WaterSheetPlane {
    /// A uniform sheet has the same plane at each corner of each face.
    pub(in crate::chunk) fn from_top(top: PackedLiquidQuad) -> Self {
        Self {
            block: top.origin()[1],
            height: top.heights()[0],
            inset: top.has_top_height_inset(),
        }
    }
}

/// How one section's transparent water may be drawn without sorting its faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::chunk) struct PlanarWater {
    pub(in crate::chunk) order_independent: bool,
    pub(in crate::chunk) sheet: Option<WaterSheetPlane>,
}

/// Classifies `instance`'s transparent water against the tables its shaders will read.
///
/// The result lasts as long as the allocation: material changes rebuild the arena, and water
/// tint changes come with a new tint identity, which uploads every section again.
pub(in crate::chunk) fn classify_planar_water(
    instance: &ChunkRenderInstance,
    materials: &[Material],
    tints: &[BiomeTint],
) -> PlanarWater {
    let end = instance
        .depth_liquid_start
        .map_or(instance.liquid_quads.len(), |start| start as usize);
    let quads = instance.liquid_quads.get(..end).unwrap_or_default();
    // Ice and other transparent models interleave with the water's own face order.
    let order_independent = instance.has_transparent_liquid
        && instance.transparent_model_draw_refs.is_empty()
        && liquid_quads_are_order_independent(quads);
    PlanarWater {
        order_independent,
        sheet: (order_independent
            && is_uniform_surface(quads, &instance.liquid_lighting, materials)
            && water_tint_is_uniform(&instance.biome, tints))
        .then(|| WaterSheetPlane::from_top(quads[0])),
    }
}

/// Whether order-independent `quads` are a section's full layer of still, transparent tops that
/// differ only in the block they cover.
fn is_uniform_surface(
    quads: &[PackedLiquidQuad],
    lighting: &[PackedQuadLighting],
    materials: &[Material],
) -> bool {
    let (Some(first), Some(light), Some(lighting)) =
        (quads.first(), lighting.first(), lighting.get(..quads.len()))
    else {
        return false;
    };
    // Order independence already gives every quad a distinct cell, one plane, one height and
    // one inset. All four corners must share the light, or it would vary inside each block.
    let light = [light.samples()[0]; 4];
    quads.len() == SURFACE_FACES
        && first.face() == Face::PositiveY
        && quads.iter().all(|quad| {
            quad.material_id() == first.material_id()
                && quad.is_two_sided() == first.is_two_sided()
                && !quad.is_depth_writing()
                && quad.flow_gradient() == [0, 0]
        })
        && lighting.iter().all(|record| record.samples() == light)
        // More than one variation picks a texture by block position.
        && materials
            .get(first.material_id() as usize)
            .is_some_and(|material| material.variation_count <= 1)
}

/// Whether every biome `record` can blend gives water the same colour and opacity.
///
/// Resource reloads classify against a one-entry placeholder table. A mixed record names an index
/// outside it and fails, so only records uniform under any table pass there.
fn water_tint_is_uniform(record: &PackedBiomeRecord, tints: &[BiomeTint]) -> bool {
    if record.uniform_tint_index().is_some() {
        return true;
    }
    let indices = record.tint_indices();
    let water = |&index: &u32| {
        tints
            .get(index as usize)
            .map(|tint| (tint.water, tint.water_opacity))
    };
    // Lattice points drop biomes past their limit, so weights stop adding up to one.
    indices.len() <= LATTICE_BIOME_LIMIT
        && indices.first().and_then(water).is_some_and(|first| {
            indices
                .iter()
                .all(|index| water(index).is_some_and(|other| other == first))
        })
}

/// Sheets share indices and take their first record directly or through one ref per section.
pub(in crate::chunk) fn direct_water_draw(
    allocation: &GpuChunkAllocation,
    extra: &PhaseItemExtraIndex,
    committed: Option<&TransparentOrderedSnapshot>,
    slot_refs: usize,
) -> Option<DrawIndexedIndirectArgs> {
    let (first_instance, instance_count) = match extra {
        PhaseItemExtraIndex::None => {
            let faces = transparent_liquid_direct_draw_command(allocation)?;
            if allocation.water_sheet.is_none() {
                return Some(faces);
            }
            (faces.first_instance, 1)
        }
        PhaseItemExtraIndex::IndirectParametersIndex {
            range,
            batch_set_index: None,
        } => {
            allocation.water_sheet?;
            let snapshot = committed?;
            if (range.start as usize) < snapshot.refs().len() || range.is_empty() {
                return None;
            }
            let refs =
                transparent_draw_range_args(snapshot.buffer_slot(), slot_refs, range.clone())?;
            (refs.first_instance, refs.instance_count)
        }
        _ => return None,
    };
    Some(DrawIndexedIndirectArgs {
        index_count: WATER_SHEET_INDICES.len() as u32,
        instance_count,
        first_index: STATIC_QUAD_INDICES.len() as u32,
        base_vertex: 0,
        first_instance,
    })
}

/// Index of the axis a face's plane is perpendicular to.
const fn face_axis(face: Face) -> usize {
    match face {
        Face::NegativeX | Face::PositiveX => 0,
        Face::NegativeY | Face::PositiveY => 1,
        Face::NegativeZ | Face::PositiveZ => 2,
    }
}

/// Whether one liquid face is a rectangle in its plane: a level top or bottom, or a side
/// whose two top corners and two bottom corners are level.
fn liquid_face_is_rectangular(face: Face, heights: [u8; 4]) -> bool {
    match face {
        Face::NegativeY | Face::PositiveY => heights.iter().all(|&height| height == heights[0]),
        // Side corners run bottom, top, top, bottom.
        _ => heights[0] == heights[3] && heights[1] == heights[2],
    }
}

/// Returns whether quads occupy distinct cells in one plane with identical facing, heights and inset.
/// Such faces share exact whole edges, so each raster sample belongs to at most one face.
fn liquid_quads_are_order_independent(quads: &[PackedLiquidQuad]) -> bool {
    let Some(&first) = quads.first() else {
        return true;
    };
    let (face, heights, inset) = (first.face(), first.heights(), first.has_top_height_inset());
    if !liquid_face_is_rectangular(face, heights) {
        return false;
    }
    let axis = face_axis(face);
    let plane = first.origin()[axis];
    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut cells = [0_u64; 4];
    quads.iter().all(|quad| {
        let origin = quad.origin();
        let cell = usize::from(origin[u]) * 16 + usize::from(origin[v]);
        let (word, bit) = (cell / 64, 1_u64 << (cell % 64));
        let fresh = cells[word] & bit == 0;
        cells[word] |= bit;
        fresh
            && quad.face() == face
            && quad.heights() == heights
            && quad.has_top_height_inset() == inset
            && origin[axis] == plane
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use render_scene::ChunkUploadPriority;

    /// Packs a liquid face with neutral lighting for planarity fixtures.
    fn quad(origin: [u8; 3], face: Face, heights: [u8; 4]) -> PackedLiquidQuad {
        PackedLiquidQuad::try_pack(origin, face, heights, 0, 0, [0; 2], false).unwrap()
    }

    /// Builds a complete level top surface at the selected packed height.
    fn surface(height: u8) -> Vec<PackedLiquidQuad> {
        (0..16)
            .flat_map(|z| (0..16).map(move |x| quad([x, 15, z], Face::PositiveY, [height; 4])))
            .collect()
    }

    /// A source ocean section: still, evenly lit tops over one biome.
    fn ocean() -> ChunkRenderInstance {
        ChunkRenderInstance {
            key: SubChunkKey::new(0, 0, 0, 0),
            origin: [0; 3],
            generation: 1,
            cube_quads: Arc::from([]),
            cube_lighting: Arc::from([]),
            cube_layout: CubeQuadLayout::default(),
            model_refs: Arc::from([]),
            model_lighting: Arc::from([]),
            model_draw_refs: Arc::from([]),
            transparent_model_draw_refs: Arc::from([]),
            liquid_quads: surface(227).into(),
            liquid_lighting: vec![PackedQuadLighting::new([0xf0; 4]); SURFACE_FACES].into(),
            has_depth_liquid: false,
            has_transparent_liquid: true,
            depth_liquid_start: None,
            biome: PackedBiomeRecord::fallback(),
            tint_identity: ChunkBiomeTintIdentity::default(),
            priority: ChunkUploadPriority::new(0.0),
            token: None,
            publication_permit: None,
        }
    }

    /// Classifies against one plain material and one biome.
    fn classify(instance: &ChunkRenderInstance) -> PlanarWater {
        classify_planar_water(instance, &[Material::unvaried()], &[BiomeTint::default()])
    }

    /// A named difference applied to an ocean section.
    type WaterCase = (&'static str, fn(&mut ChunkRenderInstance));

    /// Edits the packed words of the selected faces.
    fn rewrite(
        instance: &mut ChunkRenderInstance,
        faces: Range<usize>,
        change: impl Fn(&mut [u32; 4]),
    ) {
        let mut quads = instance.liquid_quads.to_vec();
        for quad in &mut quads[faces] {
            let mut words = quad.words();
            change(&mut words);
            *quad = PackedLiquidQuad::try_from_words(words).unwrap();
        }
        instance.liquid_quads = quads.into();
    }

    /// Replaces the light of the selected faces.
    fn relight(instance: &mut ChunkRenderInstance, faces: Range<usize>, samples: [u16; 4]) {
        let mut lighting = instance.liquid_lighting.to_vec();
        lighting[faces].fill(PackedQuadLighting::new(samples));
        instance.liquid_lighting = lighting.into();
    }

    #[test]
    fn full_even_ocean_draws_as_a_sheet() {
        let merged = PlanarWater {
            order_independent: true,
            sheet: Some(WaterSheetPlane {
                block: 15,
                height: 227,
                inset: false,
            }),
        };
        let mut instance = ocean();
        assert_eq!(classify(&instance), merged);
        // Lava records follow the water's and draw through their own route.
        let mut quads = instance.liquid_quads.to_vec();
        quads.push(quad([3, 2, 3], Face::NegativeX, [0, 200, 200, 0]));
        instance.liquid_quads = quads.into();
        instance.liquid_lighting = [&instance.liquid_lighting[..], &[default()]]
            .concat()
            .into();
        instance.depth_liquid_start = Some(SURFACE_FACES as u32);
        assert_eq!(classify(&instance), merged);
    }

    #[test]
    fn water_a_sheet_cannot_reproduce_keeps_its_faces() {
        use meshing::liquid::{LIQUID_DEPTH_WRITE_BIT, LIQUID_TWO_SIDED_BIT};
        let cases: [WaterCase; 9] = [
            ("one block missing", |water| {
                water.liquid_quads = Arc::from(&water.liquid_quads[1..]);
                water.liquid_lighting = Arc::from(&water.liquid_lighting[1..]);
            }),
            ("bottom faces", |water| {
                rewrite(water, 0..SURFACE_FACES, |words| {
                    words[0] = (words[0] & !(7 << 12)) | ((Face::NegativeY as u32) << 12);
                });
            }),
            ("one flowing block", |water| {
                rewrite(water, 40..41, |words| words[0] |= 1 << 16);
            }),
            ("an even current", |water| {
                rewrite(water, 0..SURFACE_FACES, |words| words[0] |= 1 << 24);
            }),
            ("one darker block", |water| {
                relight(water, 77..78, [0xe0; 4]);
            }),
            ("light varying inside every block", |water| {
                relight(water, 0..SURFACE_FACES, [0xf0, 0xf0, 0xe0, 0xf0]);
            }),
            ("another material", |water| {
                rewrite(water, 12..13, |words| words[2] |= 1);
            }),
            ("one single-sided block", |water| {
                rewrite(water, 1..SURFACE_FACES, |words| {
                    words[2] |= LIQUID_TWO_SIDED_BIT;
                });
            }),
            ("the depth-writing route", |water| {
                rewrite(water, 0..SURFACE_FACES, |words| {
                    words[2] |= LIQUID_DEPTH_WRITE_BIT;
                });
            }),
        ];
        for (name, change) in cases {
            let mut instance = ocean();
            change(&mut instance);
            assert_eq!(
                classify(&instance),
                PlanarWater {
                    order_independent: true,
                    sheet: None
                },
                "{name}"
            );
        }
        // A transparent model needs its place in the water's face order.
        let mut iced = ocean();
        iced.transparent_model_draw_refs = Arc::from([PackedModelDrawRef::new(0, 0)]);
        assert_eq!(
            classify(&iced),
            PlanarWater {
                order_independent: false,
                sheet: None
            }
        );
    }

    #[test]
    fn positional_texture_variations_keep_separate_faces() {
        for (variation_count, sheet) in [(0, true), (1, true), (2, false)] {
            let material = Material {
                variation_count,
                ..Material::unvaried()
            };
            let water = classify_planar_water(&ocean(), &[material], &[BiomeTint::default()]);
            assert_eq!(water.sheet.is_some(), sheet, "{variation_count} variations");
        }
        let water = classify_planar_water(&ocean(), &[], &[BiomeTint::default()]);
        assert!(water.sheet.is_none(), "an unknown material");
    }

    /// A record whose 27 sub-chunks cycle through biomes `0..count`.
    fn biomes(count: usize) -> PackedBiomeRecord {
        let halo = std::array::from_fn(|slot| {
            // One palette entry, zig-zag encoded.
            let payload = [1, (slot % count * 2) as u8];
            let ids = world::RawBiomeIds { default_biome: 0 };
            world::DecodedBiomeColumn::decode(0, 1, &payload, &ids).storage(0)
        });
        PackedBiomeRecord::from_neighbourhood(&halo, |id| id)
    }

    #[test]
    fn mixed_biomes_merge_only_with_equal_known_water() {
        let tint = |water: [f32; 3], water_opacity: f32| BiomeTint {
            water,
            water_opacity,
            ..BiomeTint::default()
        };
        let sea = tint([0.1, 0.3, 0.6], 0.65);
        let grassier = BiomeTint {
            grass: [0.9; 3],
            ..sea
        };
        for (name, count, tints, sheet) in [
            ("equal water", 2, vec![sea, grassier], true),
            (
                "another colour",
                2,
                vec![sea, tint([0.1, 0.3, 0.7], 0.65)],
                false,
            ),
            (
                "another opacity",
                2,
                vec![sea, tint([0.1, 0.3, 0.6], 0.7)],
                false,
            ),
            // What a resource reload supplies in place of the live table.
            ("placeholder table", 2, vec![BiomeTint::default()], false),
            (
                "as many biomes as a lattice point holds",
                4,
                vec![sea; 4],
                true,
            ),
            (
                "more biomes than a lattice point holds",
                5,
                vec![sea; 5],
                false,
            ),
            ("one biome under any table", 1, vec![], true),
        ] {
            let mut instance = ocean();
            instance.biome = biomes(count);
            let water = classify_planar_water(&instance, &[Material::unvaried()], &tints);
            assert_eq!(water.sheet.is_some(), sheet, "{name}");
        }
    }

    #[test]
    fn level_surface_and_level_wall_need_no_face_order() {
        assert!(liquid_quads_are_order_independent(&[]));
        assert!(liquid_quads_are_order_independent(&surface(224)));
        let wall = (0..16)
            .flat_map(|y| (0..16).map(move |z| quad([3, y, z], Face::PositiveX, [0, 255, 255, 0])))
            .collect::<Vec<_>>();
        assert!(liquid_quads_are_order_independent(&wall));
    }

    #[test]
    fn faces_that_can_overlap_on_screen_keep_their_sort() {
        let mut shore = surface(224);
        shore.push(quad([0, 15, 0], Face::NegativeX, [0, 224, 224, 0]));
        let mut stepped = surface(224);
        stepped[17] = quad([1, 15, 1], Face::PositiveY, [200; 4]);
        let mut two_levels = surface(224);
        two_levels[17] = quad([1, 14, 1], Face::PositiveY, [224; 4]);
        let mut sloped = surface(224);
        sloped.iter_mut().for_each(|face| {
            *face = quad(face.origin(), Face::PositiveY, [224, 224, 200, 200]);
        });
        let mut duplicate = surface(224);
        duplicate.push(duplicate[5]);
        let mut both_sides = surface(224);
        both_sides.push(quad([4, 15, 4], Face::NegativeY, [224; 4]));
        let ragged_wall = [
            quad([3, 0, 0], Face::PositiveX, [0, 255, 255, 0]),
            quad([3, 0, 1], Face::PositiveX, [0, 255, 200, 0]),
        ];
        let mut inset = surface(224);
        inset[3] = PackedLiquidQuad::try_from_words({
            let mut words = inset[3].words();
            words[2] |= meshing::liquid::LIQUID_TOP_INSET_BIT;
            words
        })
        .unwrap();
        for quads in [
            &shore[..],
            &stepped,
            &two_levels,
            &sloped,
            &duplicate,
            &both_sides,
            &ragged_wall,
            &inset,
        ] {
            assert!(!liquid_quads_are_order_independent(quads));
        }
    }
}
