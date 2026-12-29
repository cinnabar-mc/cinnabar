use super::*;
use crate::{MaterialId, SurfaceColumn, Versioned};

/// Tiles built as they are dispatched, for the next update to collect.
fn inline_tiles() -> FarTiles {
    FarTiles::new(MAX_TILE_BUILDS, |build| {
        let (results, tile) = build.run();
        let _ = results.send(tile);
    })
}

/// Ground that is nothing but its height.
fn flat() -> ColumnSummary {
    ColumnSummary::flat(64, MaterialId::UNKNOWN)
}

/// The same ground as the mesher reads it.
fn flat_surface() -> SurfaceColumn {
    SurfaceColumn::flat(64, [80; 3])
}

/// A level-four tile and all of its halo, with shared flat encodings.
fn full_tile() -> (TileKey, SummaryStore) {
    let key = TileKey {
        level: LEVEL_COUNT - 1,
        x: 0,
        z: 0,
    };
    let side = key.width_blocks() as usize / COLUMN_SIDE + 2;
    let encoded = flat().encode();
    let mut store = SummaryStore::new(usize::MAX);
    for index in 0..side * side {
        store.admit_versioned(
            ColumnPos::new((index % side) as i32 - 1, (index / side) as i32 - 1),
            Versioned {
                version: 1,
                summary: encoded.clone(),
            },
        );
    }
    (key, store)
}

/// Even the first level-four tile must carry its remaining halo lookups into later updates.
#[test]
fn gathering_counts_every_halo_lookup_and_resumes() {
    let (key, mut store) = full_tile();
    let mut tiles = inline_tiles();
    tiles.selected.insert(key, Tile::default());
    let now = Instant::now();
    for frame in 1..=4 {
        tiles.update(&mut store, now);
        let gather = tiles
            .gathering
            .as_ref()
            .expect("large tile still gathering");
        assert_eq!(gather.next, frame * TILE_BUILD_COLUMNS_PER_UPDATE);
        assert_eq!(gather.columns.len(), gather.next);
        for (pos, encoded) in &gather.columns {
            assert!(Arc::ptr_eq(
                &encoded.bytes,
                &store.encoded(*pos).unwrap().bytes
            ));
        }
        assert!(!tiles.ready(ColumnPos::new(0, 0)));
    }
    tiles.update(&mut store, now);
    assert!(tiles.gathering.is_none());
    test_time::eventually("gathered tile builds", || {
        tiles.update(&mut store, now);
        tiles.ready(ColumnPos::new(0, 0))
    });
}

/// Builds run only where the owner sends them, and no more at once than its workers allow.
#[test]
fn builds_wait_for_the_given_executor() {
    let (queue, queued) = unbounded();
    let mut tiles = FarTiles::new(2, move |build| {
        let _ = queue.send(build);
    });
    let mut store = SummaryStore::new(usize::MAX);
    let keys = [0, 1, 2].map(|x| TileKey { level: 0, x, z: 0 });
    for key in keys {
        tiles.selected.insert(key, Tile::default());
        for pos in key.columns() {
            store.admit(pos, &flat());
        }
    }
    let ready = |tiles: &FarTiles| {
        keys.map(|key| tiles.ready(key.columns().next().unwrap()))
            .into_iter()
            .filter(|ready| *ready)
            .count()
    };
    let now = Instant::now();
    for _ in 0..3 {
        tiles.update(&mut store, now);
    }
    assert_eq!(queued.len(), 2, "the third waits for a free worker");
    assert_eq!(ready(&tiles), 0, "nothing else built them");
    for built in 1..=keys.len() {
        let (results, tile) = queued.try_recv().unwrap().run();
        results.send(tile).unwrap();
        tiles.update(&mut store, now);
        assert_eq!(ready(&tiles), built);
    }
    assert!(queued.is_empty());
}

/// Retained bytes stop gathering before the column cap, without repeating earlier lookups.
#[test]
fn gathering_also_limits_retained_bytes() {
    let (key, store) = full_tile();
    let bytes = store.encoded(ColumnPos::new(-1, -1)).unwrap().bytes.len();
    let mut gather = Gathering {
        key,
        token: 1,
        next: 0,
        columns: Vec::new(),
    };
    assert!(!gather.advance(&store, &mut SummaryBudget::new(100, 2 * bytes)));
    assert_eq!(gather.next, 2);
    assert!(!gather.advance(&store, &mut SummaryBudget::new(100, bytes)));
    assert_eq!(gather.next, 3);
}

