//! Vertical spans, their light and their identities as extraction finds them.

use std::sync::Arc;

use far_terrain::{
    ColumnSpan, MAX_COLUMN_SPANS, MaterialId, SpanKind, SpanLight, config::COVERED_SKY_LOSS,
    summarise_column,
};
use world::{LightChannel, SubChunkLight};

use crate::fixture::{
    AIR, GRASS, ICE, LEAVES, SAND, SAND_RGB, TORCH, TORCH_EMISSION, WATER, WATER_FILTER, column,
    context, material_id, palette, repacked_context, section, surface,
};

fn solid(min_y: i16, max_y: i16, block: u32, light: SpanLight) -> ColumnSpan {
    ColumnSpan {
        min_y,
        max_y,
        material: material_id(block),
        light,
        ..ColumnSpan::default()
    }
}

const OPEN_SKY: SpanLight = SpanLight::new(15, 0);
/// Estimated light below one solid span.
const COVERED: SpanLight = SpanLight::new(15 - COVERED_SKY_LOSS, 0);

#[test]
fn flat_ground_is_one_span_per_cell() {
    let ground = section(|_, y, _| [if y <= 3 { GRASS } else { AIR }, AIR]);
    let summary = summarise_column(&context(), &column([(4, ground)]));
    for spans in summary.cells() {
        assert_eq!(spans, [solid(64, 67, GRASS, OPEN_SKY)]);
    }
}

#[test]
fn a_bridge_keeps_the_ground_below_it() {
    let bridge = section(|x, y, _| match y {
        0..=2 => [SAND, AIR],
        10 | 11 if x < 4 => [GRASS, AIR],
        _ => [AIR, AIR],
    });
    let summary = summarise_column(&context(), &column([(0, bridge)]));
    assert_eq!(
        summary.spans(1, 7),
        [solid(10, 11, GRASS, OPEN_SKY), solid(0, 2, SAND, COVERED)]
    );
    assert_eq!(summary.spans(4, 7), [solid(0, 2, SAND, OPEN_SKY)]);
}

/// An island ends where its blocks do, over distant ground or over nothing.
#[test]
fn floating_islands_have_undersides() {
    let island = || section(|_, y, _| [if (4..=6).contains(&y) { GRASS } else { AIR }, AIR]);
    let ground = section(|_, y, _| [if y == 0 { SAND } else { AIR }, AIR]);
    let context = context();
    let over_ground = summarise_column(&context, &column([(9, island()), (0, ground)]));
    assert_eq!(
        over_ground.spans(8, 8),
        [solid(148, 150, GRASS, OPEN_SKY), solid(0, 0, SAND, COVERED)]
    );
    let over_nothing = summarise_column(&context, &column([(9, island())]));
    assert_eq!(over_nothing.spans(8, 8), [solid(148, 150, GRASS, OPEN_SKY)]);
}

#[test]
fn a_canopy_stands_clear_of_the_ground_except_at_its_trunk() {
    let tree = section(|x, y, z| match (x, y, z) {
        (_, 0..=2, _) => [GRASS, AIR],
        (8, 3..=9, 8) => [SAND, AIR],
        (6..=10, 8..=10, 6..=10) => [LEAVES, AIR],
        _ => [AIR, AIR],
    });
    let summary = summarise_column(&context(), &column([(0, tree)]));
    assert_eq!(
        summary.spans(6, 6),
        [solid(8, 10, LEAVES, OPEN_SKY), solid(0, 2, GRASS, COVERED)]
    );
    assert_eq!(summary.spans(8, 8), [solid(0, 10, LEAVES, OPEN_SKY)]);
    assert_eq!(summary.spans(0, 0), [solid(0, 2, GRASS, OPEN_SKY)]);
}

