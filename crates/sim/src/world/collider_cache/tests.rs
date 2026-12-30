use super::*;
use crate::ActorCollider;
use world::{BlockUpdate, ChunkKey, SubChunkKey};

const AIR: u32 = 0;
const CUBE: u32 = 1;
const SLAB: u32 = 2;
const FENCE: u32 = 3;
/// Placed in the world without being registered.
const UNKNOWN: u32 = 9;
const REACH: Vec3 = Vec3::new(1.5, 1.25, 1.5);

fn boxed(min: [f64; 3], max: [f64; 3]) -> Aabb {
    Aabb::new(
        Vec3::new(min[0], min[1], min[2]),
        Vec3::new(max[0], max[1], max[2]),
    )
}

fn place(store: &mut ChunkStore, [x, y, z]: [i32; 3], id: u32) {
    let local = [x, y, z].map(|value| value.rem_euclid(16) as u8);
    store
        .update_block(
            SubChunkKey::new(0, x >> 4, y >> 4, z >> 4),
            BlockUpdate::new(local[0], local[1], local[2], 0, id),
            AIR,
        )
        .unwrap();
}

/// A cube, a slab and a fence taller than its cell in a row that crosses a column boundary.
fn fixture() -> (ChunkStore, CollisionRegistry) {
    let mut registry = CollisionRegistry::new();
    registry.register(AIR, []).unwrap();
    for (id, shape) in [
        (CUBE, boxed([0.0; 3], [1.0; 3])),
        (SLAB, boxed([0.0; 3], [1.0, 0.5, 1.0])),
        (FENCE, boxed([0.375, 0.0, 0.375], [0.625, 1.5, 0.625])),
    ] {
        registry.register(id, [shape]).unwrap();
    }
    let mut store = ChunkStore::new();
    for x in -1..=1 {
        for z in -1..=1 {
            store.mark_chunk_loaded(ChunkKey::new(0, x, z)).unwrap();
        }
    }
    place(&mut store, [-1, 4, 3], CUBE);
    place(&mut store, [0, 4, 3], SLAB);
    place(&mut store, [1, 4, 3], FENCE);
    (store, registry)
}

fn plain<'a>(store: &'a ChunkStore, registry: &'a CollisionRegistry) -> PaletteWorld<'a> {
    PaletteWorld::new(store, registry, 0, Default::default())
}

/// Every collider a cached visit reports.
fn cached(
    world: &PaletteWorld<'_>,
    query: Aabb,
    cache: &mut ColliderCache,
) -> Result<Vec<Aabb>, WorldQueryError> {
    let mut found = Vec::new();
    world.visit_colliders_cached(query, REACH, cache, &mut |shape| {
        found.push(shape);
        ControlFlow::Continue(())
    })?;
    Ok(found)
}

fn direct(world: &PaletteWorld<'_>, query: Aabb) -> Result<Vec<Aabb>, WorldQueryError> {
    world.collision_boxes(query).map(|boxes| boxes.value)
}

// A visit that breaks at once answers "is anything here" exactly as an empty box list does.
#[test]
fn visits_match_collision_boxes_and_stop_at_the_first_collider() {
    let (store, registry) = fixture();
    let world = plain(&store, &registry);
    let mut cache = ColliderCache::default();
    for (query, expected) in [
        // Air, and air above the slab's partial shape inside its own cell.
        (boxed([4.2, 8.0, 4.2], [4.8, 8.9, 4.8]), 0),
        (boxed([0.2, 4.6, 3.2], [0.8, 4.9, 3.8]), 0),
        (boxed([1.0, 4.0, 3.0], [1.3, 4.9, 3.9]), 0),
        // Inside the cube, the slab, and the fence where it leaves its cell.
        (boxed([-0.8, 4.2, 3.2], [-0.2, 4.8, 3.8]), 1),
        (boxed([0.2, 4.4, 3.2], [0.8, 4.9, 3.8]), 1),
        (boxed([1.4, 5.2, 3.4], [1.6, 5.4, 3.6]), 1),
        // Touching faces do not collide.
        (boxed([-0.8, 5.0, 3.2], [-0.2, 5.8, 3.8]), 0),
        // Several blocks across the column boundary.
        (boxed([-0.5, 4.1, 3.1], [1.5, 4.4, 3.9]), 3),
        // A point has no volume to collide.
        (boxed([-0.5, 4.5, 3.5], [-0.5, 4.5, 3.5]), 0),
    ] {
        let boxes = direct(&world, query).unwrap();
        assert_eq!(boxes.len(), expected, "{query:?}");
        assert_eq!(cached(&world, query, &mut cache).unwrap(), boxes);
        let mut visited = Vec::new();
        let mut first = |shape: Aabb| {
            visited.push(shape);
            ControlFlow::Break(())
        };
        world.visit_colliders(query, &mut first).unwrap();
        world
            .visit_colliders_cached(query, REACH, &mut cache, &mut first)
            .unwrap();
        let first_box: Vec<_> = boxes.first().copied().into_iter().collect();
        assert_eq!(visited, [first_box.clone(), first_box].concat());
    }
}

// Terrain behind the first collider must not be read once the answer is known.
#[test]
fn a_break_leaves_later_cells_unread() {
    let (mut store, registry) = fixture();
    place(&mut store, [1, 4, 3], UNKNOWN);
    let world = plain(&store, &registry);
    let query = boxed([-0.5, 4.1, 3.1], [1.5, 4.4, 3.9]);
    assert!(matches!(
        world.collision_boxes(query),
        Err(WorldQueryError::UnknownRuntimeId { .. })
    ));
    let mut visits = 0;
    world
        .visit_colliders(query, &mut |_| {
            visits += 1;
            ControlFlow::Break(())
        })
        .unwrap();
    assert_eq!(visits, 1);
}

