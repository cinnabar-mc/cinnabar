//! Far terrain runs in the Overworld and the End, each with its own cache, and never in the
//! Nether.

use super::tests::{far_terrain_app, flat};
use super::*;
use bevy::prelude::{App, Mut};
use far_terrain::{
    ColumnSpan, ColumnSummary, FACE_DOWN, FarQuad, MaterialId, NamespaceKey,
    config::WORLD_PROBE_COLUMNS,
};
use protocol::{END_DIMENSION_ID, NETHER_DIMENSION_ID, OVERWORLD_DIMENSION_ID};
use std::collections::BTreeSet;

/// Top and bottom faces of [`island`]. The bottom would pass for ground cut short.
const ISLAND: [i16; 2] = [96, 32];

/// A column of one island, deeper than ground is followed.
fn island() -> EncodedSummary {
    let [top, bottom] = ISLAND;
    let span = ColumnSpan {
        min_y: bottom,
        max_y: top - 1,
        material: MaterialId::from_network_hash(1),
        ..ColumnSpan::default()
    };
    ColumnSummary::from_fn(|_, _| [span]).encode()
}

fn with_stream<T>(app: &mut App, run: impl FnOnce(&mut WorldStream) -> T) -> T {
    let mut world = app.world_mut().resource_mut::<ClientWorld>();
    run(world.stream.as_mut().unwrap())
}

fn change_dimension(app: &mut App, sequence: u64, dimension: i32) {
    with_stream(app, |stream| {
        stream
            .submit(
                sequence,
                protocol::WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
                    dimension,
                    ..Default::default()
                }),
            )
            .unwrap();
        assert_eq!(stream.current_dimension(), dimension);
    });
}

/// Commits a column with one solid section, which near terrain has not drawn.
fn load_column(app: &mut App, sequence: u64, dimension: i32) {
    let sections = protocol::vanilla_dimension_range(dimension)
        .unwrap()
        .sub_chunk_count;
    let mut payload = vec![9, 1, 0, 1, 2, 1, 0];
    payload.extend(std::iter::repeat_n(0xff, sections - 1));
    payload.push(0);
    with_stream(app, |stream| {
        stream
            .submit(
                sequence,
                protocol::WorldEvent::LevelChunk(protocol::LevelChunkEvent {
                    dimension,
                    x: 2,
                    z: 0,
                    mode: protocol::LevelChunkMode::Inline { count: 1 },
                    payload,
                }),
            )
            .unwrap();
        test_time::eventually("the column commits", || {
            stream.poll([0.0; 3], 0);
            stream.loaded_column_count() == 1
        });
        assert!(!stream.all_loaded_near_drawn());
    });
}

/// Admits the columns that identify a fixture world.
fn admit_probes(app: &mut App, dimension: i32, summary: &EncodedSummary) {
    let now = Instant::now();
    let mut far = app.world_mut().resource_mut::<FarTerrain>();
    for x in 0..WORLD_PROBE_COLUMNS as i32 {
        far.cache
            .admit(dimension, ColumnPos::new(x, 0), summary.clone(), now);
    }
}

fn namespace(app: &App) -> Option<NamespaceKey> {
    app.world().resource::<FarTerrain>().cache.namespace()
}

/// Requires that nothing is extracted, cached, selected or drawn.
fn assert_inactive(app: &mut App) {
    with_stream(app, |stream| {
        assert!(!stream.far_terrain_enabled());
        assert!(stream.far_summaries_idle());
        assert_eq!(stream.full_detail_radius(), None);
    });
    let scene = app.world().resource::<FarTerrainScene>();
    assert!(scene.tiles.is_empty());
    assert!(scene.target.is_none());
    let mut far = app.world_mut().resource_mut::<FarTerrain>();
    assert!(far.published.is_none() && far.drain_since.is_none());
    assert!(far.cache.namespace().is_none());
    assert!(far.cache.store().is_empty());
}

/// Names of the namespace directories under `root` and how many region files they hold.
fn cached(root: &std::path::Path) -> (Vec<String>, usize) {
    let list = |path: &std::path::Path| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() || path.extension().is_some_and(|ext| ext == "lod"))
            .collect()
    };
    let namespaces: Vec<_> = list(root).iter().flat_map(|server| list(server)).collect();
    let regions = namespaces.iter().map(|path| list(path).len()).sum();
    let names = namespaces
        .iter()
        .filter_map(|path| Some(path.file_name()?.to_str()?.to_owned()))
        .collect();
    (names, regions)
}

/// The Nether meshes its loaded columns in full and never touches the cache.
#[test]
fn the_nether_produces_no_far_terrain() {
    let dimension = NETHER_DIMENSION_ID;
    let root = tempfile::tempdir().unwrap();
    let mut app = far_terrain_app(64);
    app.insert_resource(FarTerrain::new(Some(root.path().to_owned())));
    change_dimension(&mut app, 1, dimension);
    app.update();
    load_column(&mut app, 2, dimension);
    for _ in 0..4 {
        with_stream(&mut app, |stream| {
            stream.poll([0.0; 3], 0);
        });
        app.update();
        assert_inactive(&mut app);
    }
    app.world().resource::<FarTerrain>().cache.sync();
    assert_eq!(cached(root.path()), (Vec::new(), 0));
}