/// Water is its own span, so the floor's material and light survive under it.
#[test]
fn water_and_its_floor_are_separate_spans() {
    let lake = section(|_, y, _| match y {
        0..=1 => [SAND, AIR],
        2..=4 => [WATER, AIR],
        _ => [AIR, AIR],
    });
    let summary = summarise_column(&context(), &column([(0, lake)]));
    let water = ColumnSpan {
        kind: SpanKind::Water,
        ..solid(2, 4, WATER, OPEN_SKY)
    };
    let floor = solid(0, 1, SAND, SpanLight::new(15 - 3 * WATER_FILTER, 0));
    assert_eq!(summary.spans(3, 3), [water, floor]);
}

/// Ice is its own span too, so what it stands on is not drawn through as well.
#[test]
fn blended_blocks_are_separate_spans() {
    let pond = section(|x, y, _| match y {
        0..=1 => [SAND, AIR],
        2..=3 if x < 8 => [WATER, AIR],
        2..=3 => [SAND, AIR],
        4 => [ICE, AIR],
        _ => [AIR, AIR],
    });
    let summary = summarise_column(&context(), &column([(0, pond)]));
    let ice = ColumnSpan {
        kind: SpanKind::Translucent,
        ..solid(4, 4, ICE, OPEN_SKY)
    };
    let water = ColumnSpan {
        kind: SpanKind::Water,
        ..solid(2, 3, WATER, OPEN_SKY)
    };
    let floor = solid(0, 1, SAND, SpanLight::new(15 - 2 * WATER_FILTER, 0));
    assert_eq!(summary.spans(3, 3), [ice, water, floor]);
    assert_eq!(summary.spans(9, 3), [ice, solid(0, 3, SAND, OPEN_SKY)]);
}

/// A cell with more spans than fit keeps the visible top, the ones under it and the deepest.
#[test]
fn a_full_cell_keeps_its_top_and_its_deepest_span() {
    let striped = || section(|_, y, _| [if y % 2 == 1 { SAND } else { AIR }, AIR]);
    let source = column([(1, striped()), (0, striped())]);
    let summary = summarise_column(&context(), &source);
    let tops: Vec<i16> = summary.spans(5, 5).iter().map(|span| span.max_y).collect();
    let mut expected: Vec<i16> = (0..MAX_COLUMN_SPANS as i16 - 1)
        .map(|span| 31 - 2 * span)
        .collect();
    expected.push(1);
    assert_eq!(tops, expected);
    assert_eq!(summary, summarise_column(&context(), &source));
    assert_eq!(surface(&context(), &source).cell(5, 5)[0].height, 32);
}

/// Caves near the surface are kept; ground buried deeper is solid and need not be read.
#[test]
fn deep_caves_are_left_out() {
    let ground = || section(|_, _, _| [SAND, AIR]);
    let cave = |floor: u8| {
        section(move |_, y, _| {
            let open = (floor + 1..floor + 5).contains(&y);
            [if open { AIR } else { SAND }, AIR]
        })
    };
    let summary = summarise_column(
        &context(),
        &column([(3, ground()), (2, cave(7)), (1, ground()), (0, cave(7))]),
    );
    assert_eq!(
        summary.spans(2, 9),
        [solid(44, 63, SAND, OPEN_SKY), solid(32, 39, SAND, COVERED)]
    );
}

/// Light of one section, dark but for `cells` given as `(y, sky, block)` at x and z of 5.
fn lit(sky: u8, cells: &[(u8, u8, u8)]) -> Arc<SubChunkLight> {
    let mut light = SubChunkLight::uniform(0, sky, 1).unwrap();
    for &(y, sky, block) in cells {
        light.set(LightChannel::Sky, 5, y, 5, sky).unwrap();
        light.set(LightChannel::Block, 5, y, 5, block).unwrap();
    }
    Arc::new(light)
}

/// Solved light is kept as it is, including what a torch adds under a roof.
#[test]
fn solved_light_is_read_from_the_cell_above_each_span() {
    let bridge = section(|_, y, _| match y {
        0..=2 | 10 => [SAND, AIR],
        _ => [AIR, AIR],
    });
    let source = column([(0, bridge)]).with_light(vec![(0, lit(15, &[(11, 15, 4), (3, 2, 13)]))]);
    let summary = summarise_column(&context(), &source);
    assert_eq!(
        summary.spans(5, 5),
        [
            solid(10, 10, SAND, SpanLight::new(15, 4)),
            solid(0, 2, SAND, SpanLight::new(2, 13))
        ]
    );
}

