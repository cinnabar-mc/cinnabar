use super::coverage_tests::{device, meshes, populate};
use super::*;
use far_terrain::{
    HANDOFF_DEPTH_SHIFT, HANDOFF_DIRECTION_SHIFT, HANDOFF_DURATION, HANDOFF_FAR, HANDOFF_NEAR,
    HANDOFF_OVER_NEAR, HANDOFF_STEPS, HANDOFF_YIELDS,
};

const START: Duration = Duration::from_secs(10);

/// Presentation time of an ordered sample within a transition that started at `START`.
fn at(step: u32) -> Duration {
    START + HANDOFF_DURATION * step / HANDOFF_STEPS
}

/// Reads the presentation byte of a column within an uploaded tile.
fn code(resident: &Resident, column: ColumnPos) -> u8 {
    let [x, z] = resident
        .mesh
        .key
        .origin()
        .map(|block| block / far_terrain::COLUMN_SIDE as i32);
    let side = resident.mesh.key.width_blocks() as usize / far_terrain::COLUMN_SIDE;
    resident.presentation[(column.z - z) as usize * side + (column.x - x) as usize]
}

/// Splits a presentation byte into its ordered opacity and depth rank.
fn split(code: u8) -> (u32, u32) {
    let code = u32::from(code) & (HANDOFF_YIELDS - 1);
    (
        code & ((1 << HANDOFF_DEPTH_SHIFT) - 1),
        code >> HANDOFF_DEPTH_SHIFT,
    )
}

/// Whether the shader draws a presentation byte's solid and translucent surfaces at a sample.
fn draws(code: u8, sample: u32) -> (bool, bool) {
    let (code, covered) = (u32::from(code), sample < split(code).0);
    let yields = code & HANDOFF_YIELDS != 0;
    let over_near = code & HANDOFF_OVER_NEAR != 0;
    (covered || yields, !over_near && covered != yields)
}

/// The drawn surfaces over one ordered sample of a column, as `(tile, depth rank)`.
fn drawers(gpu: &FarTerrainGpu, column: ColumnPos, sample: u32) -> Vec<(TileKey, u32)> {
    gpu.resident
        .values()
        .filter(|resident| {
            resident.visible
                && resident.mesh.covers(column)
                && gpu.draws.iter().any(|draw| draw.slot == resident.slot)
        })
        .filter_map(|resident| {
            let (opacity, rank) = split(code(resident, column));
            (sample < opacity).then_some((resident.mesh.key, rank))
        })
        .collect()
}

/// Every ordered sample keeps a drawer, and overlapping drawers never share a depth rank.
fn assert_samples_covered(gpu: &FarTerrainGpu, old: &[Arc<TileMesh>]) {
    for column in old.iter().flat_map(|mesh| mesh.key.columns()) {
        for sample in 0..HANDOFF_STEPS {
            let mut ranks: Vec<_> = drawers(gpu, column, sample)
                .into_iter()
                .map(|(_, rank)| rank)
                .collect();
            assert!(!ranks.is_empty(), "sample {sample} lost {column:?}");
            ranks.sort_unstable();
            ranks.dedup();
            assert_eq!(
                ranks.len(),
                drawers(gpu, column, sample).len(),
                "coplanar drawers over {column:?}"
            );
        }
    }
}