/// Resuming a snapshot preserves exactly the grid, edge and colour inputs of a full gather.
#[test]
fn resumed_gathers_preserve_the_mesh() {
    let (key, store) = full_tile();
    let mut gather = Gathering {
        key,
        token: 1,
        next: 0,
        columns: Vec::new(),
    };
    while !gather.advance(&store, &mut SummaryBudget::new(700, usize::MAX)) {}
    let palette = SurfacePalette::default();
    let mut resolver = SurfaceResolver::new(&palette);
    let mut surface =
        |encoded: &EncodedSummary| resolver.column(&ColumnSummary::decode(&encoded.bytes).unwrap());
    let decoded = gather
        .columns
        .into_iter()
        .map(|(pos, encoded)| (pos, surface(&encoded)));
    let resumed = mesh_tile(&TileGrid::reduce(key, decoded));
    let [x, z] = key.origin().map(|block| block / COLUMN_SIDE as i32);
    let side = key.width_blocks() / COLUMN_SIDE as i32;
    let expected: Vec<_> = (z - 1..=z + side)
        .flat_map(|cz| (x - 1..=x + side).map(move |cx| ColumnPos::new(cx, cz)))
        .map(|pos| (pos, surface(store.encoded(pos).unwrap())))
        .collect();
    let expected = mesh_tile(&TileGrid::build(key, &expected));
    assert_eq!(resumed.quads, expected.quads);
    assert_eq!(resumed.colours, expected.colours);
    assert_eq!(
        (resumed.min_y, resumed.max_y),
        (expected.min_y, expected.max_y)
    );
}

/// Missing halo entries still consume work, while an empty tile needs no surface allocation.
#[test]
fn empty_gathers_are_bounded_and_finish_without_a_grid() {
    let key = TileKey {
        level: LEVEL_COUNT - 1,
        x: 0,
        z: 0,
    };
    let mut tiles = inline_tiles();
    tiles.selected.insert(key, Tile::default());
    let mut store = SummaryStore::new(0);
    let now = Instant::now();
    for _ in 0..4 {
        tiles.update(&mut store, now);
        assert!(!tiles.ready(ColumnPos::new(0, 0)));
    }
    tiles.update(&mut store, now);
    assert!(
        !tiles.ready(ColumnPos::new(0, 0)),
        "missing summaries are not empty evidence"
    );
    assert_eq!(tiles.empty_columns().count(), 0);
    let mesh = tiles.selected[&key].mesh.as_ref().unwrap();
    assert!(mesh.quads.is_empty() && mesh.colours.is_empty());
    assert_eq!((mesh.min_y, mesh.max_y), (0, 0));
}

/// Editing an already gathered column keeps the snapshot unready until its replacement builds.
#[test]
fn edits_during_gathering_are_not_reported_ready() {
    let (key, mut store) = full_tile();
    let mut tiles = inline_tiles();
    tiles.selected.insert(key, Tile::default());
    let now = Instant::now();
    tiles.update(&mut store, now);
    let pos = ColumnPos::new(0, 0);
    store.admit(pos, &ColumnSummary::default());
    tiles.mark_changed(&[pos]);
    for _ in 0..4 {
        tiles.update(&mut store, now);
    }
    test_time::eventually("dirty snapshot finishes", || {
        tiles.update(&mut store, now);
        tiles.selected[&key].mesh.is_some()
    });
    assert!(!tiles.ready(pos));
    let later = now + TILE_REBUILD_INTERVAL;
    test_time::eventually("latest summary rebuilds", || {
        tiles.update(&mut store, later);
        tiles.ready(pos)
    });
}

/// Clearing a namespace abandons partial gathering without reserving a worker slot.
#[test]
fn clearing_abandons_partial_gathers() {
    let (key, mut store) = full_tile();
    let mut tiles = inline_tiles();
    tiles.selected.insert(key, Tile::default());
    tiles.update(&mut store, Instant::now());
    tiles.clear();
    assert!(tiles.gathering.is_none());
    assert_eq!(tiles.in_flight, 0);
}