#[test]
fn nearby_queries_share_one_scan_until_their_columns_or_shapes_change() {
    let (mut store, mut registry) = fixture();
    let mut cache = ColliderCache::default();
    let mut check = |store: &ChunkStore, registry: &CollisionRegistry, scans: u64| {
        let world = plain(store, registry);
        for step in 0..20 {
            let x = 4.5 + f64::from(step) * 0.05;
            let query = boxed([x, 4.0, 5.0], [x + 0.5, 4.9, 5.5]);
            assert_eq!(
                cached(&world, query, &mut cache).unwrap(),
                direct(&world, query).unwrap()
            );
        }
        assert_eq!(cache.palette_scans(), scans);
    };
    check(&store, &registry, 1);
    check(&store, &registry, 1);
    // A change in a column the scan never read keeps it.
    place(&mut store, [-8, 4, 5], CUBE);
    check(&store, &registry, 1);
    place(&mut store, [5, 4, 5], CUBE);
    check(&store, &registry, 2);
    place(&mut store, [5, 4, 5], SLAB);
    check(&store, &registry, 3);
    // An edit in place keeps the registry's identity but not its shapes.
    registry
        .register(SLAB, [boxed([0.0; 3], [0.25; 3])])
        .unwrap();
    check(&store, &registry, 4);
}

#[test]
fn unavailable_terrain_within_reach_only_fails_queries_that_need_it() {
    let (mut store, registry) = fixture();
    place(&mut store, [6, 4, 3], UNKNOWN);
    let mut cache = ColliderCache::default();
    let near = boxed([3.2, 4.0, 3.2], [3.8, 4.9, 3.8]);
    let touching = boxed([5.2, 4.0, 3.2], [5.8, 4.9, 3.8]);
    {
        let world = plain(&store, &registry);
        assert_eq!(cached(&world, near, &mut cache), Ok(Vec::new()));
        assert_eq!(
            cached(&world, touching, &mut cache),
            direct(&world, touching)
        );
        assert!(cached(&world, touching, &mut cache).is_err());
    }
    place(&mut store, [6, 4, 3], AIR);
    assert_eq!(
        cached(&plain(&store, &registry), touching, &mut cache),
        Ok(Vec::new())
    );
    store.evict_chunk(ChunkKey::new(0, 0, 0));
    assert_eq!(
        cached(&plain(&store, &registry), touching, &mut cache),
        Err(WorldQueryError::UnloadedChunk(ChunkKey::new(0, 0, 0)))
    );
}

// Actors and query-shaped boundaries move without a column revision, so they skip the cache.
#[test]
fn worlds_with_more_than_stored_terrain_are_read_directly() {
    let (store, registry) = fixture();
    let mut cache = ColliderCache::default();
    let query = boxed([4.0, 8.0, 4.0], [5.0, 9.0, 5.0]);
    let actor = ActorCollider {
        bounds: query,
        collidable: true,
        stackable: false,
        falling_block: false,
        ejection_limit: [0.0; 3],
    };
    let world = plain(&store, &registry);
    assert_eq!(cached(&world, query, &mut cache), Ok(Vec::new()));
    let solid = plain(&store, &registry).with_actor_colliders(vec![actor]);
    assert_eq!(cached(&solid, query, &mut cache), Ok(vec![query]));
    assert_eq!(cached(&world, query, &mut cache), Ok(Vec::new()));
    assert_eq!(cache.palette_scans(), 1);
}

#[test]
fn direct_fallback_survives_unrelated_writes_until_missing_terrain_arrives() {
    let (mut store, registry) = fixture();
    let missing = ChunkKey::new(0, 1, 0);
    store.evict_chunk(missing);
    let query = boxed([14.1, 4.1, 3.1], [14.9, 4.9, 3.9]);
    let mut cache = ColliderCache::default();
    for id in [SLAB, CUBE, AIR] {
        place(&mut store, [-8, 4, 3], id);
        let world = plain(&store, &registry);
        assert_eq!(cached(&world, query, &mut cache), direct(&world, query));
        assert_eq!(cache.palette_scans(), 1);
    }
    store.mark_chunk_loaded(missing).unwrap();
    let world = plain(&store, &registry);
    assert_eq!(cached(&world, query, &mut cache), direct(&world, query));
    assert_eq!(cache.palette_scans(), 2);
    assert!(!cache.scans[0].direct);
}

#[test]
fn dense_sections_keep_direct_order_across_borders_and_reuse_scan_storage() {
    let (mut store, registry) = fixture();
    for x in -1..=1 {
        store
            .commit_sub_chunk(
                SubChunkKey::new(0, x, 0, 0),
                world::SubChunk::from_runtime_ids(&[CUBE; world::BLOCKS_PER_SUB_CHUNK]),
            )
            .unwrap();
    }
    let world = plain(&store, &registry);
    let mut cache = ColliderCache::default();
    let mut first = None;
    for x in [-1, 3, 7, 11, 15] {
        let query = boxed([x as f64 + 0.5, 3.5, 3.5], [x as f64 + 1.5, 4.5, 4.5]);
        assert!(world.confined(registry.query_bounds(query).unwrap()));
        assert_eq!(cached(&world, query, &mut cache), direct(&world, query));
        let storage = cache.scans[0].colliders.as_ptr();
        if x == -1 {
            first = Some(storage);
        }
        if x == 15 {
            assert_eq!(first, Some(storage));
        }
    }
}