/// A ready replacement fades in ahead of its solid predecessor, which retires only when whole.
#[test]
fn ready_lod_predecessors_stay_drawn_during_ordered_handover() {
    for reverse in [false, true] {
        let (device, queue) = device(256);
        let mut gpu = FarTerrainGpu::new(&device);
        let coarse = meshes([TileKey {
            level: 1,
            x: 0,
            z: 0,
        }]);
        let fine = meshes((0..2).flat_map(|x| (0..2).map(move |z| TileKey { level: 0, x, z })));
        let (old, replacement) = if reverse {
            (fine, coarse)
        } else {
            (coarse, fine)
        };
        assert!(gpu.apply_tiles_at(&device, &queue, &old, Some(START)));
        assert!(gpu.apply_tiles_at(&device, &queue, &replacement, Some(START)));
        for step in 0..HANDOFF_STEPS {
            gpu.advance_handoffs(&device, &queue, at(step));
            assert_samples_covered(&gpu, &old);
            for column in old.iter().flat_map(|mesh| mesh.key.columns()) {
                let outgoing = old.iter().find(|mesh| mesh.covers(column)).unwrap();
                let incoming = replacement.iter().find(|mesh| mesh.covers(column)).unwrap();
                assert_eq!(
                    split(code(&gpu.resident[&outgoing.key], column)),
                    (HANDOFF_STEPS, 0)
                );
                assert_eq!(
                    split(code(&gpu.resident[&incoming.key], column)),
                    (step, 1),
                    "incoming draws its revealed samples just ahead of the predecessor"
                );
            }
        }
        assert!(gpu.advance_handoffs(&device, &queue, at(HANDOFF_STEPS)));
        assert!(old.iter().all(|mesh| !gpu.resident.contains_key(&mesh.key)));
        assert_samples_covered(&gpu, &replacement);
        assert_eq!(gpu.draws.len(), replacement.len());
        let (_, uploads) = render_scene::runtime_profile_uploads::measure(|| {
            gpu.advance_handoffs(&device, &queue, at(HANDOFF_STEPS) + HANDOFF_DURATION);
        });
        assert_eq!(uploads, (0, 0), "a settled transition stops writing");
    }
}

/// Tiles whose quads are all but one translucent.
fn wet(keys: impl IntoIterator<Item = TileKey>) -> Vec<Arc<TileMesh>> {
    let mut tiles = meshes(keys);
    for mesh in &mut tiles {
        let mesh = Arc::get_mut(mesh).unwrap();
        mesh.quads = vec![mesh.quads[0]; 3].into_boxed_slice();
        mesh.translucent = 2;
    }
    tiles
}

/// Two tiles' water never blends over one sample while a level change fades, and the solid
/// predecessor still stays whole.
#[test]
fn level_changes_draw_water_once_per_sample() {
    let (device, queue) = device(256);
    let mut gpu = FarTerrainGpu::new(&device);
    let coarse = wet([TileKey {
        level: 1,
        x: 0,
        z: 0,
    }]);
    let fine = wet((0..2).flat_map(|x| (0..2).map(move |z| TileKey { level: 0, x, z })));
    assert!(gpu.apply_tiles_at(&device, &queue, &coarse, Some(START)));
    assert!(gpu.apply_tiles_at(&device, &queue, &fine, Some(START)));
    let columns: Vec<_> = coarse[0].key.columns().collect();
    for step in 0..=HANDOFF_STEPS {
        gpu.advance_handoffs(&device, &queue, at(step));
        for &column in &columns {
            for sample in 0..HANDOFF_STEPS {
                let drawn = gpu
                    .resident
                    .values()
                    .filter(|resident| resident.visible && resident.mesh.covers(column))
                    .map(|resident| {
                        let drawn = draws(code(resident, column), sample);
                        if resident.mesh.key == coarse[0].key {
                            assert!(drawn.0, "the predecessor's bed stays whole");
                        }
                        usize::from(drawn.1)
                    });
                assert_eq!(drawn.sum::<usize>(), 1, "step {step}, sample {sample}");
            }
        }
        if step == HANDOFF_STEPS / 2 {
            let (steady, handoff) = batches(&gpu, true);
            assert!(steady.contains(&coarse[0].key), "yielding ranks nothing");
            assert_eq!(handoff.len(), fine.len());
        }
    }
    assert!(!gpu.resident.contains_key(&coarse[0].key));
}