/// A missing or corrupt interior remains unknown even when another decoded summary is empty.
#[test]
fn empty_summary_evidence_is_limited_to_its_decoded_column() {
    let key = TileKey {
        level: 0,
        x: 0,
        z: 0,
    };
    let known = ColumnPos::new(0, 0);
    let corrupt = ColumnPos::new(1, 0);
    let missing = ColumnPos::new(2, 0);
    let mismatched_hash = ColumnPos::new(3, 0);
    let mut store = SummaryStore::new(usize::MAX);
    store.admit(known, &ColumnSummary::default());
    store.admit(ColumnPos::new(-1, 0), &ColumnSummary::default());
    store.admit_versioned(
        corrupt,
        Versioned {
            version: 1,
            summary: EncodedSummary {
                hash: 42,
                bytes: Arc::from([255_u8]),
            },
        },
    );
    let mut invalid = ColumnSummary::default().encode();
    invalid.hash ^= 1;
    store.admit_versioned(
        mismatched_hash,
        Versioned {
            version: 1,
            summary: invalid,
        },
    );
    let mut tiles = inline_tiles();
    tiles.selected.insert(key, Tile::default());
    let now = Instant::now();
    test_time::eventually("partial empty tile builds", || {
        tiles.update(&mut store, now);
        tiles.selected[&key].mesh.is_some()
    });
    assert!(tiles.ready(known));
    assert!(!tiles.ready(corrupt));
    assert!(!tiles.ready(missing));
    assert!(!tiles.ready(mismatched_hash));
    assert_eq!(tiles.empty_columns().collect::<Vec<_>>(), [known]);
    let mesh = tiles.ready_mesh(known).unwrap();
    assert!(mesh.quads.is_empty());
    assert!(!mesh.covers(corrupt) && !mesh.covers(missing));
}

/// Partial rebuilds retain the visible fallback both at the same key and across LOD changes.
#[test]
fn incomplete_summaries_cannot_retire_visible_coverage() {
    for split in [false, true] {
        let old_key = TileKey {
            level: 1,
            x: 0,
            z: 0,
        };
        let columns: Vec<_> = old_key.columns().collect();
        let solid = flat();
        let mut store = SummaryStore::new(usize::MAX);
        for &column in &columns {
            store.admit(column, &solid);
        }
        let mut tiles = inline_tiles();
        tiles.selected.insert(old_key, Tile::default());
        let now = Instant::now();
        test_time::eventually("original solid coverage builds", || {
            tiles.update(&mut store, now);
            tiles.ready(columns[0])
        });
        let old = tiles.drawn()[0].clone();
        if split {
            tiles.selected.clear();
            for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                tiles
                    .selected
                    .insert(TileKey { level: 0, x, z }, Tile::default());
            }
            tiles.retire(old.clone());
        }
        store = SummaryStore::new(usize::MAX);
        store.admit(columns[0], &ColumnSummary::default());
        tiles.mark_changed(&columns);
        let later = now + TILE_REBUILD_INTERVAL;
        test_time::eventually("partial replacements finish", || {
            tiles.update(&mut store, later);
            tiles
                .selected
                .values()
                .all(|tile| tile.mesh.is_some() && tile.building.is_none() && !tile.dirty)
        });
        assert_eq!(tiles.drawn(), [old]);
        assert!(columns.iter().all(|column| !tiles.ready(*column)));
        assert_eq!(tiles.empty_columns().count(), 0);
        for &column in &columns {
            store.admit(column, &ColumnSummary::default());
        }
        tiles.mark_changed(&columns);
        let later = later + TILE_REBUILD_INTERVAL;
        test_time::eventually("complete empty replacements retire the fallback", || {
            tiles.update(&mut store, later);
            columns.iter().all(|column| tiles.ready(*column))
        });
        assert!(tiles.drawn().is_empty());
        assert_eq!(
            tiles
                .empty_columns()
                .collect::<std::collections::BTreeSet<_>>(),
            columns.iter().copied().collect()
        );
    }
}

