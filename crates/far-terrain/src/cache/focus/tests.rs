use super::super::admission_tests::{resolved_cache, surface};
use super::*;

/// Cached regions are read outward from the player, however few reads fit at a time.
#[test]
fn cached_regions_are_read_nearest_first() {
    let root = tempfile::tempdir().unwrap();
    let (mut cache, _) = resolved_cache(root.path(), 42);
    let center = ColumnPos::new(5 * REGION_SIDE + 3, 20 - 2 * REGION_SIDE);
    cache.set_focus(center, 4 * REGION_SIDE);
    let mut order = Vec::new();
    loop {
        cache.sync();
        let before = order.len();
        order.extend(
            cache
                .disk
                .as_ref()
                .unwrap()
                .events()
                .filter_map(|event| match event {
                    crate::DiskEvent::Loaded { region, .. } => Some(region),
                    _ => None,
                }),
        );
        if order.len() == before {
            break;
        }
        cache.request_focus();
    }
    assert_eq!(order.len(), 9 * 9);
    assert_eq!(order[0], RegionPos::of(center));
    assert!(order.is_sorted_by_key(|region| region.distance_squared(center)));
}

/// Whatever order reads arrive in, memory keeps the regions nearest the player.
#[test]
fn cached_reads_never_displace_nearer_terrain() {
    let column = Versioned {
        version: 1,
        summary: surface(64),
    };
    let first = |region: i32| ColumnPos::new(region * REGION_SIDE, 0);
    let mut probe = SummaryStore::new(usize::MAX);
    probe.admit_versioned(first(0), column.clone());
    let mut store = SummaryStore::new(probe.bytes() * 2);
    for centre in [0, 10] {
        store.set_centre(first(centre));
        for offset in [3, 0, 2, 1] {
            store.admit_cached(first(centre + offset), column.clone());
        }
        assert_eq!(store.len(), 2);
        assert!((centre..centre + 2).all(|region| store.contains(first(region))));
    }
}

/// Columns on disk in each region of [`crowded_cache`]; the rest are free for live writes.
const CROWDED_COLUMNS: u16 = 512;

/// A cache with nothing read yet and memory for half the columns of the 5×5 regions on disk
/// around `center`. One more row of regions lies on disk to the east.
fn crowded_cache(root: &std::path::Path, center: ColumnPos) -> FarTerrainCache {
    let (mut cache, namespace) = resolved_cache(root, 42);
    let column = Versioned {
        version: 1,
        summary: surface(64),
    };
    let mut probe = SummaryStore::new(usize::MAX);
    probe.admit_versioned(center, column.clone());
    cache.set_memory_budget(probe.bytes() * usize::from(CROWDED_COLUMNS) * 25 / 2);
    let columns: Vec<_> = (0..CROWDED_COLUMNS)
        .map(|slot| (slot, column.clone()))
        .collect();
    let disk = cache.disk.as_ref().unwrap();
    let middle = RegionPos::of(center);
    for x in middle.x - 2..=middle.x + 3 {
        for z in middle.z - 2..=middle.z + 2 {
            assert!(disk.write(namespace, RegionPos { x, z }, columns.clone()));
        }
    }
    cache.sync();
    cache.disk.as_ref().unwrap().events().for_each(drop);
    cache
}

/// A [`crowded_cache`] that has finished reading around `center`.
fn settled_cache(root: &std::path::Path, center: ColumnPos, now: Instant) -> FarTerrainCache {
    let mut cache = crowded_cache(root, center);
    cache.set_focus(center, 2 * REGION_SIDE);
    settle(&mut cache, now);
    cache
}

fn poll_times(cache: &mut FarTerrainCache, times: usize, now: Instant) {
    for _ in 0..times {
        cache.sync();
        cache.poll(now);
    }
}

