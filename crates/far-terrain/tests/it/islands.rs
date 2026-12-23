//! Islands over the void, as in the End: true undersides, nothing below them and no sky light.

use std::sync::Arc;

use far_terrain::{
    ColumnPos, FACE_DOWN, FACE_UP, SpanLight, SurfaceColumn, SurfaceScan, SurfaceSlice, TileMesh,
    config::{BURIED_DEPTH_BLOCKS, LEVEL_COUNT},
    mesh_tile, summarise_column,
};
use world::SubChunkLight;

use crate::{
    fixture::{
        AIR, FLOWER, GRASS, SAND, TORCH, TORCH_EMISSION, column, context, islands_context, section,
        surface,
    },
    mesh::{area, grid, is_side, quads},
};

/// Top and bottom faces of [`thick_island`].
const TOP: i16 = 64;
const UNDERSIDE: i16 = 16;
const _: () = assert!((TOP - UNDERSIDE) as i32 > BURIED_DEPTH_BLOCKS);

/// A whole column of blocks deeper than ground is followed, ending flush with a section.
fn thick_island() -> far_terrain::ColumnSnapshot {
    let solid = section(|_, _, _| [SAND, AIR]);
    column((1..4).map(|y| (y, solid.clone())))
}

/// `island` alone in the void, all of whose columns are known to be air.
fn afloat(level: u8, island: &SurfaceColumn) -> TileMesh {
    mesh_tile(&grid(level, |pos| {
        Some(if pos == ColumnPos::new(0, 0) {
            island.clone()
        } else {
            SurfaceColumn::default()
        })
    }))
}

/// Ground this deep has no known bottom, but an island's is found and drawn at every level.
#[test]
fn thick_islands_keep_their_undersides() {
    let ground = surface(&context(), &thick_island()).cell(3, 3)[0];
    assert!(ground.rooted, "the same blocks as ground go on below");

    let island = surface(&islands_context(), &thick_island());
    let run = island.cell(3, 3)[0];
    assert_eq!(
        (run.height, run.bottom, run.rooted),
        (TOP, UNDERSIDE, false)
    );
    for level in 0..LEVEL_COUNT {
        let quads = quads(&afloat(level, &island));
        let cells = (16_u32 >> level).pow(2);
        assert_eq!(area(&quads, FACE_UP, TOP), cells, "level {level}");
        assert_eq!(area(&quads, FACE_DOWN, UNDERSIDE), cells, "level {level}");
    }
}

/// Sides stop where the island does, whatever the level: no curtain hangs into the void.
#[test]
fn island_sides_never_reach_into_the_void() {
    // A slope of undersides, with a pillar on top and a plant that is seen through.
    let island = section(|x, y, z| match y {
        15 if (x, z) == (4, 4) => [FLOWER, AIR],
        12.. if x < 4 && z < 4 => [GRASS, AIR],
        12.. => [AIR, AIR],
        _ if y >= x / 2 => [SAND, AIR],
        _ => [AIR, AIR],
    });
    let island = surface(&islands_context(), &column([(3, island)]));
    for level in 0..LEVEL_COUNT {
        let mesh = afloat(level, &island);
        let quads = quads(&mesh);
        assert!(quads.iter().any(is_side), "level {level}");
        assert!(quads.iter().any(|quad| quad.face == FACE_DOWN));
        for quad in &quads {
            assert!(quad.bottom >= 48 && quad.top <= 64, "level {level}");
        }
        assert!(mesh.min_y >= 48, "level {level}");
    }
}

/// Every island of a stack is found, down to the lowest one far below the highest.
#[test]
fn islands_below_islands_are_kept() {
    let solid = section(|_, _, _| [SAND, AIR]);
    let slab = section(|_, y, _| [if y == 5 { GRASS } else { AIR }, AIR]);
    let stack = column([
        (0, slab),
        (5, solid.clone()),
        (6, solid.clone()),
        (7, solid),
    ]);
    let island = surface(&islands_context(), &stack);
    let runs: Vec<_> = island
        .cell(8, 8)
        .iter()
        .map(|run| (run.height, run.bottom, run.rooted))
        .collect();
    assert_eq!(runs, [(128, 80, false), (6, 5, false)]);
}

/// Without a sky the light is what blocks give off: solved where known, estimated elsewhere.
#[test]
fn islands_have_no_sky_light() {
    let island = || {
        section(|x, y, _| match (x, y) {
            (_, 0..=2) => [SAND, AIR],
            (5, 3) => [TORCH, AIR],
            _ => [AIR, AIR],
        })
    };
    let unlit = summarise_column(&islands_context(), &column([(3, island())]));
    assert_eq!(unlit.spans(0, 0)[0].light, SpanLight::new(0, 0));
    assert_eq!(
        unlit.spans(5, 0)[0].light,
        SpanLight::new(0, TORCH_EMISSION)
    );
    let light = Arc::new(SubChunkLight::uniform(7, 0, 1).unwrap());
    let lit = column([(3, island())]).with_light(vec![(3, light)]);
    let lit = summarise_column(&islands_context(), &lit);
    assert_eq!(lit.spans(0, 0)[0].light, SpanLight::new(0, 7));
}

/// Copied slices give the same summary as a whole column, though the scan never ends early.
#[test]
fn sliced_islands_match_full_extraction() {
    let context = islands_context();
    let source = thick_island();
    let mut scan = SurfaceScan::default();
    let mut cursor = None;
    loop {
        let slice = source.surface_slice(cursor, SurfaceSlice::MIN_BYTES);
        scan.apply(&context, &slice);
        assert!(!scan.is_complete());
        cursor = slice.next();
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(
        scan.finish().encode(),
        summarise_column(&context, &source).encode()
    );
}