/// Near water is drawn whole until its column has changed hands, so far water waits for it both
/// ways instead of doubling it.
#[test]
fn far_water_waits_while_near_water_is_drawn() {
    let (device, queue) = device(4);
    let mut gpu = FarTerrainGpu::new(&device);
    let tile = wet([TileKey {
        level: 1,
        x: 0,
        z: 0,
    }]);
    populate(&mut gpu, &device, &queue, &tile);
    let mut columns = tile[0].key.columns();
    let (changing, settled) = (columns.next().unwrap(), columns.next().unwrap());
    for direction in [HANDOFF_NEAR, HANDOFF_FAR] {
        for step in 0..HANDOFF_STEPS {
            let packed = direction << HANDOFF_DIRECTION_SHIFT | step;
            gpu.publish_handoffs(
                &device,
                &queue,
                std::iter::once((changing, packed)),
                at(step),
            );
            let resident = &gpu.resident[&tile[0].key];
            for sample in 0..HANDOFF_STEPS {
                assert!(!draws(code(resident, changing), sample).1);
                assert!(draws(code(resident, settled), sample).1);
            }
        }
    }
    gpu.publish_handoffs(&device, &queue, std::iter::empty(), at(HANDOFF_STEPS));
    assert!(draws(code(&gpu.resident[&tile[0].key], changing), 0).1);
}

/// Reselecting the predecessor mid-fade commits nothing that leaves a sample uncovered.
#[test]
fn reversing_a_started_lod_fade_keeps_every_ordered_sample_covered() {
    let (device, queue) = device(256);
    let mut gpu = FarTerrainGpu::new(&device);
    let old = meshes([TileKey {
        level: 1,
        x: 0,
        z: 0,
    }]);
    let replacement = meshes((0..2).flat_map(|x| (0..2).map(move |z| TileKey { level: 0, x, z })));
    gpu.apply_tiles_at(&device, &queue, &old, Some(START));
    gpu.apply_tiles_at(&device, &queue, &replacement, Some(START));
    gpu.advance_handoffs(&device, &queue, at(HANDOFF_STEPS / 2));
    assert_samples_covered(&gpu, &old);
    gpu.apply_tiles_at(&device, &queue, &old, Some(at(HANDOFF_STEPS / 2)));
    assert_samples_covered(&gpu, &old);
    gpu.advance_handoffs(&device, &queue, at(HANDOFF_STEPS * 3));
    assert_samples_covered(&gpu, &old);
    assert_eq!(gpu.resident.len(), old.len());
}

/// A coarse tile and its four finer replacements, `offset` coarse tiles along x.
fn split_at(offset: i32) -> (Vec<Arc<TileMesh>>, Vec<Arc<TileMesh>>) {
    let coarse = meshes([TileKey {
        level: 1,
        x: offset,
        z: 0,
    }]);
    let fine = meshes((0..2).flat_map(|x| {
        (0..2).map(move |z| TileKey {
            level: 0,
            x: offset * 2 + x,
            z,
        })
    }));
    (coarse, fine)
}

/// Keys drawn by the steady and handoff pipelines when every tile is in view.
fn batches(gpu: &FarTerrainGpu, compiled: bool) -> (HashSet<TileKey>, HashSet<TileKey>) {
    let (mut steady, mut handoff) = (Vec::new(), Vec::new());
    gpu.batch_draws(|_| true, &mut steady, compiled.then_some(&mut handoff));
    assert_eq!(steady.len() + handoff.len(), gpu.draws.len());
    let keys = |draws: Vec<FarDraw>| draws.iter().map(|draw| draw.key).collect();
    (keys(steady), keys(handoff))
}