/// A partial parent cannot hide itself behind one child after retiring another child.
#[test]
fn partial_coarsening_keeps_all_children_drawn() {
    let parent = TileKey {
        level: 1,
        x: 0,
        z: 0,
    };
    let children: [TileKey; 4] = std::array::from_fn(|index| TileKey {
        level: parent.level - 1,
        x: parent.x * 2 + (index % 2) as i32,
        z: parent.z * 2 + (index / 2) as i32,
    });
    let solid = flat_surface();
    for empty in [false, true] {
        let mut tiles = inline_tiles();
        for &key in &children {
            let columns: Vec<_> = key.columns().map(|pos| (pos, solid.clone())).collect();
            tiles.retire(Arc::new(mesh_tile(&TileGrid::build(key, &columns))));
        }
        let replacement = if empty {
            SurfaceColumn::default()
        } else {
            solid.clone()
        };
        let columns: Vec<_> = children[0]
            .columns()
            .map(|pos| (pos, replacement.clone()))
            .collect();
        tiles.selected.insert(
            parent,
            Tile {
                building: Some(1),
                ..Default::default()
            },
        );
        let revision = tiles.revision();
        assert!(tiles.accept_mesh(BuiltTile {
            key: parent,
            token: 1,
            mesh: mesh_tile(&TileGrid::build(parent, &columns)),
        }));
        tiles.retire_covered();
        assert_eq!(
            tiles.revision(),
            revision,
            "a mesh behind its fallbacks draws nothing, empty={empty}"
        );

        for column in parent.columns() {
            assert_eq!(
                tiles
                    .drawn()
                    .iter()
                    .filter(|mesh| mesh.covers(column))
                    .count(),
                1,
                "partial parent leaves exactly one drawer over {column:?}, empty={empty}"
            );
            assert!(!tiles.ready(column));
        }
        assert_eq!(tiles.empty_columns().count(), 0);

        let columns: Vec<_> = parent
            .columns()
            .map(|pos| (pos, replacement.clone()))
            .collect();
        tiles.selected.get_mut(&parent).unwrap().building = Some(2);
        tiles.accept_mesh(BuiltTile {
            key: parent,
            token: 2,
            mesh: mesh_tile(&TileGrid::build(parent, &columns)),
        });
        tiles.retire_covered();
        assert!(tiles.revision() > revision);
        assert!(parent.columns().all(|column| tiles.ready(column)));
        if empty {
            assert!(tiles.drawn().is_empty());
            assert_eq!(tiles.empty_columns().count(), parent.columns().count());
        } else {
            let drawn = tiles.drawn();
            assert_eq!(drawn.len(), 1);
            assert_eq!(drawn[0].key, parent);
        }
    }
}

/// A selection over its tile budget coarsens, then draws its horizon in as far as the loaded
/// radius, and still covers every block it reaches exactly once.
#[test]
fn tile_limits_coarsen_before_the_horizon_comes_in() {
    let (near_radius, loaded, horizon) = (24, 56, 128);
    let near = crate::NearMask::around([0, 0], horizon, near_radius, []);
    let view = TileView::around([0, 0], &near, near_radius, horizon);
    let keep_blocks = (loaded * 16) as f32;
    let mut coarsest = 0;
    let mut came_in = false;
    for limit in [usize::MAX, 384, 300, 240, 200, 40] {
        let mut tiles = inline_tiles();
        tiles.set_limits(TileLimits {
            tiles: limit,
            keep_blocks,
            ..Default::default()
        });
        tiles.set_view(view);
        assert!(tiles.selected.len() <= limit, "{limit}");
        assert!(tiles.step >= coarsest, "{limit}");
        coarsest = tiles.step;
        let reach = tiles.reach_blocks();
        assert!((keep_blocks..=view.reach_blocks()).contains(&reach));
        came_in |= reach < view.reach_blocks();
        assert!(!came_in || limit == 40, "{limit} lost its horizon");
        for x in (-horizon * 16..horizon * 16).step_by(72) {
            for z in (-horizon * 16..horizon * 16).step_by(72) {
                let distance = (x as f32 - view.centre[0]).hypot(z as f32 - view.centre[1]);
                if !(view.near_blocks..reach).contains(&distance) {
                    continue;
                }
                let covering = (0..LEVEL_COUNT)
                    .filter(|&level| {
                        tiles
                            .selected
                            .contains_key(&TileKey::containing(level, x, z))
                    })
                    .count();
                assert_eq!(covering, 1, "block {x},{z} at limit {limit}");
            }
        }
    }
    assert!(came_in);
}

