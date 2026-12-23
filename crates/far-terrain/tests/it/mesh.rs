//! Tile meshes of layered terrain: which faces exist, their light and colour, and the seams.

use far_terrain::{
    COLUMN_SIDE, ColumnPos, ColumnSpan, ColumnSummary, FACE_DOWN, FACE_NEGATIVE_X, FACE_NEGATIVE_Z,
    FACE_POSITIVE_X, FACE_POSITIVE_Z, FACE_UP, FarQuad, MaterialId, SpanLight, SurfaceColumn,
    SurfacePalette, SurfaceResolver, SurfaceRun, TileGrid, TileKey, TileMesh,
    config::{COVERED_SKY_LOSS, LEVEL_COUNT, LEVEL_RUNS, TILE_CELLS},
    mesh_tile,
};

const GREEN: [u8; 3] = [16, 200, 32];
const RED: [u8; 3] = [208, 48, 16];
const SKY: SpanLight = SpanLight::new(15, 0);
const SHADE: SpanLight = SpanLight::new(4, 2);

/// Green blocks from `bottom` up to a top face at `height`.
fn run(height: i16, bottom: i16, light: SpanLight) -> SurfaceRun {
    SurfaceRun {
        height,
        bottom,
        rgb: GREEN,
        light,
        ..SurfaceRun::default()
    }
}

fn ground(height: i16) -> SurfaceColumn {
    SurfaceColumn::from_fn(|_, _| [run(height, 0, SKY)])
}

const fn tile(level: u8) -> TileKey {
    TileKey { level, x: 0, z: 0 }
}

/// The tile at the origin, given every column inside it and around it that is known.
fn grid(level: u8, column: impl Fn(ColumnPos) -> Option<SurfaceColumn>) -> TileGrid {
    let side = tile(level).width_blocks() / COLUMN_SIDE as i32;
    let columns: Vec<_> = (-1..=side)
        .flat_map(|z| (-1..=side).map(move |x| ColumnPos::new(x, z)))
        .filter_map(|pos| Some((pos, column(pos)?)))
        .collect();
    TileGrid::build(tile(level), &columns)
}

/// The tile at the origin with nothing known around it, so its edges have no sides. Beside a
/// known column they do wherever a coarser level drops a thin run.
fn lone_grid(level: u8, column: &SurfaceColumn) -> TileGrid {
    let inside = 0..tile(level).width_blocks() / COLUMN_SIDE as i32;
    grid(level, |pos| {
        (inside.contains(&pos.x) && inside.contains(&pos.z)).then(|| column.clone())
    })
}

fn quads(mesh: &TileMesh) -> Vec<FarQuad> {
    mesh.quads.iter().copied().map(FarQuad::unpack).collect()
}

fn is_side(quad: &FarQuad) -> bool {
    !matches!(quad.face, FACE_UP | FACE_DOWN)
}

/// Cells covered by the level faces of one kind at one height.
fn area(quads: &[FarQuad], face: u32, height: i16) -> u32 {
    quads
        .iter()
        .filter(|quad| quad.face == face && quad.top == height)
        .map(|quad| quad.width * quad.length)
        .sum()
}

/// The colour the shader reads for the first cell of a quad.
fn colour(mesh: &TileMesh, quad: &FarQuad) -> [u8; 3] {
    let cell = match quad.colour {
        0 => quad.z as usize * TILE_CELLS + quad.x as usize,
        named => usize::from(named) - 1,
    };
    [0, 1, 2].map(|channel| mesh.colours[cell * 4 + channel])
}