/// Only tiles drawn ahead of their predecessor leave the early-depth pipeline, for a level
/// change and for a near/far change alike.
#[test]
fn settled_tiles_keep_the_steady_pipeline_beside_a_fade() {
    let (device, queue) = device(256);
    let mut gpu = FarTerrainGpu::new(&device);
    let (coarse, fine) = split_at(0);
    let (settled, _) = split_at(8);
    let keys = |tiles: &[Arc<TileMesh>]| -> HashSet<_> { tiles.iter().map(|m| m.key).collect() };
    let scene = |tiles: &[Arc<TileMesh>]| [tiles, settled.as_slice()].concat();
    gpu.apply_tiles_at(&device, &queue, &scene(&coarse), Some(START));
    assert!(batches(&gpu, true).1.is_empty());

    gpu.apply_tiles_at(&device, &queue, &scene(&fine), Some(START));
    gpu.advance_handoffs(&device, &queue, at(HANDOFF_STEPS / 2));
    let (steady, handoff) = batches(&gpu, true);
    assert_eq!(handoff, keys(&fine));
    assert_eq!(steady, keys(&scene(&coarse)));
    assert!(
        batches(&gpu, false).1.is_empty(),
        "steady covers every tile until the handoff pipeline compiles"
    );
    gpu.advance_handoffs(&device, &queue, at(HANDOFF_STEPS));
    assert_eq!(batches(&gpu, true), (keys(&scene(&fine)), HashSet::new()));

    let column = settled[0].key.columns().next().unwrap();
    let code = HANDOFF_FAR << HANDOFF_DIRECTION_SHIFT | 1;
    gpu.publish_handoffs(
        &device,
        &queue,
        std::iter::once((column, code)),
        at(HANDOFF_STEPS),
    );
    assert_eq!(batches(&gpu, true), (keys(&fine), keys(&settled)));
    gpu.publish_handoffs(&device, &queue, std::iter::empty(), at(HANDOFF_STEPS));
    assert!(batches(&gpu, true).1.is_empty());
}

/// A selection change elsewhere neither ends nor restarts a fade; one over it ends it.
#[test]
fn unrelated_fades_continue_when_the_selection_changes() {
    let (device, queue) = device(256);
    let mut gpu = FarTerrainGpu::new(&device);
    let (first, first_fine) = split_at(0);
    let (second, second_fine) = split_at(8);
    let concat = |a: &[Arc<TileMesh>], b: &[Arc<TileMesh>]| [a, b].concat();
    gpu.apply_tiles_at(&device, &queue, &concat(&first, &second), Some(START));
    gpu.apply_tiles_at(&device, &queue, &concat(&first_fine, &second), Some(START));
    let half = HANDOFF_STEPS / 2;
    gpu.advance_handoffs(&device, &queue, at(half));

    let next = concat(&first_fine, &second_fine);
    gpu.apply_tiles_at(&device, &queue, &next, Some(at(half)));
    assert_samples_covered(&gpu, &concat(&first, &second));
    let column = first[0].key.columns().next().unwrap();
    let incoming = first_fine.iter().find(|mesh| mesh.covers(column)).unwrap();
    assert_eq!(
        split(code(&gpu.resident[&incoming.key], column)),
        (half, 1),
        "the first fade keeps its progress"
    );
    assert!(gpu.advance_handoffs(&device, &queue, at(HANDOFF_STEPS)));
    assert!(!gpu.resident.contains_key(&first[0].key));
    assert!(
        gpu.resident.contains_key(&second[0].key),
        "the second fade started later"
    );

    // Dropping the second area's replacements ends its fade at once.
    gpu.apply_tiles_at(&device, &queue, &first_fine, Some(at(HANDOFF_STEPS)));
    assert!(gpu.tile_handoffs.is_empty());
    assert!(!gpu.resident.contains_key(&second[0].key));
}

/// Geometry replaced by proven air fades out instead of vanishing in one frame.
#[test]
fn proven_empty_replacement_fades_its_predecessor_out() {
    let (device, queue) = device(4);
    let mut gpu = FarTerrainGpu::new(&device);
    let old = meshes([TileKey {
        level: 2,
        x: 0,
        z: 0,
    }]);
    populate(&mut gpu, &device, &queue, &old);
    let column = old[0].key.columns().next().unwrap();
    gpu.set_empty_coverage(Some(&old[0].key.columns().collect()));
    assert!(gpu.apply_tiles_at(&device, &queue, &[], Some(START)));
    for step in 0..HANDOFF_STEPS {
        gpu.advance_handoffs(&device, &queue, at(step));
        assert_eq!(
            split(code(&gpu.resident[&old[0].key], column)),
            (HANDOFF_STEPS - step, 0)
        );
        assert_eq!(gpu.draws.len(), 1);
    }
    gpu.advance_handoffs(&device, &queue, at(HANDOFF_STEPS));
    assert!(gpu.draws.is_empty());
    assert!(gpu.covers_column(column));
}