/// A camera at the origin whose near terrain owns `near_radius` and still draws every column out
/// to `drawn`, with those columns.
fn handover_view(near_radius: i32, drawn: i32, horizon: i32) -> (TileView, Vec<ColumnPos>) {
    let columns: Vec<_> = (-drawn..=drawn)
        .flat_map(|x| (-drawn..=drawn).map(move |z| ColumnPos::new(x, z)))
        .filter(|column| column.x * column.x + column.z * column.z <= drawn * drawn)
        .collect();
    let near = crate::NearMask::around([0, 0], horizon, near_radius, columns.iter().copied());
    (
        TileView::around([0, 0], &near, near_radius, horizon),
        columns,
    )
}

/// Near columns far past the near radius neither overflow the renderer's tiles, which would
/// leave some without a far tile to hand over to, nor pull the horizon in.
#[test]
fn distant_near_columns_keep_the_horizon_within_tile_storage() {
    let farthest = crate::config::MAX_HORIZON_CHUNKS as i32;
    for (slots, near_radius, drawn, horizon) in [
        (2048, 16, 80, farthest),
        (2048, 48, 80, farthest),
        (2048, 80, 80, farthest),
        (2048, 16, 96, farthest),
        (2048, 48, 96, farthest),
        (2048, 96, 96, farthest),
        (512, 16, 48, 80),
        (512, 24, 48, 80),
        (512, 48, 48, 80),
        (512, 16, 64, 96),
        (512, 24, 64, 96),
        (512, 64, 64, 96),
    ] {
        let case = format!("{slots} slots, near {near_radius}, drawn {drawn}");
        let (view, columns) = handover_view(near_radius, drawn, horizon);
        let limits = TileLimits::within_storage(slots, u32::MAX, (drawn * 16) as f32);
        let mut tiles = inline_tiles();
        tiles.set_limits(limits);
        tiles.set_view(view);
        assert!(tiles.selected.len() <= limits.tiles, "{case}");
        assert_eq!(tiles.reach_blocks(), view.reach_blocks(), "{case}");
        assert_eq!(tiles.reach_blocks(), (horizon * 16) as f32, "{case}");
        for column in columns {
            if column.x * column.x + column.z * column.z <= near_radius * near_radius {
                continue;
            }
            let covering = (0..LEVEL_COUNT)
                .filter(|&level| {
                    let key = TileKey::containing(level, column.x * 16, column.z * 16);
                    tiles.selected.contains_key(&key)
                })
                .count();
            assert_eq!(covering, 1, "{column:?} with {case}");
        }
    }
}

/// Detail returns only when the finer step's extra tiles should fit the quad budget too, so a
/// large step does not overflow it again at once.
#[test]
fn refining_waits_for_room_for_the_finer_steps_tiles() {
    let (view, _) = handover_view(16, 48, 80);
    let key = TileKey {
        level: 0,
        x: 0,
        z: 0,
    };
    let solid = flat_surface();
    let columns: Vec<_> = key.columns().map(|pos| (pos, solid.clone())).collect();
    let mesh = Arc::new(mesh_tile(&TileGrid::build(key, &columns)));
    for (budget, pressure) in [(2, 1), (8, 0)] {
        let mut tiles = inline_tiles();
        tiles.set_view(view);
        tiles.pressure = 1;
        tiles.reselect();
        for tile in tiles.selected.values_mut() {
            tile.mesh = Some(Arc::clone(&mesh));
        }
        tiles.limits.quads = tiles.quads() * budget;
        tiles.set_view(TileView {
            centre: [24.0, 8.0],
            ..view
        });
        assert_eq!(tiles.pressure, pressure, "{budget} times the quads");
    }
}

