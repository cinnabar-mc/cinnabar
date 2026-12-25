//! Water, ice and glass: their layer beside the solid one, what shows through, and its edges.

use far_terrain::{
    ColumnPos, ColumnSpan, ColumnSummary, FACE_DOWN, FACE_NEGATIVE_X, FACE_POSITIVE_X, FACE_UP,
    FarQuad, MaterialId, SpanKind, SpanLight, SurfaceColumn, SurfacePalette, SurfaceResolver,
    SurfaceRun, TileMesh,
    config::{LEVEL_COUNT, TILE_CELLS, WATER_DEPTH_TRANSMITTANCE, WATER_SURFACE_OPACITY},
    mesh_tile, split_translucent_code,
};

use crate::{
    fixture::{AIR, ICE, ICE_RGBA, SAND, WATER, column, context, section, surface},
    mesh::{area, grid, is_side, quads},
};

const BED: MaterialId = MaterialId::from_network_hash(1);
const SEA: MaterialId = MaterialId::from_network_hash(2);
const BED_RGB: [u8; 3] = [200, 180, 100];
const SEA_RGB: [u8; 3] = [40, 80, 200];
const SKY: SpanLight = SpanLight::new(15, 0);
const DIM: SpanLight = SpanLight::new(9, 0);
/// Sea level, and the bed below it, as top faces.
const LEVEL: i16 = 63;
const FLOOR: i16 = 57;
const CELLS: u32 = (TILE_CELLS * TILE_CELLS) as u32;

fn resolve(summary: &ColumnSummary) -> SurfaceColumn {
    let palette = SurfacePalette::fixed([(BED, BED_RGB), (SEA, SEA_RGB)]);
    SurfaceResolver::new(&palette).column(summary)
}

/// Ground whose top face is at `height`.
fn ground(height: i16, light: SpanLight) -> ColumnSpan {
    ColumnSpan {
        min_y: 40,
        max_y: height - 1,
        material: BED,
        light,
        ..ColumnSpan::default()
    }
}

/// Water from a bed at `floor` up to `level`, over that bed.
fn water(level: i16, floor: i16) -> [ColumnSpan; 2] {
    let water = ColumnSpan {
        min_y: floor,
        max_y: level - 1,
        material: SEA,
        light: SKY,
        kind: SpanKind::Water,
        ..ColumnSpan::default()
    };
    [water, ground(floor, DIM)]
}

fn lake() -> SurfaceColumn {
    resolve(&ColumnSummary::from_fn(|_, _| water(LEVEL, FLOOR)))
}

/// A mesh's solid and translucent quads.
fn layers(mesh: &TileMesh) -> [Vec<FarQuad>; 2] {
    let mut solid = quads(mesh);
    let translucent = solid.split_off(solid.len() - mesh.translucent as usize);
    [solid, translucent]
}

/// Opacity of `depth` blocks of water.
fn opacity(depth: i32) -> f32 {
    1.0 - (1.0 - WATER_SURFACE_OPACITY) * WATER_DEPTH_TRANSMITTANCE.powi(depth - 1)
}

/// The bed is drawn whole under its water in its own colour and light, and the water is one
/// blended surface over it with nothing between columns or against the bed.
#[test]
fn a_lake_draws_its_bed_and_its_surface() {
    let lake = lake();
    for level in 0..LEVEL_COUNT {
        let mesh = mesh_tile(&grid(level, |_| Some(lake.clone())));
        let [solid, translucent] = layers(&mesh);
        assert_eq!(area(&solid, FACE_UP, FLOOR), CELLS, "level {level}");
        assert_eq!(area(&solid, FACE_UP, LEVEL), 0);
        assert!(!solid.iter().any(is_side));
        for quad in solid.iter().filter(|quad| quad.face == FACE_UP) {
            assert_eq!(quad.light, DIM);
        }
        assert_eq!(translucent.len(), if level == 0 { 16 } else { 1 });
        assert_eq!(area(&translucent, FACE_UP, LEVEL), CELLS);
        for quad in &translucent {
            assert_eq!(quad.light, SKY);
            let (cell, shown) = split_translucent_code(quad.colour);
            assert_eq!(mesh.colours[cell * 4..][..3], SEA_RGB);
            assert!((shown - opacity(i32::from(LEVEL - FLOOR))).abs() <= 1.0 / 16.0);
        }
        assert_eq!(mesh.colours[..3], BED_RGB, "the bed keeps its own texels");
        assert_eq!((mesh.min_y, mesh.max_y), (40, LEVEL));
    }
}

/// Dry tiles have no translucent quads, so they add nothing to that pass.
#[test]
fn dry_land_has_no_translucent_quads() {
    let dry = resolve(&ColumnSummary::from_fn(|_, _| [ground(LEVEL, SKY)]));
    let mesh = mesh_tile(&grid(0, |_| Some(dry.clone())));
    assert_eq!(mesh.translucent, 0);
    assert!(!mesh.quads.is_empty());
}