/// Level ground is one top and one underside per column at level 0, one for the whole tile
/// past it, and nothing between columns or tiles.
#[test]
fn flat_tiles_have_no_sides_and_merge() {
    for level in [0, 1] {
        let mesh = mesh_tile(&grid(level, |_| Some(SurfaceColumn::flat(70, GREEN))));
        let quads = quads(&mesh);
        let squares = if level == 0 { 16 } else { 1 };
        assert_eq!(quads.len(), 2 * squares, "level {level}");
        for (face, height) in [(FACE_UP, 70), (FACE_DOWN, 54)] {
            assert_eq!(area(&quads, face, height), (TILE_CELLS * TILE_CELLS) as u32);
        }
        if level == 0 {
            for quad in &quads {
                assert_eq!((quad.x % 16, quad.z % 16), (0, 0));
                assert_eq!((quad.width, quad.length), (16, 16), "crosses a column");
            }
        }
        assert_eq!(mesh.colours.len(), TILE_CELLS * TILE_CELLS * 4);
        assert_eq!(&mesh.colours[..4], &[16, 200, 32, 0]);
        assert_eq!((mesh.min_y, mesh.max_y), (54, 70));
    }
}

/// A stored bridge keeps its deck, its underside and the ground below it, and nothing fills
/// the air between.
#[test]
fn bridges_span_open_air() {
    let deck = |z: usize| (6..9).contains(&z);
    let summary = ColumnSummary::from_fn(|_, z| {
        let earth = ColumnSpan {
            min_y: 48,
            max_y: 63,
            light: if deck(z) { SHADE } else { SKY },
            ..ColumnSpan::default()
        };
        let planks = ColumnSpan {
            min_y: 80,
            max_y: 81,
            light: SKY,
            ..ColumnSpan::default()
        };
        if deck(z) {
            vec![planks, earth]
        } else {
            vec![earth]
        }
    });
    let palette = SurfacePalette::default();
    let column = SurfaceResolver::new(&palette).column(&summary);
    let quads = quads(&mesh_tile(&lone_grid(0, &column)));
    let (cells, decked) = ((TILE_CELLS * TILE_CELLS) as u32, 16 * 16 * 3);
    assert_eq!(area(&quads, FACE_UP, 82), decked);
    assert_eq!(area(&quads, FACE_DOWN, 80), decked);
    assert_eq!(area(&quads, FACE_UP, 64), cells, "ground under the deck");
    assert_eq!(area(&quads, FACE_DOWN, 48), cells);
    let sides: Vec<_> = quads.iter().filter(|quad| is_side(quad)).collect();
    assert_eq!(
        sides.len(),
        2 * 16,
        "both edges of the deck in every column"
    );
    for side in sides {
        assert_eq!((side.top, side.bottom), (82, 80), "{side:?}");
        assert!(matches!(side.face, FACE_POSITIVE_Z | FACE_NEGATIVE_Z));
        assert_eq!(side.light, SKY);
    }
    for quad in quads.iter().filter(|quad| quad.top == 64) {
        let expected = if deck(quad.z as usize % 16) {
            SHADE
        } else {
            SKY
        };
        assert_eq!(quad.light, expected, "{quad:?}");
    }
    let underside = quads.iter().find(|quad| quad.top == 80 && !is_side(quad));
    assert_eq!(underside.unwrap().light, SHADE, "lit by the ground below");
}

/// An island over the void is a closed box: no pillar reaches down from it.
#[test]
fn floating_islands_are_closed_boxes() {
    let island = SurfaceColumn::from_fn(|x, z| {
        let inside = (4..8).contains(&x) && (4..8).contains(&z);
        inside
            .then(|| run(110, 100, SKY))
            .into_iter()
            .collect::<Vec<_>>()
    });
    let mesh = mesh_tile(&grid(0, |pos| {
        Some(if pos == ColumnPos::new(0, 0) {
            island.clone()
        } else {
            SurfaceColumn::default()
        })
    }));
    let quads = quads(&mesh);
    let mut faces: Vec<u32> = quads.iter().map(|quad| quad.face).collect();
    faces.sort_unstable();
    assert_eq!(faces, [0, 1, 2, 3, 4, 5]);
    for quad in quads.iter().filter(|quad| is_side(quad)) {
        assert_eq!((quad.top, quad.bottom), (110, 100));
    }
    assert_eq!((mesh.min_y, mesh.max_y), (100, 110));
}

