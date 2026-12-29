//! Compares the ray's shared reads against re-reading the world for every halo cell.

use std::collections::{BTreeMap, BTreeSet};

use super::{super::section::SectionCache, *};
use crate::CollisionIdSpace;
use scene::{Random, Scene, SceneIds};

mod scene;

type Traced = Result<Option<BlockHit>, WorldQueryError>;

/// The trace of [`PaletteWorld::trace_block_segment`] with every halo cell of every traversed
/// cell looked up on its own.
pub(in crate::world) fn trace_without_sharing(
    world: &PaletteWorld<'_>,
    origin: Vec3,
    direction: Vec3,
    max_distance: f64,
    expected: Option<&WorldCollisionIdentity>,
    prefix: Option<f64>,
) -> Traced {
    let ray = FloatRay::new(origin, direction, max_distance);
    let mut state = TraversalState::new(origin, direction, max_distance)?;
    let mut inspected = BTreeSet::new();
    let mut revisions = BTreeMap::new();
    let mut best = None;
    let eyes = state.cell;
    let mut cells = vec![eyes];
    loop {
        for cell in cells {
            let [x, y, z] = world.registry.selection_ray_halo();
            for x in x.0..=x.1 {
                for y in y.0..=y.1 {
                    for z in z.0..=z.1 {
                        let block = checked_offset(cell, [x, y, z])?;
                        if inspected.insert(block) {
                            inspect(
                                world,
                                block,
                                (ray, direction),
                                block == eyes,
                                expected,
                                &mut revisions,
                                &mut best,
                            )?;
                        }
                    }
                }
            }
        }
        let next = state.next_crossing();
        if best
            .as_ref()
            .is_some_and(|hit: &Candidate| crossing_order(hit.fraction, next).is_lt())
            || next > 1.0
            || prefix.is_some_and(|limit| ray.distance(ray.point(next)) > limit)
        {
            break;
        }
        cells = state.advance(next)?.collect();
        cells.push(state.cell);
    }
    let Some(best) = best.filter(|hit| prefix.is_none_or(|limit| hit.distance <= limit)) else {
        return Ok(None);
    };
    Ok(Some(BlockHit {
        block_pos: best.block_pos,
        face: best.face,
        hit_local: best.hit_local,
        hit_world: best.hit_world,
        runtime_id: best.runtime_id,
        distance: best.distance,
        identity: WorldCollisionIdentity::new(world.registry.identity(), revisions.into_values())?,
        overlay: best.overlay,
    }))
}

/// Reads one cell's revision, layers, shapes and overlays straight from the store.
fn inspect(
    world: &PaletteWorld<'_>,
    block: [i32; 3],
    (ray, direction): (FloatRay, Vec3),
    around_eyes: bool,
    expected: Option<&WorldCollisionIdentity>,
    revisions: &mut BTreeMap<ChunkKey, ChunkCollisionRevision>,
    best: &mut Option<Candidate>,
) -> Result<(), WorldQueryError> {
    let column = |[x, _, z]: [i32; 3]| ChunkKey::new(world.dimension, x >> 4, z >> 4);
    world.inspect_pick_revision(column(block), expected, revisions)?;
    let offset = Vec3::new(block[0].into(), block[1].into(), block[2].into());
    let layers = if world.pick_context.liquids {
        usize::MAX
    } else {
        1
    };
    let mut section = SectionCache::default();
    let blocks = section.get(
        world,
        ::world::SubChunkKey::new(world.dimension, block[0] >> 4, block[1] >> 4, block[2] >> 4),
    );
    if around_eyes && let Some(liquid) = world.liquid_around_eyes(block, blocks.flatten(), ray) {
        if best
            .as_ref()
            .is_none_or(|previous| candidate_precedes(&liquid, previous))
        {
            *best = Some(liquid);
        }
        return Ok(());
    }
    for runtime_id in world.layers_at(block, &mut section)?.iter().take(layers) {
        let physics = world
            .registry
            .physics(runtime_id)
            .ok_or(WorldQueryError::UnknownRuntimeId { runtime_id, block })?;
        if !world.may_pick(physics) {
            continue;
        }
        if let Some(owner) = world.actor_selection_owner(block, physics)? {
            world.inspect_pick_revision(column(owner), expected, revisions)?;
        }
        let shapes = if physics.pick_shapes.is_some() {
            world.selection_shapes_with_lookup(block, physics, |neighbour| {
                world.inspect_pick_revision(column(neighbour), expected, revisions)?;
                world.primary_runtime_id(neighbour)
            })?
        } else {
            world.block_collision_shapes(block, physics, Aabb::new(offset, offset + Vec3::ONE))?
        };
        for (shape_index, shape) in shapes.iter().enumerate() {
            let moved = physics.shape_offset(block);
            if (0..3).any(|axis| shape.min[axis] == shape.max[axis]) {
                continue;
            }
            let Some((fraction, distance, face, point)) =
                ray_union_box(ray, direction, shape.translated(moved), &shapes, moved)
            else {
                continue;
            };
            let local = point - offset;
            let candidate = Candidate {
                block_pos: block,
                face,
                hit_local: Vec3::new(
                    local.x.clamp(0.0, 1.0),
                    local.y.clamp(0.0, 1.0),
                    local.z.clamp(0.0, 1.0),
                ),
                hit_world: point,
                runtime_id,
                distance,
                fraction,
                shape_index,
                overlay: None,
            };
            if best
                .as_ref()
                .is_none_or(|previous| candidate_precedes(&candidate, previous))
            {
                *best = Some(candidate);
            }
        }
    }
    let chunk = world.store.chunk(column(block));
    chunk.map_or(Ok(()), |chunk| {
        world.inspect_overlays(block, chunk, (ray, direction), best)
    })
}