/// Near/far changes reach every far tile over the column, ahead of near terrain's depth.
#[test]
fn near_and_far_changes_order_far_samples_ahead_of_near_terrain() {
    let (device, queue) = device(4);
    let mut gpu = FarTerrainGpu::new(&device);
    let tile = meshes([TileKey {
        level: 1,
        x: 0,
        z: 0,
    }]);
    populate(&mut gpu, &device, &queue, &tile);
    let mut columns = tile[0].key.columns();
    let (changing, steady) = (columns.next().unwrap(), columns.next().unwrap());
    for (direction, shown) in [
        (HANDOFF_NEAR, (|step| step) as fn(u32) -> u32),
        (HANDOFF_FAR, |step| HANDOFF_STEPS - step),
    ] {
        for step in 0..HANDOFF_STEPS {
            let packed = direction << HANDOFF_DIRECTION_SHIFT | step;
            gpu.publish_handoffs(
                &device,
                &queue,
                std::iter::once((changing, packed)),
                at(step),
            );
            let resident = &gpu.resident[&tile[0].key];
            assert_eq!(split(code(resident, changing)), (shown(step), 2));
            assert_eq!(split(code(resident, steady)), (HANDOFF_STEPS, 0));
        }
    }
    gpu.publish_handoffs(&device, &queue, std::iter::empty(), at(HANDOFF_STEPS));
    assert_eq!(
        split(code(&gpu.resident[&tile[0].key], changing)),
        (HANDOFF_STEPS, 0)
    );
}

/// The render system starts tile fades on the extracted frame clock, not instantly.
#[test]
fn far_preparation_fades_on_the_frame_clock() {
    use bevy::{ecs::system::RunSystemOnce, prelude::World};
    let (device, queue) = device(256);
    let mut world = World::new();
    world.insert_resource(FarTerrainGpu::new(&device));
    world.insert_resource(device);
    world.insert_resource(queue);
    let mut time = Time::<()>::default();
    time.advance_to(START);
    world.insert_resource(time);
    let coarse = meshes([TileKey {
        level: 1,
        x: 0,
        z: 0,
    }]);
    let fine = meshes((0..2).flat_map(|x| (0..2).map(move |z| TileKey { level: 0, x, z })));
    world.insert_resource(FarTerrainScene {
        tiles: coarse.clone().into(),
        ..Default::default()
    });
    world.run_system_once(prepare_far_terrain).unwrap();
    world.resource_mut::<FarTerrainScene>().tiles = fine.clone().into();
    world.run_system_once(prepare_far_terrain).unwrap();
    assert!(
        world
            .resource::<FarTerrainGpu>()
            .resident
            .contains_key(&coarse[0].key)
    );
    assert_samples_covered(world.resource::<FarTerrainGpu>(), &coarse);
    world.resource_mut::<Time>().advance_to(at(HANDOFF_STEPS));
    world.run_system_once(prepare_far_terrain).unwrap();
    let gpu = world.resource::<FarTerrainGpu>();
    assert!(!gpu.resident.contains_key(&coarse[0].key));
    assert_eq!(gpu.draws.len(), fine.len());
}

/// Evaluates a parsed scalar shader expression over the function's arguments.
fn scalar(
    function: &naga::Function,
    expression: naga::Handle<naga::Expression>,
    arguments: &[f32],
) -> f32 {
    use naga::{BinaryOperator, Expression, Literal, MathFunction};
    let value = |expression| scalar(function, expression, arguments);
    match function.expressions[expression] {
        Expression::Literal(Literal::F32(literal)) => literal,
        Expression::FunctionArgument(index) => arguments[index as usize],
        Expression::Binary { op, left, right } => match op {
            BinaryOperator::Subtract => value(left) - value(right),
            BinaryOperator::Multiply => value(left) * value(right),
            BinaryOperator::Divide => value(left) / value(right),
            _ => panic!("unsupported depth operator {op:?}"),
        },
        Expression::Math {
            fun: MathFunction::Max,
            arg,
            arg1: Some(other),
            ..
        } => value(arg).max(value(other)),
        ref other => panic!("unsupported depth expression {other:?}"),
    }
}