/// Only a tree's trunk joins its canopy to the ground.
#[test]
fn canopies_stand_on_their_trunks_alone() {
    let tree = SurfaceColumn::from_fn(|x, z| match (x, z) {
        (8, 8) => vec![run(71, 0, SKY)],
        (6..=10, 6..=10) => vec![run(71, 68, SKY), run(64, 0, SHADE)],
        _ => vec![run(64, 0, SKY)],
    });
    let open = ground(64);
    let mesh = mesh_tile(&grid(0, |pos| {
        Some(if pos == ColumnPos::new(0, 0) {
            tree.clone()
        } else {
            open.clone()
        })
    }));
    let quads = quads(&mesh);
    assert_eq!(area(&quads, FACE_UP, 71), 25);
    assert_eq!(area(&quads, FACE_DOWN, 68), 24, "all but the trunk");
    assert_eq!(area(&quads, FACE_UP, 64), 64 * 64 - 1);
    let (trunk, canopy): (Vec<&FarQuad>, Vec<&FarQuad>) = quads
        .iter()
        .filter(|quad| is_side(quad))
        .partition(|quad| quad.bottom < 68);
    assert_eq!(trunk.len(), 4);
    for side in trunk {
        assert_eq!((side.x, side.z), (8, 8));
        assert_eq!((side.top, side.bottom), (68, 64));
        assert_eq!(side.width + side.length, 1);
        assert_eq!(side.light, SpanLight::new(4, 0), "shaded by the canopy");
    }
    assert_eq!(canopy.len(), 4);
    for side in canopy {
        assert_eq!((side.top, side.bottom), (71, 68));
        assert_eq!(side.width + side.length, 5);
        assert_eq!(side.light, SKY);
    }
}

/// Stored light reaches the quads as it is, and block light fades down a tall side.
#[test]
fn stored_light_reaches_the_quads() {
    let lava = SpanLight::new(15, 15);
    let lamp = SpanLight::new(15, 14);
    let column = SurfaceColumn::from_fn(|x, z| {
        [match (x, z) {
            (5, 5) => run(64, 0, lava),
            (12, 12) => run(84, 0, lamp),
            _ => run(64, 0, SKY),
        }]
    });
    let quads = quads(&mesh_tile(&grid(0, |_| Some(column.clone()))));
    let lit: Vec<_> = quads.iter().filter(|quad| quad.light == lava).collect();
    assert_eq!(lit.len(), 16, "one cell of every column");
    for quad in lit {
        assert_eq!((quad.face, quad.top), (FACE_UP, 64));
        assert_eq!((quad.x % 16, quad.z % 16), (5, 5));
        assert_eq!((quad.width, quad.length), (1, 1));
    }
    for quad in quads.iter().filter(|quad| is_side(quad)) {
        assert_eq!((quad.top, quad.bottom), (84, 64));
        assert_eq!(
            quad.light,
            SpanLight::new(15, 4),
            "ten blocks below the lamp"
        );
    }
}