/// Counts what the compared rays met, so the scene cannot silently lose a case.
#[derive(Debug, Default)]
struct Met {
    hits: usize,
    misses: usize,
    overlays: usize,
    unloaded: usize,
    stale: usize,
    unregistered: usize,
    blocks: BTreeSet<u32>,
}

/// Compares `rays` random rays on the current state of `scene`.
fn compare(scene: &Scene, space: CollisionIdSpace, random: &mut Random, rays: u32, met: &mut Met) {
    let ids = SceneIds(space);
    let mut retained: Option<WorldCollisionIdentity> = None;
    for _ in 0..rays {
        let context = scene::context(random);
        let world = || {
            PaletteWorld::new(&scene.store, &scene.registry, 0, context).with_cell_overlays(&ids)
        };
        let (origin, direction, reach) = scene::ray(random);
        let direction = validate_ray(origin, direction, reach).unwrap();
        let prefix = (random.below(3) == 0).then(|| f64::from(random.below(48)) / 8.0);
        let expected = retained.as_ref().filter(|_| random.below(4) == 0);
        let trace = |world: &PaletteWorld<'_>| {
            world.trace_block_segment(origin, direction, reach, expected, prefix)
        };
        let reference = |world: &PaletteWorld<'_>| {
            trace_without_sharing(world, origin, direction, reach, expected, prefix)
        };
        let palette = world();
        let traced = trace(&palette);
        if !palette.liquid_sensitive() {
            let mut alternate = world();
            alternate.pick_context.liquids = !context.liquids;
            assert_eq!(traced, trace(&alternate));
        }
        assert_eq!(
            traced,
            reference(&world()),
            "{origin:?} {direction:?} {reach}"
        );
        assert_eq!(world().observe(trace), world().observe(reference));
        match traced {
            Ok(Some(hit)) => {
                met.hits += 1;
                met.overlays += usize::from(hit.overlay.is_some());
                met.blocks.insert(hit.runtime_id);
                retained = Some(hit.identity);
            }
            Ok(None) => met.misses += 1,
            Err(WorldQueryError::UnloadedChunk(_)) => met.unloaded += 1,
            Err(WorldQueryError::StaleCollisionIdentity { .. }) => met.stale += 1,
            Err(WorldQueryError::UnknownRuntimeId { .. }) => met.unregistered += 1,
            Err(error) => panic!("unexpected {error}"),
        }
    }
}

/// Sharing one ray's reads returns the hit, identity and error of reading every cell, before and
/// after edits, actor changes and piston motion.
#[test]
fn shared_reads_match_reading_every_cell_across_edits() {
    for space in [CollisionIdSpace::Sequential, CollisionIdSpace::Hashed] {
        let mut random = Random(17);
        let mut scene = Scene::new(space, &mut random);
        let mut met = Met::default();
        for tick in 1..=30 {
            for _ in 0..40 {
                scene.edit(&mut random);
            }
            scene.store.set_simulation_tick(tick).unwrap();
            compare(&scene, space, &mut random, 120, &mut met);
        }
        for _ in 0..100 {
            scene.place_unregistered(&mut random);
        }
        compare(&scene, space, &mut random, 200, &mut met);
        assert!(met.hits > 300 && met.misses > 50, "{met:?}");
        assert!(
            met.overlays > 0 && met.unloaded > 50 && met.stale > 0 && met.unregistered > 0,
            "{met:?}"
        );
        assert!(met.blocks.len() > 15, "{met:?}");
    }
}