/// A top flush with its section is lit from the section above, even one of air alone.
#[test]
fn light_crosses_section_boundaries() {
    let ground = section(|_, _, _| [SAND, AIR]);
    let source = column([(0, ground)]).with_light(vec![(1, lit(15, &[(0, 14, 7)]))]);
    let summary = summarise_column(&context(), &source);
    assert_eq!(
        summary.spans(5, 5),
        [solid(0, 15, SAND, SpanLight::new(14, 7))]
    );
}

/// Without solved light, open tops are fully lit and covered ones dimmer, never black. Dark
/// sky over an open top is light that was never solved.
#[test]
fn missing_light_falls_back_to_the_heightmap() {
    let bridge = || {
        section(|_, y, _| match y {
            0..=2 | 10 => [SAND, AIR],
            _ => [AIR, AIR],
        })
    };
    let expected = [solid(10, 10, SAND, OPEN_SKY), solid(0, 2, SAND, COVERED)];
    let unlit = column([(0, bridge())]);
    let summary = summarise_column(&context(), &unlit);
    assert_eq!(summary.spans(5, 5), expected);
    let placeholder = unlit.with_light(vec![(0, lit(0, &[]))]);
    let summary = summarise_column(&context(), &placeholder);
    assert_eq!(summary.spans(5, 5), expected);
}

/// Light sources still glow where no light was solved.
#[test]
fn missing_light_keeps_the_glow_of_a_torch() {
    let camp = section(|x, y, _| match (x, y) {
        (_, 0) => [SAND, AIR],
        (5, 1) => [TORCH, AIR],
        _ => [AIR, AIR],
    });
    let summary = summarise_column(&context(), &column([(0, camp)]));
    assert_eq!(
        summary.spans(5, 5)[0].light,
        SpanLight::new(15, TORCH_EMISSION)
    );
    assert_eq!(summary.spans(6, 5)[0].light, OPEN_SKY);
}

/// One world summarises to the same bytes under any pack and either kind of block ID, and
/// takes the colours of whichever pack is active.
#[test]
fn summaries_do_not_depend_on_the_pack_or_the_block_id_mode() {
    const GREEN: [u8; 3] = [30, 200, 70];
    let ground = |hash: u32| {
        let block = move |id: u32| if id == AIR { AIR } else { id + hash };
        column([(
            0,
            section(move |x, y, _| match (x, y) {
                (_, 0..=2) => [block(SAND), AIR],
                (0..=7, 3) => [block(GRASS), AIR],
                _ => [AIR, AIR],
            }),
        )])
    };
    let (vanilla, repacked) = (context(), repacked_context(GREEN));
    let stored = summarise_column(&vanilla, &ground(0));
    assert_eq!(
        summarise_column(&repacked, &ground(0)).encode(),
        stored.encode()
    );
    let hashed = far_terrain::SurfaceContext {
        mode: assets::NetworkIdMode::Hashed,
        ..context()
    };
    let hash = material_id(0).network_hash();
    assert_eq!(
        summarise_column(&hashed, &ground(hash)).encode(),
        stored.encode()
    );

    let colour = |context: &far_terrain::SurfaceContext| {
        far_terrain::SurfaceResolver::new(&palette(context))
            .column(&stored)
            .cell(9, 9)[0]
            .rgb
    };
    assert_eq!(colour(&vanilla), SAND_RGB);
    assert_eq!(colour(&repacked), GREEN);
}

/// A block the session cannot name is still ground.
#[test]
fn unnamed_blocks_are_solid_and_unknown() {
    let ground = section(|_, y, _| [if y == 0 { 500 } else { AIR }, AIR]);
    let summary = summarise_column(&context(), &column([(0, ground)]));
    assert_eq!(summary.spans(0, 0)[0].material, MaterialId::UNKNOWN);
    assert_eq!(summary.spans(0, 0)[0].kind, SpanKind::Solid);
}
