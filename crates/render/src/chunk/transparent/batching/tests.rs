use super::sheets::{CELLS, SIDE};
use super::*;
use crate::chunk::{
    BufferId, Face, PackedLiquidQuad, PackedTransparentDrawRef, SubChunkKey, WaterSheetPlane,
    tests::retirement_test_allocation,
};
use bevy::{
    prelude::{App, Entity},
    render::{
        render_phase::{AddRenderCommand, SetItemPipeline},
        render_resource::CachedRenderPipelineId,
        view::RetainedViewEntity,
    },
};
use std::ops::Range;

/// Registers real command identities without creating a graphics device.
fn fixture() -> (Entity, DrawFunctionId, DrawFunctionId) {
    let mut app = App::new();
    app.init_resource::<DrawFunctions<Transparent3d>>()
        .add_render_command::<Transparent3d, crate::chunk::DrawTransparentLiquidCommands>()
        .add_render_command::<Transparent3d, SetItemPipeline>();
    let functions = app
        .world()
        .resource::<DrawFunctions<Transparent3d>>()
        .read();
    let water = functions.id::<crate::chunk::DrawTransparentLiquidCommands>();
    let other = functions.id::<SetItemPipeline>();
    drop(functions);
    (app.world_mut().spawn_empty().id(), water, other)
}

/// Creates one queued water range with the production batching and sorting contracts.
fn item(entity: Entity, draw: DrawFunctionId, range: Range<u32>, distance: f32) -> Transparent3d {
    Transparent3d {
        sorting_info: TransparentSortingInfo3d::AlwaysOnTop,
        distance,
        pipeline: CachedRenderPipelineId::new(1),
        entity: (entity, entity.into()),
        draw_function: draw,
        batch_range: 0..1,
        extra_index: PhaseItemExtraIndex::IndirectParametersIndex {
            range,
            batch_set_index: None,
        },
        indexed: true,
    }
}

/// Expands the submitted reference sequence so lost, duplicated or reordered geometry fails.
fn expanded(phase: &SortedRenderPhase<Transparent3d>) -> Vec<(DrawFunctionId, u32)> {
    phase
        .items
        .values()
        .flat_map(|item| {
            let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index
            else {
                panic!("fixture needs a reference range");
            };
            range.clone().map(|index| (item.draw_function, index))
        })
        .collect()
}

#[test]
fn coalesced_water_keeps_particle_interleaving_gaps_and_stable_ties() {
    let (entity, water, particle) = fixture();
    let mut phase = SortedRenderPhase::default();
    for (draw, range, distance) in [
        (water, 0..2, -8.0),
        (water, 2..5, -7.0),
        (particle, 90..92, -6.0),
        (water, 5..7, -6.0),
        (water, 7..8, -5.0),
        (water, 10..12, -4.0),
        (water, 12..14, -3.0),
    ] {
        crate::transparent_phase::add(&mut phase, item(entity, draw, range, distance));
    }
    phase.sort();
    let expected = expanded(&phase);
    coalesce(&mut phase, water);
    assert_eq!(expanded(&phase), expected);
    assert_eq!(phase.items.len(), 4);
    assert_eq!(
        phase
            .items
            .values()
            .map(|item| item.distance)
            .collect::<Vec<_>>(),
        [-8.0, -6.0, -6.0, -4.0]
    );
    assert!(phase.items.values().all(|item| item.batch_range == (0..1)));
    coalesce(&mut phase, water);
    assert_eq!(expanded(&phase), expected);
    assert_eq!(phase.items.len(), 4);
}