/// A fading tile stays behind an occluder one block closer, yet ahead of its coplanar predecessor.
#[test]
fn depth_ranks_move_a_bounded_number_of_blocks_at_every_distance() {
    let source = crate::shader_source::standalone(include_str!("../far_terrain.wesl"), &[]);
    let module = naga::front::wgsl::parse_str(&source).expect("far terrain shader parses");
    let (_, function) = module
        .functions
        .iter()
        .find(|(_, function)| function.name.as_deref() == Some("nearer_depth"))
        .expect("fragment depth helper");
    let result = function
        .body
        .iter()
        .find_map(|statement| match statement {
            naga::Statement::Return { value } => *value,
            _ => None,
        })
        .expect("depth return value");
    let near = render_api::CAMERA_NEAR_PLANE_BLOCKS;
    let ranked = |depth: f32, rank: u32| {
        let blocks = rank as f32 * far_terrain::HANDOFF_RANK_BLOCKS;
        scalar(function, result, &[depth, near, blocks])
    };
    for distance in [2.0_f32, 16.0, 512.0, 4080.0] {
        let depth = near / distance;
        assert_eq!(
            ranked(depth, 0),
            depth,
            "unranked surfaces keep their depth"
        );
        // Single-precision depth resolves about a thousandth of a block at 4,080 blocks.
        let rounding = distance * f32::EPSILON * 4.0;
        for rank in 1..=handoff::MAX_RANK {
            let biased = ranked(depth, rank);
            assert!(
                biased > ranked(depth, rank - 1),
                "rank {rank} ties at {distance} blocks"
            );
            let moved = distance - near / biased;
            assert!(
                moved <= 0.1 + rounding,
                "rank {rank} moved {moved} blocks at {distance}"
            );
            assert!(
                biased < near / (distance - 1.0),
                "rank {rank} drew over an occluder one block closer at {distance}"
            );
        }
    }
    assert_eq!(
        ranked(1.0, handoff::MAX_RANK),
        1.0,
        "clamped at the near plane"
    );
}

/// Only the transition pipeline replaces fragment depth, so settled frames keep early depth, and
/// blended surfaces test against solid depth without hiding what is behind them.
#[test]
fn pipelines_write_only_the_depth_they_need() {
    let (device, _) = device(4);
    let gpu = FarTerrainGpu::new(&device);
    let source = crate::shader_source::standalone(include_str!("../far_terrain.wesl"), &[]);
    let module = naga::front::wgsl::parse_str(&source).expect("far terrain shader parses");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    for pass in [
        FarPass::Steady,
        FarPass::Solid,
        FarPass::Fading,
        FarPass::Translucent { gamma: false },
        FarPass::Translucent { gamma: true },
    ] {
        let descriptor = pipeline_descriptor(
            gpu.layout.clone(),
            render_scene::SCENE_COLOR_FORMAT,
            1,
            pass,
        );
        let fragment = descriptor.fragment.unwrap();
        let blends = matches!(pass, FarPass::Translucent { .. });
        assert_eq!(
            fragment.targets[0].as_ref().unwrap().blend.is_some(),
            blends
        );
        let depth = descriptor.depth_stencil.unwrap();
        assert_eq!(depth.depth_write_enabled, Some(!blends), "{pass:?}");
        assert_eq!(depth.depth_compare, Some(CompareFunction::GreaterEqual));
        let name = fragment.entry_point.unwrap();
        let (index, entry) = module
            .entry_points
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.name == name)
            .expect("pipeline entry point");
        if pass == FarPass::Solid {
            assert!(!info.get_entry_point(index).may_kill);
        }
        let output = entry.function.result.as_ref().expect("fragment output");
        let is_depth = |binding: Option<&naga::Binding>| {
            matches!(
                binding,
                Some(naga::Binding::BuiltIn(naga::BuiltIn::FragDepth))
            )
        };
        let writes_depth = is_depth(output.binding.as_ref())
            || matches!(
                &module.types[output.ty].inner,
                naga::TypeInner::Struct { members, .. }
                    if members.iter().any(|member| is_depth(member.binding.as_ref()))
            );
        assert_eq!(writes_depth, pass == FarPass::Fading);
    }
}