/// A step only a finer tile leaves open is lit from above its own run, not as if roofed, while
/// sides under a roof stay dim.
#[test]
fn seam_steps_take_open_light_and_roofed_sides_stay_dim() {
    // West of a level 1 tile, `edge` is what level 0 has beside it. Level 1 merges `edge` with
    // `behind`, so it is as high as the higher of them.
    let sides = |home: &[SurfaceRun], edge: &[SurfaceRun], behind: &[SurfaceRun]| -> Vec<_> {
        let inside = SurfaceColumn::from_fn(|_, _| home);
        let west = SurfaceColumn::from_fn(|x, _| if x == COLUMN_SIDE - 1 { edge } else { behind });
        let mesh = mesh_tile(&grid(1, |pos| match (pos.x, pos.z) {
            (0, 0) => Some(inside.clone()),
            (-1, 0) => Some(west.clone()),
            _ => None,
        }));
        let sides = quads(&mesh).into_iter().filter(is_side);
        sides
            .map(|quad| (quad.top, quad.bottom, quad.light))
            .collect()
    };
    let dim = SpanLight::new(SKY.sky() - COVERED_SKY_LOSS, 0);
    let [low, level, high] = [60, 64, 70].map(|height| run(height, 0, SKY));

    for behind in [level, high] {
        assert_eq!(sides(&[level], &[low], &[behind]), [(64, 60, SKY)]);
    }
    let shaded = run(60, 0, SHADE);
    let canopy = [run(72, 68, SKY), shaded];
    assert_eq!(
        sides(&canopy, &[shaded], &canopy),
        [(72, 68, SKY)],
        "the ground under the canopy beside it does not shade its edge"
    );

    let roof = [run(90, 80, SKY)];
    assert_eq!(
        sides(&[level], &roof, &roof),
        [(64, 0, dim)],
        "under a roof over the void"
    );
    assert_eq!(
        sides(&[level], &[run(64, 61, SKY), run(56, 0, SHADE)], &[level]),
        [(61, 56, dim)],
        "a cave only the finer tile has"
    );
    assert_eq!(
        sides(&[roof[0], run(64, 0, SHADE)], &[low], &[level]),
        [(90, 80, SKY), (64, 60, SpanLight::new(4, 0))],
        "a step under the tile's own roof keeps its stored light"
    );
}

/// Edges of explored land have no curtain, inside a tile or along it, while cliffs over known
/// ground and the edge of a known void keep theirs.
#[test]
fn only_known_neighbours_get_sides() {
    let (home, east, west) = (
        ColumnPos::new(0, 0),
        ColumnPos::new(1, 0),
        ColumnPos::new(-1, 0),
    );
    for level in 0..LEVEL_COUNT {
        let cells = (COLUMN_SIDE >> level) as u32;
        let sides = |neighbour: Option<(ColumnPos, SurfaceColumn)>| -> Vec<_> {
            let mesh = mesh_tile(&grid(level, |pos| match &neighbour {
                _ if pos == home => Some(ground(64)),
                Some((at, column)) if *at == pos => Some(column.clone()),
                _ => None,
            }));
            let sides = quads(&mesh).into_iter().filter(is_side);
            sides
                .map(|quad| (quad.face, quad.x, quad.length, quad.top, quad.bottom))
                .collect()
        };
        assert!(sides(None).is_empty(), "level {level}");
        assert_eq!(
            sides(Some((east, ground(40)))),
            [(FACE_POSITIVE_X, cells - 1, cells, 64, 40)],
            "level {level}"
        );
        assert_eq!(
            sides(Some((east, SurfaceColumn::default()))),
            [(FACE_POSITIVE_X, cells - 1, cells, 64, 0)],
            "level {level}"
        );
        for (outside, bottom) in [(ground(40), 40), (SurfaceColumn::default(), 0)] {
            assert_eq!(
                sides(Some((west, outside))),
                [(FACE_NEGATIVE_X, 0, cells, 64, bottom)],
                "level {level}"
            );
        }
    }
}

/// Summaries stop following buried ground, so a cliff's stored bottom can end above the valley
/// beside it. Its side still reaches the valley, and no underside shows where storage ends.
#[test]
fn cliffs_reach_valleys_below_their_stored_ground() {
    let earth = |min_y: i16, max_y: i16| {
        ColumnSummary::from_fn(|_, _| {
            [ColumnSpan {
                min_y,
                max_y,
                light: SKY,
                ..ColumnSpan::default()
            }]
        })
    };
    let palette = SurfacePalette::default();
    let mut resolver = SurfaceResolver::new(&palette);
    let high = resolver.column(&earth(80, 119));
    let low = resolver.column(&earth(-32, 9));
    let sides = |beside: SurfaceColumn| -> Vec<_> {
        let mesh = mesh_tile(&grid(0, |pos| match (pos.x, pos.z) {
            (0, 0) => Some(high.clone()),
            (1, 0) => Some(beside.clone()),
            _ => None,
        }));
        let quads = quads(&mesh);
        assert!(quads.iter().all(|quad| quad.face != FACE_DOWN));
        let sides = quads.into_iter().filter(is_side);
        sides
            .map(|quad| (quad.face, quad.top, quad.bottom))
            .collect()
    };
    assert_eq!(sides(low), [(FACE_POSITIVE_X, 120, 10)]);
    assert_eq!(
        sides(SurfaceColumn::default()),
        [(FACE_POSITIVE_X, 120, 80)],
        "nothing is known below the stored ground"
    );
}