#[test]
fn incompatible_draws_and_reversed_or_overlapping_ranges_stay_separate() {
    let (entity, water, other) = fixture();
    for case in 0..9 {
        let mut phase = SortedRenderPhase::default();
        crate::transparent_phase::add(&mut phase, item(entity, water, 0..2, -1.0));
        let mut next = item(entity, water, 2..4, 0.0);
        match case {
            0 => next.pipeline = CachedRenderPipelineId::new(2),
            1 => next.entity = (Entity::PLACEHOLDER, Entity::PLACEHOLDER.into()),
            2 => next.draw_function = other,
            3 => next.indexed = false,
            4 => next.batch_range = 0..2,
            5 => {
                next.sorting_info = TransparentSortingInfo3d::Sorted {
                    mesh_center: bevy::math::Vec3::ZERO,
                    depth_bias: 0.0,
                }
            }
            6 => {
                next.extra_index = PhaseItemExtraIndex::IndirectParametersIndex {
                    range: 1..3,
                    batch_set_index: None,
                }
            }
            7 => {
                next.extra_index = PhaseItemExtraIndex::IndirectParametersIndex {
                    range: 2..2,
                    batch_set_index: None,
                }
            }
            _ => next.extra_index = PhaseItemExtraIndex::None,
        }
        crate::transparent_phase::add(&mut phase, next);
        coalesce(&mut phase, water);
        assert_eq!(phase.items.len(), 2, "case {case}");
    }
    let mut phase = SortedRenderPhase::default();
    crate::transparent_phase::add(&mut phase, item(entity, water, 2..4, -1.0));
    crate::transparent_phase::add(&mut phase, item(entity, water, 0..2, 0.0));
    coalesce(&mut phase, water);
    assert_eq!(
        expanded(&phase),
        [(water, 2), (water, 3), (water, 0), (water, 1)]
    );
    assert_eq!(phase.items.len(), 2);
}

#[test]
fn compacted_transient_items_expire_before_the_next_frame() {
    let (entity, water, _) = fixture();
    let view = RetainedViewEntity::new(entity.into(), None, 0);
    let mut phases = ViewSortedRenderPhases::<Transparent3d>::default();
    phases.prepare_for_new_frame(view);
    let phase = phases.get_mut(&view).unwrap();
    crate::transparent_phase::add(phase, item(entity, water, 0..2, -1.0));
    crate::transparent_phase::add(phase, item(entity, water, 2..4, 0.0));
    coalesce(phase, water);
    assert_eq!(phase.items.len(), 1);
    phases.prepare_for_new_frame(view);
    assert!(phases[&view].items.is_empty());
}

/// Gives neighbouring sections non-contiguous geometry and different metadata slots.
fn surface(x: i32, z: i32, slot: u32) -> GpuChunkAllocation {
    let mut gpu = retirement_test_allocation().gpu;
    gpu.key = SubChunkKey::new(0, x, 3, z);
    gpu.metadata_index = slot;
    gpu.order_independent_liquid = true;
    gpu.water_sheet = Some(plane(15, 227, false));
    let start = slot * 2048;
    gpu.liquid_range = Some(start..start + 1024);
    gpu.liquid_lighting_range = Some(start + 1024..start + 1536);
    gpu
}

/// Packs the inputs that set a top face's exact Y coordinate.
fn plane(block: u8, height: u8, inset: bool) -> WaterSheetPlane {
    let quad = PackedLiquidQuad::try_pack(
        [0, block, 0],
        Face::PositiveY,
        [height; 4],
        0,
        0,
        [0; 2],
        false,
    )
    .unwrap();
    let mut words = quad.words();
    if inset {
        words[2] |= meshing::liquid::LIQUID_TOP_INSET_BIT;
    }
    WaterSheetPlane::from_top(PackedLiquidQuad::try_from_words(words).unwrap())
}

/// Mimics the transient items that survive visibility selection and transparent sorting.
fn queued(draw: DrawFunctionId, count: usize) -> SortedRenderPhase<Transparent3d> {
    let mut phase = SortedRenderPhase::default();
    for i in 0..count {
        let entity = Entity::from_raw_u32(i as u32).unwrap();
        let mut water = item(entity, draw, 0..1, i as f32);
        water.extra_index = PhaseItemExtraIndex::None;
        crate::transparent_phase::add(&mut phase, water);
    }
    phase
}

/// A CPU mirror of the GPU slot, including writes retained between consecutive frames.
struct Ocean {
    draw: DrawFunctionId,
    buffer: BufferId,
    refs: Vec<PackedTransparentDrawRef>,
    writes: Vec<Range<usize>>,
    batches: SheetBatches,
}

impl Ocean {
    /// Reserves room for a fixed number of tiles.
    fn new(tiles: usize) -> Self {
        Self {
            draw: fixture().1,
            buffer: BufferId::new(),
            refs: vec![PackedTransparentDrawRef::default(); tiles * CELLS],
            writes: Vec::new(),
            batches: SheetBatches::default(),
        }
    }