/// Polls long enough to read every region of a [`crowded_cache`] focus twice.
fn settle(cache: &mut FarTerrainCache, now: Instant) {
    let columns = 2 * 25 * usize::from(CROWDED_COLUMNS);
    let polls = columns.div_ceil(crate::config::SUMMARY_COLUMNS_PER_UPDATE);
    poll_times(cache, polls, now);
}

/// How many columns of the 3×3 regions around `center` memory lacks.
fn missing_nearby(cache: &FarTerrainCache, center: ColumnPos) -> usize {
    let middle = RegionPos::of(center);
    (middle.x - 1..=middle.x + 1)
        .flat_map(|x| (middle.z - 1..=middle.z + 1).map(move |z| RegionPos { x, z }))
        .flat_map(|region| (0..CROWDED_COLUMNS).map(move |slot| region.column(slot)))
        .filter(|pos| !cache.store.contains(*pos))
        .count()
}

/// Distant terrain that did not fit is not read again in place of the nearest, neither while
/// the cache loads nor once live columns take more of its memory.
#[test]
fn full_memory_keeps_the_nearest_cached_terrain() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let center = ColumnPos::new(0, 16);
    let mut cache = settled_cache(root.path(), center, now);
    assert_eq!(missing_nearby(&cache, center), 0);
    let farthest = RegionPos { x: 2, z: 2 }.column(CROWDED_COLUMNS - 1);
    assert!(!cache.store.contains(farthest), "memory holds about half");
    for x in 0..REGION_SIDE {
        cache.set_focus(ColumnPos::new(x, 16), 2 * REGION_SIDE);
        for z in 16..REGION_SIDE {
            cache.admit(0, ColumnPos::new(x, z), surface(90), now);
        }
        for _ in 0..4 {
            cache.sync();
            cache.poll(now);
        }
    }
    assert_eq!(missing_nearby(&cache, center), 0);
}

/// Terrain dropped while it was distant is read again once the player comes nearer.
#[test]
fn entering_a_region_reads_dropped_terrain_again() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let center = ColumnPos::new(16, 16);
    let mut cache = settled_cache(root.path(), center, now);
    let next = ColumnPos::new(center.x + REGION_SIDE, center.z);
    assert_ne!(missing_nearby(&cache, next), 0, "some were too far to keep");
    cache.set_focus(next, 2 * REGION_SIDE);
    settle(&mut cache, now);
    assert_eq!(missing_nearby(&cache, next), 0);
}

/// Turning back across a region border while its reads are still arriving costs no nearby terrain.
#[test]
fn stepping_back_across_a_border_keeps_the_nearest_terrain() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let center = ColumnPos::new(16, 16);
    let mut cache = settled_cache(root.path(), center, now);
    let next = ColumnPos::new(center.x + REGION_SIDE, center.z);
    cache.set_focus(next, 2 * REGION_SIDE);
    poll_times(&mut cache, 10, now);
    assert!(cache.pending_event.is_some(), "reads are still arriving");
    cache.set_focus(center, 2 * REGION_SIDE);
    settle(&mut cache, now);
    assert_eq!(missing_nearby(&cache, center), 0);
    cache.sync();
    assert!(cache.pending_event.is_none());
    assert_eq!(cache.disk.as_ref().unwrap().events().count(), 0);
}

/// Crossing a region border before the first load finishes loads the new surroundings in full.
#[test]
fn crossing_a_border_during_the_first_load_keeps_the_nearest_terrain() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let center = ColumnPos::new(16, 16);
    let mut cache = crowded_cache(root.path(), center);
    cache.set_focus(center, 2 * REGION_SIDE);
    poll_times(&mut cache, 10, now);
    assert!(cache.pending_event.is_some(), "reads are still arriving");
    let next = ColumnPos::new(center.x + REGION_SIDE, center.z);
    cache.set_focus(next, 2 * REGION_SIDE);
    settle(&mut cache, now);
    assert_eq!(missing_nearby(&cache, next), 0);
}