/// Ground wholly hidden from above keeps its own colour without changing the surface's.
#[test]
fn hidden_ground_keeps_its_colour() {
    let roofed = SurfaceColumn::from_fn(|_, _| {
        let earth = SurfaceRun {
            rgb: RED,
            ..run(64, 0, SHADE)
        };
        [run(100, 90, SKY), earth]
    });
    let mesh = mesh_tile(&grid(0, |_| Some(roofed.clone())));
    let quads = quads(&mesh);
    let cells = (TILE_CELLS * TILE_CELLS) as u32;
    assert_eq!(area(&quads, FACE_UP, 100), cells);
    assert_eq!(area(&quads, FACE_UP, 64), cells);
    for quad in &quads {
        let expected = if quad.top >= 90 { GREEN } else { RED };
        assert_eq!(colour(&mesh, quad), expected, "{quad:?}");
    }
}

/// Layered terrain costs a fixed number of quads: coarse levels keep few layers, and equal
/// ones merge across the tile.
#[test]
fn layers_cost_a_bounded_number_of_quads() {
    let layered = SurfaceColumn::from_fn(|_, _| {
        std::array::from_fn::<_, { LEVEL_RUNS[0] }, _>(|layer| {
            let top = 300 - 40 * layer as i16;
            run(top, top - 4, SKY)
        })
    });
    for level in 0..3 {
        let mesh = mesh_tile(&lone_grid(level, &layered));
        let squares = if level == 0 { 16 } else { 1 };
        assert_eq!(
            mesh.quads.len(),
            2 * squares * LEVEL_RUNS[usize::from(level)],
            "level {level}"
        );
    }
}

/// Rough ground with patches of roof over it, different at every block.
fn rough(pos: ColumnPos) -> SurfaceColumn {
    SurfaceColumn::from_fn(|x, z| {
        let x = pos.x * COLUMN_SIDE as i32 + x as i32;
        let z = pos.z * COLUMN_SIDE as i32 + z as i32;
        let mixed = (x.wrapping_mul(73_856_093) ^ z.wrapping_mul(19_349_663)) as u32;
        let earth = run(40 + (mixed >> 8) as i16 % 24, 0, SKY);
        if (x.div_euclid(5) + z.div_euclid(7)) % 3 == 0 {
            vec![run(90 + (mixed >> 16) as i16 % 6, 84, SKY), earth]
        } else {
            vec![earth]
        }
    })
}

/// Every run gets its top and underside exactly once, and no quad is empty or leaves the tile.
#[test]
fn rough_terrain_has_no_degenerate_or_repeated_quads() {
    for level in 0..LEVEL_COUNT {
        let grid = grid(level, |pos| (pos.x < 6 && pos.z < 6).then(|| rough(pos)));
        let mesh = mesh_tile(&grid);
        let quads = quads(&mesh);
        for quad in &quads {
            let last = TILE_CELLS as u32;
            assert!(quad.x + quad.width <= last && quad.z + quad.length <= last);
            if is_side(quad) {
                assert!(quad.top > quad.bottom, "{quad:?}");
                assert!(quad.width + quad.length > 0, "{quad:?}");
            } else {
                assert!(quad.width > 0 && quad.length > 0, "{quad:?}");
            }
        }
        let runs: usize = (0..TILE_CELLS * TILE_CELLS)
            .map(|cell| grid.cell(cell % TILE_CELLS, cell / TILE_CELLS).len())
            .sum();
        for face in [FACE_UP, FACE_DOWN] {
            let covered: u32 = quads
                .iter()
                .filter(|quad| quad.face == face)
                .map(|quad| quad.width * quad.length)
                .sum();
            assert_eq!(covered as usize, runs, "level {level} face {face}");
        }
    }
}