    /// Checks each instanced draw against the addresses of this frame's selected allocations.
    fn frame(&mut self, visible: &[GpuChunkAllocation]) -> Vec<usize> {
        let mut phase = queued(self.draw, visible.len());
        self.writes.clear();
        self.batches.batch(
            &mut phase,
            self.draw,
            |entity| visible.get(entity.index_u32() as usize),
            self.buffer,
            self.refs.len(),
            0,
            &mut TransparentUploadBudget::default(),
            |start, refs| {
                let range = start..start + refs.len();
                self.refs[range.clone()].copy_from_slice(refs);
                self.writes.push(range);
                true
            },
        );
        let mut drawn = Vec::new();
        let mut sizes = Vec::new();
        let address = |gpu: &GpuChunkAllocation| {
            (
                gpu.liquid_range.as_ref().unwrap().start / 4,
                gpu.metadata_index,
            )
        };
        for item in phase.items.values() {
            assert_eq!(item.batch_range, 0..1);
            match &item.extra_index {
                PhaseItemExtraIndex::None => {
                    drawn.push(address(&visible[item.entity.0.index_u32() as usize]));
                    sizes.push(1);
                }
                PhaseItemExtraIndex::IndirectParametersIndex { range, .. } => {
                    sizes.push(range.len());
                    for reference in &self.refs[range.start as usize..range.end as usize] {
                        drawn.push((reference.liquid_record_index(), reference.metadata_index()));
                    }
                }
                _ => panic!("unexpected sheet draw"),
            }
        }
        let mut expected = visible.iter().map(address).collect::<Vec<_>>();
        drawn.sort_unstable();
        expected.sort_unstable();
        assert_eq!(drawn, expected);
        sizes
    }
}

#[test]
fn dense_ocean_keeps_exact_visible_records_and_reuses_uploads_after_turning() {
    let side = SIDE as i32 * 4;
    let mut water = (0..side)
        .flat_map(|z| (0..side).map(move |x| surface(x, z, (x + side * z) as u32)))
        .collect::<Vec<_>>();
    // Simulate a diagonal view whose consecutive keys seldom share an edge.
    water.sort_by_key(|gpu| gpu.key.x + gpu.key.z);
    let mut ocean = Ocean::new(16);
    assert_eq!(water.len(), 1024);
    assert_eq!(ocean.frame(&water), [CELLS; 16]);
    let written: usize = ocean.writes.iter().map(ExactSizeIterator::len).sum();
    assert_eq!(written, water.len());
    water.reverse();
    assert_eq!(ocean.frame(&water), [CELLS; 16]);
    assert!(ocean.writes.is_empty());
    water.retain(|gpu| gpu.key.x < gpu.key.z);
    assert!(ocean.frame(&water).len() < 16);
}

#[test]
fn sheets_share_only_edges_on_the_same_plane() {
    let mut ocean = Ocean::new(4);
    let mut pair = [surface(-8, -8, 1), surface(-7, -8, 2)];
    assert_eq!(ocean.frame(&pair), [2]);
    for other in [
        Some(plane(14, 227, false)),
        Some(plane(15, 226, false)),
        Some(plane(15, 227, true)),
        None,
    ] {
        pair[1].water_sheet = other;
        assert_eq!(ocean.frame(&pair), [1, 1]);
    }
    pair[1] = surface(-7, -8, 2);
    pair[1].key.y += 1;
    assert_eq!(ocean.frame(&pair), [1, 1]);
    pair[1].key.y -= 1;
    pair[1].key.dimension += 1;
    assert_eq!(ocean.frame(&pair), [1, 1]);
    for (a, b) in [((0, 0), (1, 1)), ((7, 0), (0, 1)), ((1, 3), (1, 5))] {
        let separated = [surface(a.0, a.1, 1), surface(b.0, b.1, 2)];
        assert_eq!(ocean.frame(&separated), [1, 1]);
    }
}