/// Water counts toward the quad budget beside the bed under it, so lakes coarsen the selection
/// as any other geometry does.
#[test]
fn translucent_quads_count_toward_the_budget() {
    let key = TileKey {
        level: 0,
        x: 0,
        z: 0,
    };
    let bed = crate::ColumnSpan {
        min_y: 40,
        max_y: 56,
        ..Default::default()
    };
    let water = crate::ColumnSpan {
        min_y: 57,
        max_y: 62,
        kind: crate::SpanKind::Water,
        ..Default::default()
    };
    let palette = SurfacePalette::default();
    let lake = SurfaceResolver::new(&palette).column(&ColumnSummary::from_fn(|_, _| [water, bed]));
    let columns: Vec<_> = key.columns().map(|pos| (pos, lake.clone())).collect();
    let mesh = Arc::new(mesh_tile(&TileGrid::build(key, &columns)));
    let (total, translucent) = (mesh.quads.len(), mesh.translucent as usize);
    assert!(translucent > 0 && translucent < total);
    for (quads, pressure) in [(total, 0), (total - translucent, 1)] {
        let mut tiles = inline_tiles();
        tiles.selected.insert(
            key,
            Tile {
                mesh: Some(Arc::clone(&mesh)),
                ..Default::default()
            },
        );
        tiles.limits.quads = quads;
        assert_eq!(tiles.quads(), total);
        tiles.relieve_quads();
        assert_eq!(tiles.pressure, pressure, "{quads} of {total} quads fit");
    }
}

/// A replaced tile counts as drawn past the render distance until its successor is built, so
/// fog does not come in and out again between them.
#[test]
fn retired_tiles_still_draw_past_the_render_distance() {
    let key = TileKey {
        level: 1,
        x: 2,
        z: 0,
    };
    let solid = flat_surface();
    let columns: Vec<_> = key.columns().map(|pos| (pos, solid.clone())).collect();
    let mut tiles = FarTiles {
        view: Some(handover_view(4, 4, 32).0),
        ..inline_tiles()
    };
    let successor = TileKey {
        level: 2,
        x: 1,
        z: 0,
    };
    tiles.selected.insert(successor, Tile::default());
    assert!(!tiles.draws_past(200.0), "nothing is built");
    tiles.retire(Arc::new(mesh_tile(&TileGrid::build(key, &columns))));
    assert!(tiles.draws_past(200.0));
    assert!(!tiles.draws_past(300.0), "the tile starts nearer than this");
}

/// Geometry past the quad budget is replaced by coarser tiles without uncovering a column, and
/// detail returns once there is ample room.
#[test]
fn quad_limits_coarsen_without_holes() {
    let summary = flat();
    let mut store = SummaryStore::new(usize::MAX);
    for x in -40..40 {
        for z in -40..40 {
            store.admit(ColumnPos::new(x, z), &summary);
        }
    }
    let view = TileView {
        centre: [8.0, 8.0],
        near_blocks: 64.0,
        settled_blocks: 64.0,
        skip_blocks: 0.0,
        far_blocks: 448.0,
    };
    let keep = 20;
    let settled = |tiles: &FarTiles| {
        tiles.retired.is_empty() && tiles.selected.values().all(|tile| tile.mesh.is_some())
    };
    let mut tiles = inline_tiles();
    tiles.set_view(view);
    let now = Instant::now();
    test_time::eventually("full detail builds", || {
        tiles.update(&mut store, now);
        settled(&tiles)
    });
    let quads = tiles.quads() * 3 / 4;
    tiles.set_limits(TileLimits {
        quads,
        keep_blocks: (keep * 16) as f32,
        ..Default::default()
    });
    test_time::eventually("coarser tiles fit", || {
        tiles.update(&mut store, now);
        let drawn = tiles.drawn();
        for x in -keep / 2..keep / 2 {
            for z in -keep / 2..keep / 2 {
                let column = ColumnPos::new(x, z);
                let covering = drawn.iter().filter(|mesh| mesh.covers(column)).count();
                assert_eq!(covering, 1, "drawers over {column:?}");
            }
        }
        settled(&tiles) && tiles.quads() <= quads
    });
    let pressure = tiles.pressure;
    assert!(pressure > 0);

    tiles.limits.quads = tiles.quads() * 2;
    tiles.set_view(TileView {
        centre: [24.0, 8.0],
        ..view
    });
    assert_eq!(tiles.pressure, pressure - 1);
}