/// Tiles of any two levels meet without a gap: wherever only one is solid at their shared
/// edge, it has a face there.
#[test]
fn tiles_of_any_two_levels_meet_without_cracks() {
    let columns: Vec<_> = (-1..=4)
        .flat_map(|z| (-2..=1).map(move |x| ColumnPos::new(x, z)))
        .map(|pos| (pos, rough(pos)))
        .collect();
    let built: Vec<_> = (0..LEVEL_COUNT)
        .map(|level| {
            [
                (-1, TILE_CELLS - 1, FACE_POSITIVE_X),
                (0, 0, FACE_NEGATIVE_X),
            ]
            .map(|(x, edge, face)| {
                let grid = TileGrid::build(TileKey { level, x, z: 0 }, &columns);
                let faces: Vec<_> = quads(&mesh_tile(&grid))
                    .into_iter()
                    .filter(|quad| quad.face == face && quad.x as usize == edge)
                    .collect();
                (grid, edge, faces)
            })
        })
        .collect();
    let mut seams = 0;
    for (west_level, [west, _]) in built.iter().enumerate() {
        for (east_level, [_, east]) in built.iter().enumerate() {
            for block in 0..TILE_CELLS {
                for y in 0..100 {
                    let sides = [(west_level, west), (east_level, east)].map(
                        |(level, (grid, edge, faces))| {
                            let z = block >> level;
                            let solid = grid
                                .cell(*edge, z)
                                .iter()
                                .any(|run| run.bottom <= y && y < run.height);
                            let face = faces.iter().any(|quad| {
                                (quad.z..quad.z + quad.length).contains(&(z as u32))
                                    && quad.bottom <= y
                                    && y < quad.top
                            });
                            (solid, face)
                        },
                    );
                    let [(west_solid, west_face), (east_solid, east_face)] = sides;
                    if west_solid != east_solid {
                        seams += 1;
                        assert!(
                            if west_solid { west_face } else { east_face },
                            "crack at z {block}, y {y} between {west_level} and {east_level}"
                        );
                    }
                }
            }
        }
    }
    assert!(seams > 0);
}

/// A mostly-water coarse cell stays at sea level even with an island in it.
#[test]
fn coarse_water_keeps_the_sea_level() {
    let sea = SurfaceColumn::from_fn(|x, z| {
        [if (x, z) == (0, 0) {
            run(90, 0, SKY)
        } else {
            SurfaceRun {
                water_depth: 6,
                ..run(63, 0, SKY)
            }
        }]
    });
    let grid = grid(4, |pos| (pos == ColumnPos::new(0, 0)).then(|| sea.clone()));
    let [water] = grid.cell(0, 0) else {
        panic!("one run");
    };
    assert_eq!((water.height, water.water_depth), (63, 6));
    assert!(grid.cell(1, 0).is_empty());
}

/// The material a palette does not know still meshes, as plain grey ground.
#[test]
fn unknown_materials_are_drawn() {
    let summary = ColumnSummary::flat(64, MaterialId::UNKNOWN);
    let palette = SurfacePalette::default();
    let column = SurfaceResolver::new(&palette).column(&summary);
    let mesh = mesh_tile(&grid(0, |_| Some(column.clone())));
    assert_eq!(
        colour(&mesh, &quads(&mesh)[0]),
        far_terrain::config::UNKNOWN_SURFACE_RGB
    );
}