/// Each block of water hides more of its bed without changing the water's own colour.
#[test]
fn water_hides_more_of_a_deeper_bed() {
    let slope = resolve(&ColumnSummary::from_fn(|x, _| {
        water(LEVEL, LEVEL - 1 - x as i16)
    }));
    let mut last = 0;
    for x in 0..16 {
        let run = slope.translucent(x, 0)[0];
        assert_eq!(run.rgb, SEA_RGB);
        let expected = opacity(x as i32 + 1) * 255.0;
        assert!((f32::from(run.opacity) - expected).abs() <= 1.0);
        assert!(run.opacity > last, "depth {}", x + 1);
        last = run.opacity;
        assert_eq!(slope.cell(x, 0)[0].rgb, BED_RGB);
    }
}

/// Water stored without a bed hides everything, so the sky never shows through the sea.
#[test]
fn water_without_a_known_bed_is_opaque() {
    let [mut bedless, _] = water(LEVEL, FLOOR);
    bedless.min_y = 16;
    let ocean = resolve(&ColumnSummary::from_fn(|_, _| [bedless]));
    assert!(ocean.cell(4, 4).is_empty());
    let [run] = ocean.translucent(4, 4) else {
        panic!("one body of water");
    };
    assert_eq!((run.rooted, run.opacity), (true, u8::MAX));
    let mesh = mesh_tile(&grid(0, |_| Some(ocean.clone())));
    let [solid, translucent] = layers(&mesh);
    assert!(solid.is_empty());
    assert!(translucent.iter().all(|quad| quad.face == FACE_UP));

    // A quarter of each coarse cell is shallow water over its bed.
    let drop_off = resolve(&ColumnSummary::from_fn(|x, _| {
        if x % 4 == 0 {
            water(LEVEL, FLOOR).to_vec()
        } else {
            vec![bedless]
        }
    }));
    assert!(drop_off.translucent(0, 0)[0].opacity < u8::MAX);
    for level in 2..LEVEL_COUNT {
        let grid = grid(level, |_| Some(drop_off.clone()));
        assert!(grid.cell(0, 0).is_empty(), "level {level}");
        let [run] = grid.translucent(0, 0) else {
            panic!("one body of water at level {level}");
        };
        assert_eq!((run.rooted, run.opacity), (true, u8::MAX), "level {level}");
    }
}

/// Mostly wet coarse cells keep the sea at its level over the bed, whatever stands in it, and
/// mostly dry ones become shore.
#[test]
fn coarse_shores_keep_their_water_over_the_bed() {
    let shore = |wet: usize, land: i16| {
        let column = resolve(&ColumnSummary::from_fn(|x, _| {
            if x < wet {
                water(LEVEL, FLOOR).to_vec()
            } else {
                vec![ground(land, SKY)]
            }
        }));
        let grid = grid(4, |pos| {
            (pos == ColumnPos::new(0, 0)).then(|| column.clone())
        });
        let heights = |runs: &[SurfaceRun]| -> Vec<_> {
            runs.iter().map(|run| [run.height, run.bottom]).collect()
        };
        (heights(grid.cell(0, 0)), heights(grid.translucent(0, 0)))
    };
    for land in [65, 90] {
        assert_eq!(
            shore(10, land),
            (vec![[FLOOR, 40]], vec![[LEVEL, FLOOR]]),
            "land at {land}"
        );
        assert_eq!(shore(6, land), (vec![[land, 40]], Vec::new()));
    }
}

/// The air under a low bridge closes at coarse levels only down to the water, never through it.
#[test]
fn coarse_bridges_leave_the_water_under_them() {
    let deck = ColumnSpan {
        min_y: 66,
        max_y: 67,
        ..ground(68, SKY)
    };
    let column = resolve(&ColumnSummary::from_fn(|_, _| {
        let [water, bed] = water(LEVEL, FLOOR);
        [deck, water, bed]
    }));
    let grid = grid(4, |_| Some(column.clone()));
    let tops = |runs: &[SurfaceRun]| -> Vec<_> { runs.iter().map(|run| run.height).collect() };
    assert_eq!(tops(grid.cell(0, 0)), [68, FLOOR]);
    assert_eq!(tops(grid.translucent(0, 0)), [LEVEL]);
}