/// A pack switch recolours tiles from the summaries already stored, and unchanged colours
/// rebuild nothing.
#[test]
fn a_new_palette_recolours_tiles_from_the_same_summaries() {
    let ground = MaterialId::from_network_hash(7);
    let key = TileKey {
        level: 0,
        x: 0,
        z: 0,
    };
    let column = key.columns().next().unwrap();
    let mut store = SummaryStore::new(usize::MAX);
    store.admit(column, &ColumnSummary::flat(64, ground));
    let stored = store.encoded(column).unwrap().clone();
    store.take_changed();
    let mut tiles = inline_tiles();
    tiles.selected.insert(key, Tile::default());
    let mut now = Instant::now();
    for rgb in [[200, 180, 100], [30, 60, 90]] {
        let palette = SurfacePalette::fixed([(ground, rgb)]);
        tiles.set_palette(&palette);
        now += TILE_REBUILD_INTERVAL;
        test_time::eventually("the tile takes the palette's colours", || {
            tiles.update(&mut store, now);
            tiles.ready(column)
        });
        let mesh = tiles.ready_mesh(column).unwrap();
        assert_eq!(mesh.colours[..3], rgb);
        let revision = tiles.revision();
        tiles.set_palette(&palette);
        assert_eq!(tiles.revision(), revision);
        assert!(tiles.ready(column));
    }
    assert!(Arc::ptr_eq(
        &stored.bytes,
        &store.encoded(column).unwrap().bytes
    ));
    assert!(store.take_changed().is_empty());
}

/// Empty tiles settle synchronously without consuming a worker slot, so `max_builds = 1` does
/// not stall behind them one update per empty tile while still capping concurrent builds.
#[test]
fn empty_tiles_do_not_consume_worker_slots_when_max_builds_is_one() {
    let (queue, queued) = unbounded();
    let mut tiles = FarTiles::new(1, move |build| {
        let _ = queue.send(build);
    });
    let mut store = SummaryStore::new(usize::MAX);
    // Leave a one-tile gap before the populated tiles so the empty tiles' 1-column halos stay empty.
    for x in [0, 1, 2, 3, 4, 6, 8] {
        tiles
            .selected
            .insert(TileKey { level: 0, x, z: 0 }, Tile::default());
    }
    let populated = [6, 8].map(|x| TileKey { level: 0, x, z: 0 });
    for key in populated {
        store.admit(key.columns().next().unwrap(), &flat());
    }
    let now = Instant::now();
    tiles.update(&mut store, now);
    // All five empty tiles finish within the single update's gather budget and the first populated
    // tile is dispatched, while the second waits for the single worker slot.
    assert_eq!(queued.len(), 1);
    for x in 0..5 {
        let tile = &tiles.selected[&TileKey { level: 0, x, z: 0 }];
        assert!(
            tile.mesh.is_some() && tile.building.is_none(),
            "empty tile {x} settled in one update"
        );
    }
    let (results, tile) = queued.try_recv().unwrap().run();
    results.send(tile).unwrap();
    tiles.update(&mut store, now);
    assert!(tiles.ready(populated[0].columns().next().unwrap()));
    assert_eq!(queued.len(), 1, "second populated tile dispatched next");
}

/// Many empty tiles still respect the per-update column gather budget instead of draining
/// every due tile in a single frame.
#[test]
fn empty_tiles_still_stop_at_the_gather_column_budget() {
    let mut tiles = FarTiles::new(1, |_| panic!("empty tiles dispatch no worker builds"));
    let mut store = SummaryStore::new(usize::MAX);
    // Each level-0 tile checks a 6x6 halo (36 columns), so 40 tiles exceed 1,024 columns.
    for x in 0..40 {
        tiles
            .selected
            .insert(TileKey { level: 0, x, z: 0 }, Tile::default());
    }
    tiles.update(&mut store, Instant::now());
    let settled = tiles
        .selected
        .values()
        .filter(|tile| tile.mesh.is_some())
        .count();
    assert!(
        settled > 1 && settled < 40,
        "expected budget-capped progress across empty tiles, settled {settled}/40"
    );
    assert!(tiles.gathering.is_some(), "paused mid-tile at the budget");
}

/// The tile decoder accepts the encoder's planes and rejects a stale content hash.
#[test]
fn tile_decode_checks_original_planes() {
    let summary = flat();
    let mut encoded = summary.encode();
    assert_eq!(ColumnSummary::decode_verified(&encoded), Some(summary));
    encoded.hash ^= 1;
    assert_eq!(ColumnSummary::decode_verified(&encoded), None);
}