/// A Nether visit hides the Overworld's far terrain at once, and returning finds its cache.
#[test]
fn returning_from_the_nether_restores_the_overworld_cache() {
    let root = tempfile::tempdir().unwrap();
    let distant = ColumnPos::new(30, 0);
    let mut app = far_terrain_app(64);
    app.insert_resource(FarTerrain::new(Some(root.path().to_owned())));
    app.update();
    admit_probes(&mut app, OVERWORLD_DIMENSION_ID, &flat(64));
    app.world_mut().resource_mut::<FarTerrain>().cache.admit(
        OVERWORLD_DIMENSION_ID,
        distant,
        flat(96),
        Instant::now(),
    );
    test_time::eventually("the Overworld draws far terrain", || {
        app.update();
        namespace(&app).is_some() && !app.world().resource::<FarTerrainScene>().tiles.is_empty()
    });
    let overworld = namespace(&app).unwrap();

    // The column arrives before the first Nether frame, while extraction is still on.
    change_dimension(&mut app, 1, NETHER_DIMENSION_ID);
    load_column(&mut app, 2, NETHER_DIMENSION_ID);
    app.update();
    assert_inactive(&mut app);
    test_time::eventually("the Overworld's last writes land", || {
        {
            let mut far = app.world_mut().resource_mut::<FarTerrain>();
            far.cache.flush_all();
            far.cache.sync();
        }
        app.update();
        assert_inactive(&mut app);
        cached(root.path()).1 > 0
    });
    assert_eq!(
        cached(root.path()).0,
        [overworld.directory()],
        "the Nether reserved no namespace"
    );

    change_dimension(&mut app, 3, OVERWORLD_DIMENSION_ID);
    app.update();
    assert!(with_stream(&mut app, |stream| stream.far_terrain_enabled()));
    assert!(app.world().resource::<FarTerrainScene>().tiles.is_empty());
    assert_eq!(namespace(&app), None, "resolved again from new probes");
    admit_probes(&mut app, OVERWORLD_DIMENSION_ID, &flat(64));
    test_time::eventually("the cached Overworld is drawn again", || {
        app.update();
        let restored = {
            let mut far = app.world_mut().resource_mut::<FarTerrain>();
            far.cache.store().contains(distant)
        };
        restored && !app.world().resource::<FarTerrainScene>().tiles.is_empty()
    });
    assert_eq!(namespace(&app), Some(overworld));
    let mut far = app.world_mut().resource_mut::<FarTerrain>();
    assert_eq!(
        far.cache.store().encoded(distant).unwrap().hash,
        flat(96).hash
    );
}

/// The End draws its islands to their undersides from its own cache, and neither dimension ever
/// shows the other's columns.
#[test]
fn the_end_is_drawn_and_cached_apart_from_the_overworld() {
    let root = tempfile::tempdir().unwrap();
    let distant = ColumnPos::new(30, 0);
    let mut app = far_terrain_app(64);
    app.insert_resource(FarTerrain::new(Some(root.path().to_owned())));
    app.update();
    let visit = |app: &mut App, dimension: i32, summary: EncodedSummary| {
        let mut far = app.world_mut().resource_mut::<FarTerrain>();
        assert!(!far.cache.store().contains(distant), "from elsewhere");
        far.cache
            .admit(dimension, distant, summary.clone(), Instant::now());
        assert!(app.world().resource::<FarTerrainScene>().tiles.is_empty());
        admit_probes(app, dimension, &summary);
        test_time::eventually("the dimension draws far terrain", || {
            app.update();
            let tiles = &app.world().resource::<FarTerrainScene>().tiles;
            namespace(app).is_some() && tiles.iter().any(|tile| !tile.quads.is_empty())
        });
        namespace(app).unwrap()
    };
    let overworld = visit(&mut app, OVERWORLD_DIMENSION_ID, flat(96));

    change_dimension(&mut app, 1, END_DIMENSION_ID);
    app.update();
    assert!(with_stream(&mut app, |stream| stream.far_terrain_enabled()));
    let end = visit(&mut app, END_DIMENSION_ID, island());
    assert_eq!(
        [overworld.dimension, end.dimension],
        [OVERWORLD_DIMENSION_ID, END_DIMENSION_ID]
    );
    let undersides: BTreeSet<i16> = app
        .world()
        .resource::<FarTerrainScene>()
        .tiles
        .iter()
        .flat_map(|tile| tile.quads.iter().map(|&quad| FarQuad::unpack(quad)))
        .filter(|quad| quad.face == FACE_DOWN)
        .map(|quad| quad.top)
        .collect();
    assert_eq!(undersides, BTreeSet::from([ISLAND[1]]));

    let mut far = app.world_mut().resource_mut::<FarTerrain>();
    far.cache.finish();
    let names: BTreeSet<String> = cached(root.path()).0.into_iter().collect();
    assert_eq!(
        names,
        BTreeSet::from([overworld.directory(), end.directory()])
    );
}

/// Disconnecting before the first Nether frame does not summarise the Nether.
#[test]
fn leaving_from_the_nether_retires_no_summaries() {
    let mut app = far_terrain_app(64);
    app.update();
    change_dimension(&mut app, 1, NETHER_DIMENSION_ID);
    load_column(&mut app, 2, NETHER_DIMENSION_ID);
    app.world_mut()
        .resource_scope(|world, mut far: Mut<FarTerrain>| {
            let mut world = world.resource_mut::<ClientWorld>();
            let stream = world.stream.as_mut().unwrap();
            assert!(stream.far_terrain_enabled());
            far.retire_stream(stream);
            assert!(far.retiring.is_empty());
        });
}