#[test]
fn edits_and_unloads_leave_the_other_tiles_addresses_in_place() {
    let mut ocean = Ocean::new(2);
    let mut water = [
        surface(0, 0, 1),
        surface(1, 0, 2),
        surface(8, 0, 3),
        surface(9, 0, 4),
    ];
    assert_eq!(ocean.frame(&water), [2, 2]);
    water[0] = surface(0, 0, 5);
    assert_eq!(ocean.frame(&water), [2, 2]);
    assert_eq!(ocean.writes, std::slice::from_ref(&(CELLS..CELLS + 1)));
    assert_eq!(ocean.frame(&water[1..]), [1, 2]);
    assert!(ocean.writes.is_empty());
    assert_eq!(ocean.frame(&water[2..]), [2]);
    assert!(ocean.writes.is_empty());
    for x in 2..100 {
        let origin = x * SIDE as i32;
        water[0] = surface(origin, 0, 5);
        water[1] = surface(origin + 1, 0, 6);
        assert_eq!(ocean.frame(&water), [2, 2]);
        assert_eq!(ocean.writes, std::slice::from_ref(&(CELLS..CELLS + 2)));
        assert_eq!(ocean.frame(&water[2..]), [2]);
        assert!(ocean.writes.is_empty());
    }
    assert!(ocean.frame(&[]).is_empty());
    assert_eq!(ocean.frame(&water), [2, 2]);
    assert_eq!(ocean.writes.len(), 2);
}

#[test]
fn particle_pipeline_and_non_sheet_draws_split_coplanar_runs() {
    let (_, draw, other) = fixture();
    let mut water = [0, 1, 4, 2, 3].map(|x| surface(x, 0, x as u32));
    let mut batches = SheetBatches::default();
    for case in 0..3 {
        let mut phase = queued(draw, water.len());
        match case {
            0 => phase.items[2].draw_function = other,
            1 => phase.items[2].pipeline = CachedRenderPipelineId::new(2),
            _ => water[2].water_sheet = None,
        }
        batches.batch(
            &mut phase,
            draw,
            |entity| water.get(entity.index_u32() as usize),
            BufferId::new(),
            CELLS,
            0,
            &mut TransparentUploadBudget::default(),
            |_, _| true,
        );
        assert_eq!(phase.items.len(), 3);
        assert_eq!(phase.items[1].entity.0, Entity::from_raw_u32(2).unwrap());
        assert!(matches!(
            phase.items[1].extra_index,
            PhaseItemExtraIndex::None
        ));
        for i in [0, 2] {
            assert!(matches!(
                &phase.items[i].extra_index,
                PhaseItemExtraIndex::IndirectParametersIndex { range, .. } if range.len() == 2
            ));
        }
    }
}

#[test]
fn lost_capacity_failed_writes_and_resets_cannot_reuse_stale_sheet_addresses() {
    let mut ocean = Ocean::new(1);
    let pair = [surface(0, 0, 0), surface(1, 0, 1)];
    assert_eq!(ocean.frame(&pair), [2]);
    ocean.batches.invalidate();
    assert_eq!(ocean.frame(&pair), [2]);
    assert_eq!(ocean.writes, std::slice::from_ref(&(0..2)));
    ocean.buffer = BufferId::new();
    assert_eq!(ocean.frame(&pair), [2]);
    assert_eq!(ocean.writes, std::slice::from_ref(&(0..2)));
    for (sorted, budget, attempts) in [(1, 2, 0), (0, 1, 0), (0, 2, 1)] {
        let mut phase = queued(ocean.draw, 2);
        let mut writes = 0;
        ocean.batches.batch(
            &mut phase,
            ocean.draw,
            |entity| pair.get(entity.index_u32() as usize),
            ocean.buffer,
            CELLS,
            sorted,
            &mut TransparentUploadBudget {
                remaining_refs: budget,
            },
            |_, _| {
                writes += 1;
                false
            },
        );
        assert_eq!(writes, attempts);
        assert_eq!(phase.items.len(), 2);
        assert!(
            phase
                .items
                .values()
                .all(|item| matches!(item.extra_index, PhaseItemExtraIndex::None))
        );
    }
    assert_eq!(ocean.frame(&pair), [2]);
    assert_eq!(ocean.writes, std::slice::from_ref(&(0..2)));
    let mut runtime = TransparentSortRuntime::default();
    runtime.state.sheets = Some(ocean.batches);
    runtime.reset_for_view(None);
    assert!(runtime.state.sheets.is_none());
}