/// A new view with identical coverage preserves the published tile revision.
#[test]
fn unchanged_selection_keeps_revision() {
    let mut tiles = inline_tiles();
    let view = TileView {
        centre: [8.0, 8.0],
        near_blocks: 64.0,
        settled_blocks: 64.0,
        skip_blocks: 0.0,
        far_blocks: 448.0,
    };
    tiles.set_view(view);
    assert!(!tiles.selected.is_empty());
    let before = tiles.revision();
    tiles.set_view(TileView {
        skip_blocks: 1.0,
        ..view
    });
    assert_eq!(tiles.revision(), before);
    tiles.set_view(TileView {
        centre: [2048.0, 0.0],
        ..view
    });
    assert!(tiles.revision() > before);
}

#[test]
fn corner_changes_skip_the_diagonal_and_near_work_paces_builds() {
    let (tx, rx) = unbounded();
    let mut tiles =
        FarTiles::new(MAX_TILE_BUILDS, move |job| tx.send(job).unwrap()).with_near_work(|| true);
    let mut store = SummaryStore::new(usize::MAX);
    for x in -1..=0 {
        for z in -1..=0 {
            let key = TileKey { level: 0, x, z };
            tiles.selected.insert(key, Tile::default());
            store.admit(key.columns().next().unwrap(), &flat());
        }
    }
    tiles.mark_changed(&[ColumnPos::new(0, 0)]);
    assert_eq!(tiles.selected.values().filter(|tile| tile.dirty).count(), 3);
    assert!(
        !tiles.selected[&TileKey {
            level: 0,
            x: -1,
            z: -1
        }]
            .dirty
    );
    let now = Instant::now();
    tiles.update(&mut store, now);
    tiles.update(&mut store, now);
    assert_eq!(rx.len(), 1);
    tiles.near_work = || false;
    tiles.update(&mut store, now);
    assert_eq!(rx.len(), tiles.selected.len().min(MAX_TILE_BUILDS));
}

/// Edits leave the drawn tiles alone until they rebuild, and neither revision misses a change to
/// the meshes or empty columns it stands for.
#[test]
fn revisions_change_with_the_sets_they_stand_for() {
    let view = |x: f32| TileView {
        centre: [x, 8.0],
        near_blocks: 32.0,
        settled_blocks: 32.0,
        skip_blocks: 0.0,
        far_blocks: 160.0,
    };
    let sets = |tiles: &FarTiles| {
        (
            tiles
                .drawn()
                .iter()
                .map(|mesh| mesh.revision)
                .collect::<Vec<_>>(),
            tiles
                .empty_columns()
                .collect::<std::collections::BTreeSet<_>>(),
        )
    };
    let mut seed = 0x9e37_79b9_u32;
    let mut next = |bound: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed >> 8) % bound
    };
    let mut tiles = inline_tiles();
    let mut store = SummaryStore::new(usize::MAX);
    let mut now = Instant::now();
    tiles.set_view(view(8.0));
    let (mut edits, mut redrawn, mut proven) = (0, 0, 0);
    for step in 0..600 {
        let before = (tiles.revision(), tiles.empty_revision(), sets(&tiles));
        let action = next(8);
        match action {
            0..=2 => {
                let column = ColumnPos::new(next(20) as i32 - 10, next(20) as i32 - 10);
                let summary = if next(3) == 0 {
                    flat()
                } else {
                    ColumnSummary::default()
                };
                store.admit(column, &summary);
                tiles.mark_changed(&store.take_changed());
                assert_eq!(tiles.revision(), before.0, "step {step}: an edit drew");
                edits += 1;
            }
            3 if next(6) == 0 => tiles.set_view(view(8.0 + 16.0 * next(4) as f32)),
            4 if next(12) == 0 => {
                let ground = MaterialId::from_network_hash(next(4));
                tiles.set_palette(&SurfacePalette::fixed([(ground, [90; 3])]));
                assert_eq!(tiles.revision(), before.0, "step {step}: a palette drew");
            }
            _ => {
                now += TILE_REBUILD_INTERVAL;
                let finished = tiles.update(&mut store, now);
                assert!(finished || tiles.revision() == before.0, "step {step}");
            }
        }
        let after = sets(&tiles);
        if after.0 != before.2.0 {
            assert_ne!(tiles.revision(), before.0, "step {step}, action {action}");
            redrawn += 1;
        }
        if after.1 != before.2.1 {
            assert_ne!(
                tiles.empty_revision(),
                before.1,
                "step {step}, action {action}"
            );
            proven += 1;
        }
    }
    assert!(edits > 100 && redrawn > 20 && proven > 20);
}