#[test]
fn solid_tiles_are_nearest_first_and_exclude_unranked_fades_and_coarse_masks() {
    let (device, queue) = device(16);
    let mut gpu = FarTerrainGpu::new(&device);
    let keys = [5, 0, -2].map(|x| TileKey { level: 0, x, z: 0 });
    let tiles = meshes(keys);
    assert!(gpu.apply_tiles(&device, &queue, &tiles));
    let mut steady = gpu.draws.clone();
    let mut solid = Vec::new();
    gpu.split_solid(&mut steady, &mut solid, Vec3::ZERO);
    assert!(steady.is_empty());
    assert_eq!(
        solid.iter().map(|d| d.key).collect::<Vec<_>>(),
        [keys[1], keys[2], keys[0]]
    );
    gpu.resident.get_mut(&keys[1]).unwrap().settled = false;
    let mut steady = gpu.draws.clone();
    solid.clear();
    gpu.split_solid(&mut steady, &mut solid, Vec3::ZERO);
    assert_eq!(steady.len(), 1);
    assert_eq!(steady[0].key, keys[1]);
    let mask = NearMask::around([0, 0], 8, 2, []);
    let coarse = TileKey {
        level: 1,
        ..keys[1]
    };
    assert!(!views::vertex_mask_suffices(coarse, Some(&mask)));
    assert!(!views::vertex_mask_suffices(coarse, None));
    assert!(views::vertex_mask_suffices(
        TileKey { x: -3, ..coarse },
        Some(&mask)
    ));
    assert!(views::vertex_mask_suffices(keys[1], Some(&mask)));
}

/// Unrelated resident terrain adds no column-sized allocation to an empty handoff.
#[test]
fn lod_fade_cost_is_independent_of_unrelated_coverage() {
    let measure = |unrelated: i32| {
        let (device, queue) = device(16);
        let mut gpu = FarTerrainGpu::new(&device);
        let mut tiles = meshes((1..=unrelated).map(|x| TileKey {
            level: LEVEL_COUNT - 1,
            x,
            z: 0,
        }));
        let old = TileKey {
            level: 0,
            x: 0,
            z: 0,
        };
        tiles.extend(meshes([old]));
        populate(&mut gpu, &device, &queue, &tiles);
        tiles.pop();
        gpu.set_empty_coverage(Some(&old.columns().collect()));
        assert!(gpu.apply_tiles_at(&device, &queue, &tiles, Some(START)));
        gpu.advance_handoffs(&device, &queue, at(1));
        let before = test_alloc::thread_allocated_bytes();
        gpu.advance_handoffs(&device, &queue, at(2));
        test_alloc::thread_allocated_bytes() - before
    };
    let (alone, crowded) = (measure(0), measure(6));
    eprintln!("fade allocations: alone {alone}, crowded {crowded}");
    assert!(crowded <= alone + 1024);
}

/// A quantized step changes one presentation byte per column and leaves RGB alone.
#[test]
fn lod_fade_uploads_only_presentation() {
    let (device, queue) = device(4);
    let mut gpu = FarTerrainGpu::new(&device);
    let old = TileKey {
        level: 0,
        x: 0,
        z: 0,
    };
    populate(&mut gpu, &device, &queue, &meshes([old]));
    let fading = |gpu: &FarTerrainGpu| {
        let mut draws = Vec::new();
        gpu.batch_draws(|_| true, &mut draws, None);
        assert_eq!(draws.len(), 1);
        draws[0].fading
    };
    assert!(!fading(&gpu));
    gpu.set_empty_coverage(Some(&old.columns().collect()));
    assert!(gpu.apply_tiles_at(&device, &queue, &[], Some(START)));
    let (_, writes) = render_scene::runtime_profile_uploads::measure(|| {
        gpu.advance_handoffs(&device, &queue, at(1));
    });
    assert!(fading(&gpu));
    assert_eq!(writes, (1, old.columns().count() as u64));
}