/// Water has a side only where it is known to border air: never at unexplored columns, against
/// a bank or against water as high.
#[test]
fn only_open_water_gets_sides() {
    let lake = lake();
    let bank = resolve(&ColumnSummary::from_fn(|_, _| [ground(70, SKY)]));
    let lower = resolve(&ColumnSummary::from_fn(|_, _| water(60, FLOOR)));
    for level in 0..LEVEL_COUNT {
        for (offset, face, back) in [
            (1, FACE_POSITIVE_X, FACE_NEGATIVE_X),
            (-1, FACE_NEGATIVE_X, FACE_POSITIVE_X),
        ] {
            let sides = |neighbour: Option<&SurfaceColumn>| {
                let mesh = mesh_tile(&grid(level, |pos| match (pos.x, pos.z) {
                    (0, 0) => Some(lake.clone()),
                    (x, 0) if x == offset => neighbour.cloned(),
                    _ => None,
                }));
                layers(&mesh).map(|quads| {
                    quads
                        .iter()
                        .filter(|quad| is_side(quad))
                        .map(|quad| (quad.face, quad.top, quad.bottom))
                        .collect::<Vec<_>>()
                })
            };
            let none = Vec::new();
            assert_eq!(sides(None), [none.clone(), none.clone()], "level {level}");
            assert_eq!(sides(Some(&lake)), [none.clone(), none.clone()]);
            assert_eq!(
                sides(Some(&SurfaceColumn::default())),
                [vec![(face, FLOOR, 40)], vec![(face, LEVEL, FLOOR)]]
            );
            assert_eq!(
                sides(Some(&lower)),
                [none.clone(), vec![(face, LEVEL, 60)]],
                "a step down to lower water"
            );
            // A column west of the tile only decides the lake's own sides.
            let bank_side = if offset > 0 {
                vec![(back, 70, FLOOR)]
            } else {
                none.clone()
            };
            assert_eq!(
                sides(Some(&bank)),
                [bank_side, none],
                "the bank goes on down to the bed"
            );
        }
    }
}

/// Ice over water is one surface that hides what both do, in their blended colour.
#[test]
fn ice_blends_over_the_water_below_it() {
    let pond = section(|_, y, _| match y {
        0..=1 => [SAND, AIR],
        2..=4 => [WATER, AIR],
        5 => [ICE, AIR],
        _ => [AIR, AIR],
    });
    let open = section(|_, y, _| match y {
        0..=1 => [SAND, AIR],
        2..=4 => [WATER, AIR],
        _ => [AIR, AIR],
    });
    let frozen = surface(&context(), &column([(0, pond)]));
    let open = surface(&context(), &column([(0, open)])).translucent(0, 0)[0];
    let [ice] = frozen.translucent(0, 0) else {
        panic!("one body");
    };
    assert_eq!((ice.height, ice.bottom), (6, 2));
    assert_eq!(frozen.cell(0, 0)[0].height, 2);
    let alpha = f32::from(ICE_RGBA[3]) / 255.0;
    let through = opacity(3) * (1.0 - alpha);
    let expected = alpha + through;
    assert!((f32::from(ice.opacity) - expected * 255.0).abs() <= 1.0);
    for ((&ice_c, &ice_rgba), &open_c) in ice.rgb.iter().zip(&ICE_RGBA[..3]).zip(&open.rgb) {
        let blended = (f32::from(ice_rgba) * alpha + f32::from(open_c) * through) / expected;
        assert!((f32::from(ice_c) - blended).abs() <= 1.5);
    }
}

/// A pane in the air keeps its top, underside and sides, and stacked ones run from the lowest up.
#[test]
fn floating_glass_is_drawn_from_the_lowest_up() {
    let glass = |min_y: i16| ColumnSpan {
        min_y,
        max_y: min_y + 1,
        material: SEA,
        light: SKY,
        kind: SpanKind::Translucent,
        ..ColumnSpan::default()
    };
    let panes = resolve(&ColumnSummary::from_fn(|_, _| [glass(100), glass(90)]));
    let mesh = mesh_tile(&grid(0, |pos| {
        Some(if pos == ColumnPos::new(0, 0) {
            panes.clone()
        } else {
            SurfaceColumn::default()
        })
    }));
    let [solid, translucent] = layers(&mesh);
    assert!(solid.is_empty());
    assert_eq!(translucent.len(), 2 * 6);
    assert_eq!(area(&translucent, FACE_DOWN, 90), 256);
    assert!(translucent.is_sorted_by_key(|quad| quad.top));
}

/// More colours than the codes reach still each name a texel within reach.
#[test]
fn many_colours_share_the_nearest_texels() {
    let material = |cell: usize| MaterialId::from_network_hash(cell as u32 + 1);
    let rgb = |cell: usize| [(cell % 16 * 16) as u8, (cell / 16 * 16) as u8, 90];
    let palette = SurfacePalette::fixed((0..256).map(|cell| (material(cell), rgb(cell))));
    let glass = SurfaceResolver::new(&palette).column(&ColumnSummary::from_fn(|x, z| {
        [ColumnSpan {
            min_y: 80,
            max_y: 80,
            material: material(z * 16 + x),
            kind: SpanKind::Translucent,
            ..ColumnSpan::default()
        }]
    }));
    let mesh = mesh_tile(&grid(0, |_| Some(glass.clone())));
    let [_, translucent] = layers(&mesh);
    assert_eq!(area(&translucent, FACE_UP, 81), CELLS);
    let mut exact = 0;
    for quad in translucent.iter().filter(|quad| quad.face == FACE_UP) {
        let (cell, shown) = split_translucent_code(quad.colour);
        assert_eq!(shown, 1.0);
        let wanted = rgb((quad.z % 16 * 16 + quad.x % 16) as usize);
        exact += usize::from(mesh.colours[cell * 4..][..3] == wanted);
    }
    assert!(exact > 0);
}
