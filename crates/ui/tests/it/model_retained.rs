//! A retained draw list re-emits only changed nodes and always equals a full build.

use std::sync::Arc;

use assets::{CompiledFontCatalog, FontPixels, FontTexturePage, GlyphMetrics, encode_font_catalog};
use sha2::{Digest, Sha256};
use ui::{
    RetainedDraw, SafeArea, TextEffects, TextLayout, TextLayoutCache, TextLayoutRequest,
    TextShadow, TextStyle, UiBlendMode, UiDrawList, UiError, UiLimits, UiMesh, UiMeshBatch,
    UiMeshVertex, UiNode, UiNodeId, UiPoint, UiRect, UiScale, UiTransform, UiTree, UiVisual,
};
/// Creates finite bounds for a fixture node.
fn rect(left: f32, top: f32, right: f32, bottom: f32) -> UiRect {
    UiRect::new(
        UiPoint::new(left, top).unwrap(),
        UiPoint::new(right, bottom).unwrap(),
    )
    .unwrap()
}

/// Creates a stable fixture node identity.
fn id(value: u32) -> UiNodeId {
    UiNodeId::new(value)
}

/// A two-page font: `A` on page 0, `B` on page 1, and an Arabic letter with a mark.
fn font() -> CompiledFontCatalog {
    let page = |index: u8| {
        let pixels = vec![255; 8].into_boxed_slice();
        FontTexturePage {
            source_path: format!("font/page{index}.png").into(),
            source_bytes: 8,
            source_sha256: [index + 1; 32],
            pixels_sha256: Sha256::digest(&pixels).into(),
            width: 2,
            height: 1,
            pixels: FontPixels::Rgba8(pixels.into()),
        }
    };
    let glyph = |codepoint, page| GlyphMetrics {
        codepoint,
        page,
        uv: if codepoint == 'C' {
            [1, 0, 2, 1]
        } else {
            [0, 0, 1, 1]
        },
        bearing: [0, 0],
        advance_64: 64,
    };
    let glyphs = [
        ('A', 0),
        ('B', 1),
        ('C', 0),
        ('ب', 0),
        ('\u{64e}', 0),
        ('\u{fffd}', 0),
    ]
    .map(|(codepoint, page)| glyph(codepoint, page));
    let bytes = encode_font_catalog([9; 32], &glyphs, &[page(0), page(1)]).unwrap();
    CompiledFontCatalog::decode(&bytes, [9; 32]).unwrap()
}

/// Lays out fixture text with fixed font metrics.
fn text(font: &CompiledFontCatalog, value: &str) -> Arc<TextLayout> {
    TextLayoutCache::new(4, 64 * 1024)
        .layout(TextLayoutRequest {
            text: value,
            style: TextStyle::default(),
            width_64: 64 * 64,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::default(),
            font,
            wrap: Default::default(),
        })
        .unwrap()
}

/// Creates one triangle whose geometry varies by offset.
fn mesh(offset: f32) -> Arc<UiMesh> {
    let vertex = |position: [f32; 2]| UiMeshVertex {
        terrain_mips: false,
        position,
        clip_z: 0.5,
        clip_w: 1.0,
        uv: [0.5, 0.5],
        color: [255; 4],
        style_flags: 0,
        alpha_test: false,
        model_light: 1.0,
        overlay_color: [0.0; 4],
    };
    Arc::new(
        UiMesh::new(
            vec![
                vertex([offset, 0.0]),
                vertex([1.0, offset]),
                vertex([0.0, 1.0]),
            ]
            .into(),
            vec![0, 1, 2].into(),
            vec![UiMeshBatch {
                texture_page: 2,
                index_range: 0..3,
                blend: UiBlendMode::Alpha,
                depth_test: true,
                depth_write: true,
                alpha_cutoff: Some(0.5),
            }]
            .into(),
        )
        .unwrap(),
    )
}

/// Creates a one-texel sprite on the requested page.
fn sprite(page: u16, color: [u8; 4]) -> UiVisual {
    UiVisual::Sprite {
        texture_page: page,
        uv: [0, 0, 1, 1],
        color,
    }
}

/// A clipped panel of sprites, shadowed text, a model and a nested clipped group.
fn hud(font: &CompiledFontCatalog) -> Vec<UiNode> {
    vec![
        UiNode::new(id(1), None, rect(0.0, 0.0, 200.0, 100.0)).with_clip_children(true),
        UiNode::new(id(2), Some(id(1)), rect(0.0, 0.0, 10.0, 10.0))
            .with_visual(sprite(0, [255; 4])),
        UiNode::new(id(3), Some(id(1)), rect(10.0, 0.0, 20.0, 10.0)).with_visual(sprite(0, [9; 4])),
        UiNode::new(id(4), Some(id(1)), rect(0.0, 20.0, 40.0, 30.0)).with_visual(UiVisual::Text {
            layout: text(font, "AB"),
            color: [255; 4],
            shadow: TextShadow::Offset64(64),
        }),
        UiNode::new(id(5), Some(id(1)), rect(50.0, 50.0, 80.0, 90.0))
            .with_visual(UiVisual::Mesh(mesh(0.0))),
        UiNode::new(id(6), Some(id(1)), rect(100.0, 0.0, 150.0, 40.0)).with_clip_children(true),
        UiNode::new(id(7), Some(id(6)), rect(0.0, 0.0, 30.0, 30.0))
            .with_visual(sprite(1, [255; 4])),
        UiNode::new(id(8), Some(id(6)), rect(20.0, 20.0, 80.0, 30.0))
            .with_visual(sprite(0, [255; 4])),
        UiNode::new(id(9), None, rect(150.0, 150.0, 160.0, 160.0)).with_visual(sprite(0, [1; 4])),
    ]
}

const VIEWPORT: [f32; 4] = [0.0, 0.0, 400.0, 300.0];
/// Returns the reference logical viewport.
fn viewport() -> UiRect {
    rect(VIEWPORT[0], VIEWPORT[1], VIEWPORT[2], VIEWPORT[3])
}

/// Builds a fresh draw list for comparison.
fn full(nodes: &[UiNode]) -> UiDrawList {
    let mut tree = UiTree::new(nodes.to_vec()).unwrap();
    tree.layout(viewport(), UiScale::new(2.0).unwrap(), SafeArea::ZERO)
        .unwrap();
    tree.build_draw_list_with(TextEffects::default()).unwrap()
}

/// A retained list and the nodes it was drawn from.
struct Retained {
    draw: RetainedDraw,
    last: Vec<UiNode>,
}

/// Builds a retained draw list and its previous node input.
fn retained(nodes: &[UiNode]) -> Retained {
    let draw = RetainedDraw::build(
        nodes,
        viewport(),
        UiScale::new(2.0).unwrap(),
        SafeArea::ZERO,
        TextEffects::default(),
    )
    .unwrap();
    Retained {
        draw,
        last: nodes.to_vec(),
    }
}

/// Updates the retained list at the reference viewport.
fn redraw(retained: &mut Retained, nodes: &[UiNode]) -> Option<ui::DrawUpdate> {
    retained.draw.update(
        &mut retained.last,
        nodes,
        viewport(),
        UiScale::new(2.0).unwrap(),
        SafeArea::ZERO,
        TextEffects::default(),
    )
}

/// Compares retained vertices, indices and batches with a fresh build.
fn assert_equal(retained: &Retained, nodes: &[UiNode]) {
    assert_eq!(retained.last, nodes);
    let expected = full(nodes);
    let actual = retained.draw.draw_list();
    assert_eq!(actual.vertices, expected.vertices);
    assert_eq!(actual.indices, expected.indices);
    assert_eq!(actual.batches, expected.batches);
}

#[test]
fn a_fresh_retained_list_equals_the_full_build() {
    let nodes = hud(&font());
    assert_equal(&retained(&nodes), &nodes);
}

#[test]
fn same_width_score_and_tint_changes_preserve_shadow_batches() {
    let font = font();
    let mut nodes = hud(&font);
    let mut draw = retained(&nodes);
    for (score, color) in [("CB", [32, 64, 128, 203]), ("AB", [255; 4])] {
        nodes[3] = nodes[3].clone().with_visual(UiVisual::Text {
            layout: text(&font, score),
            color,
            shadow: TextShadow::Offset64(64),
        });
        let update = redraw(&mut draw, &nodes).unwrap();
        assert!(!update.rebuilt);
        assert_eq!(update.vertices.len(), 1);
        assert_equal(&draw, &nodes);
    }
}

#[test]
fn transformed_hud_cells_slide_and_change_tint_without_drift() {
    let mut nodes = hud(&font());
    let mut draw = retained(&nodes);
    for u in [8u16, 16, 0, 8] {
        nodes[1] = nodes[1]
            .clone()
            .with_transform(UiTransform {
                linear: [1., 0.25, -0.125, 1.],
                translation: [f32::from(u) / 3., -0.75],
            })
            .with_visual(UiVisual::Sprite {
                texture_page: 0,
                uv: [u, 0, u + 8, 8],
                color: [u as u8, 81, 37, 210],
            });
        let update = redraw(&mut draw, &nodes).unwrap();
        assert!(!update.rebuilt);
        assert_eq!(update.vertices.len(), 1);
        assert_equal(&draw, &nodes);
    }
}

#[test]
fn a_shadowed_text_fade_and_clipped_sprite_slide_match_full_emission() {
    let mut nodes = hud(&font());
    let mut draw = retained(&nodes);
    for alpha in [192, 127, 0, 255] {
        let mut label = nodes[3].visual().clone();
        let UiVisual::Text { color, .. } = &mut label else {
            unreachable!()
        };
        color[3] = alpha;
        nodes[3] = nodes[3].clone().with_visual(label);
        let x = f32::from(alpha) / 7.0;
        nodes[6] = nodes[6].clone().with_bounds(rect(x, 0.0, x + 30.0, 30.0));
        let update = redraw(&mut draw, &nodes).unwrap();
        assert!(!update.rebuilt);
        assert_eq!(update.vertices.len(), 2);
        assert_equal(&draw, &nodes);
    }
}

#[test]
fn repeated_color_updates_reuse_emission_storage() {
    let mut nodes = (1..=512)
        .map(|index| {
            UiNode::new(id(index), None, rect(0.0, 0.0, 8.0, 8.0)).with_visual(sprite(0, [255; 4]))
        })
        .collect::<Vec<_>>();
    let mut draw = retained(&nodes);
    for color in [[240; 4], [220; 4], [200; 4]] {
        for node in &mut nodes {
            *node = node.clone().with_visual(sprite(0, color));
        }
        let (update, allocations) = test_alloc::count(|| redraw(&mut draw, &nodes).unwrap());
        assert_eq!(update.emitted, nodes.len());
        assert!(!update.rebuilt);
        if color != [240; 4] {
            assert!(
                allocations < 16,
                "color update allocated {allocations} times"
            );
        }
        assert_equal(&draw, &nodes);
    }
}

#[test]
fn viewport_clip_survives_retained_motion_without_changing_sibling_safe_clips() {
    let viewport = rect(0.0, 0.0, 320.0, 200.0);
    let safe = SafeArea::new(30.0, 20.0, 10.0, 10.0).unwrap();
    let mut previous = vec![
        UiNode::new(id(1), None, rect(-30.0, -20.0, 290.0, 180.0))
            .with_viewport_clip(viewport)
            .with_visual(UiVisual::Mesh(mesh(0.0))),
        UiNode::new(id(2), None, rect(0.0, 0.0, 40.0, 20.0)).with_visual(sprite(0, [255; 4])),
    ];
    let mut draw = RetainedDraw::build(
        &previous,
        viewport,
        UiScale::default(),
        safe,
        TextEffects::default(),
    )
    .unwrap();
    let mut next = previous.clone();
    next[0] = next[0]
        .clone()
        .with_bounds(rect(-25.0, -20.0, 295.0, 180.0))
        .with_visual(UiVisual::Mesh(mesh(0.2)));
    draw.update(
        &mut previous,
        &next,
        viewport,
        UiScale::default(),
        safe,
        TextEffects::default(),
    )
    .unwrap();
    let batches = &draw.draw_list().batches;
    assert_eq!(batches[0].clip, viewport);
    assert_eq!(batches[1].clip, rect(30.0, 20.0, 310.0, 190.0));
    let mut full = UiTree::new(next).unwrap();
    full.layout(viewport, UiScale::default(), safe).unwrap();
    assert_eq!(
        draw.draw_list().batches,
        full.build_draw_list().unwrap().batches
    );
}

#[test]
fn changing_only_a_viewport_clip_refreshes_cached_descendants() {
    let viewport = rect(0.0, 0.0, 320.0, 200.0);
    let safe = SafeArea::new(30.0, 20.0, 10.0, 10.0).unwrap();
    let mut previous = vec![
        UiNode::new(id(1), None, rect(0.0, 0.0, 100.0, 100.0)),
        UiNode::new(id(2), Some(id(1)), rect(0.0, 0.0, 30.0, 20.0))
            .with_visual(sprite(0, [255; 4])),
    ];
    let mut draw = RetainedDraw::build(
        &previous,
        viewport,
        UiScale::default(),
        safe,
        TextEffects::default(),
    )
    .unwrap();
    let mut next = previous.clone();
    next[0] = next[0].clone().with_viewport_clip(viewport);
    if draw
        .update(
            &mut previous,
            &next,
            viewport,
            UiScale::default(),
            safe,
            TextEffects::default(),
        )
        .is_none()
    {
        draw = RetainedDraw::build(
            &next,
            viewport,
            UiScale::default(),
            safe,
            TextEffects::default(),
        )
        .unwrap();
    }
    let mut full = UiTree::new(next).unwrap();
    full.layout(viewport, UiScale::default(), safe).unwrap();
    assert_eq!(
        draw.draw_list().batches,
        full.build_draw_list().unwrap().batches
    );
    assert_eq!(draw.draw_list().batches[0].clip, viewport);
}

#[test]
fn mesh_batch_limit_counts_only_emitted_meshes() {
    let viewport = viewport();
    let source = mesh(0.0);
    for visible in [
        0,
        UiLimits::MAX_DRAW_BATCHES,
        UiLimits::MAX_DRAW_BATCHES + 1,
    ] {
        let mut nodes =
            vec![UiNode::new(id(1), None, rect(0.0, 0.0, 0.0, 0.0)).with_clip_children(true)];
        nodes.extend((0..=UiLimits::MAX_DRAW_BATCHES).map(|index| {
            let node = UiNode::new(
                id(u32::try_from(index + 2).unwrap()),
                Some(id(1)),
                rect(0.0, 0.0, 10.0, 10.0),
            )
            .with_visual(UiVisual::Mesh(Arc::clone(&source)));
            if index < visible {
                node.with_viewport_clip(viewport)
            } else {
                node
            }
        }));
        let mut tree = UiTree::new(nodes.clone()).unwrap();
        tree.layout(viewport, UiScale::default(), SafeArea::ZERO)
            .unwrap();
        let retained = RetainedDraw::build(
            &nodes,
            viewport,
            UiScale::default(),
            SafeArea::ZERO,
            TextEffects::default(),
        );
        for result in [
            tree.build_draw_list(),
            retained.map(|draw| draw.draw_list().clone()),
        ] {
            if visible <= UiLimits::MAX_DRAW_BATCHES {
                let draw = result.unwrap();
                assert_eq!(draw.batches.len(), visible);
                assert_eq!(draw.vertices.len(), visible * 3);
                assert_eq!(draw.indices.len(), visible * 3);
            } else {
                assert!(matches!(
                    result,
                    Err(UiError::DrawBatchLimitExceeded { actual, limit })
                        if actual == visible && limit == UiLimits::MAX_DRAW_BATCHES
                ));
            }
        }
    }
}

#[test]
fn retained_builds_preserve_the_full_build_clip_depth_limit() {
    for depth in [UiLimits::MAX_CLIP_DEPTH, UiLimits::MAX_CLIP_DEPTH + 1] {
        let nodes: Vec<_> = (0..depth * 2)
            .map(|index| {
                UiNode::new(
                    id(u32::try_from(index + 1).unwrap()),
                    (index > 0).then(|| id(u32::try_from(index).unwrap())),
                    rect(0.0, 0.0, 10.0, 10.0),
                )
                .with_clip_children(index % 2 == 0)
            })
            .collect();
        let mut tree = UiTree::new(nodes.clone()).unwrap();
        tree.layout(viewport(), UiScale::default(), SafeArea::ZERO)
            .unwrap();
        let expected = tree.build_draw_list();
        let actual = RetainedDraw::build(
            &nodes,
            viewport(),
            UiScale::default(),
            SafeArea::ZERO,
            TextEffects::default(),
        );
        if depth == UiLimits::MAX_CLIP_DEPTH {
            assert!(expected.is_ok(), "non-clipping ancestors do not count");
            assert!(actual.is_ok(), "the clip-depth limit is inclusive");
        } else {
            let error = Some(UiError::ClipDepthExceeded {
                actual: depth,
                limit: UiLimits::MAX_CLIP_DEPTH,
            });
            assert_eq!(expected.err(), error);
            assert_eq!(actual.err(), error);
        }
    }
}

#[test]
fn recoloring_one_sprite_rewrites_only_its_vertices() {
    let mut nodes = hud(&font());
    let mut draw = retained(&nodes);
    nodes[2] = nodes[2].clone().with_visual(sprite(0, [200, 10, 10, 255]));
    let update = redraw(&mut draw, &nodes).expect("same shape");
    assert_eq!(update.emitted, 1);
    assert!(!update.rebuilt);
    assert_eq!(update.vertices.len(), 1);
    assert_eq!(update.vertices[0].len(), 4);
    assert_equal(&draw, &nodes);
}

#[test]
fn a_posed_model_rewrites_its_vertices_without_touching_batches() {
    let mut nodes = hud(&font());
    let mut draw = retained(&nodes);
    for step in 1..4 {
        nodes[4] = nodes[4]
            .clone()
            .with_visual(UiVisual::Mesh(mesh(step as f32 * 0.1)));
        let update = redraw(&mut draw, &nodes).expect("same shape");
        assert_eq!(update.emitted, 1);
        assert!(!update.rebuilt);
        assert_equal(&draw, &nodes);
    }
}

#[test]
fn longer_text_splices_its_glyphs_and_keeps_later_nodes() {
    let font = font();
    let mut nodes = hud(&font);
    let mut draw = retained(&nodes);
    for value in ["ABAB", "B", "", "AAB"] {
        nodes[3] = nodes[3].clone().with_visual(UiVisual::Text {
            layout: text(&font, value),
            color: [255; 4],
            shadow: TextShadow::Offset64(64),
        });
        let update = redraw(&mut draw, &nodes).expect("same shape");
        assert_eq!(update.emitted, 1);
        assert_equal(&draw, &nodes);
    }
}

#[test]
fn a_page_change_merges_and_splits_batches_like_a_full_build() {
    let mut nodes = hud(&font());
    let mut draw = retained(&nodes);
    for page in [1, 0, 3, 0] {
        nodes[1] = nodes[1].clone().with_visual(sprite(page, [255; 4]));
        let update = redraw(&mut draw, &nodes).expect("same shape");
        assert_eq!(update.emitted, 1);
        assert_equal(&draw, &nodes);
    }
}

#[test]
fn a_moved_group_emits_its_subtree_again() {
    let mut nodes = hud(&font());
    let mut draw = retained(&nodes);
    nodes[5] = nodes[5].clone().with_bounds(rect(90.0, 10.0, 120.0, 30.0));
    let update = redraw(&mut draw, &nodes).expect("same shape");
    assert_eq!(update.emitted, 3, "the group and its two children");
    assert_equal(&draw, &nodes);
    // Moving a node out of its parent's clip drops its quads entirely.
    nodes[6] = nodes[6]
        .clone()
        .with_bounds(rect(500.0, 500.0, 530.0, 530.0));
    redraw(&mut draw, &nodes).expect("same shape");
    assert_equal(&draw, &nodes);
}

#[test]
fn several_changes_in_one_frame_still_equal_the_full_build() {
    let font = font();
    let mut nodes = hud(&font);
    let mut draw = retained(&nodes);
    nodes[1] = nodes[1].clone().with_visual(sprite(1, [255; 4]));
    nodes[3] = nodes[3].clone().with_visual(UiVisual::Text {
        layout: text(&font, "BBA"),
        color: [3, 4, 5, 255],
        shadow: TextShadow::None,
    });
    nodes[8] = nodes[8].clone().with_visual(UiVisual::None);
    let update = redraw(&mut draw, &nodes).expect("same shape");
    assert_eq!(update.emitted, 3);
    assert!(update.rebuilt);
    assert_equal(&draw, &nodes);
}

#[test]
fn an_unchanged_frame_emits_nothing() {
    let nodes = hud(&font());
    let mut draw = retained(&nodes);
    let update = redraw(&mut draw, &nodes).expect("same shape");
    assert_eq!(update, ui::DrawUpdate::default());
}

#[test]
fn obfuscated_text_is_emitted_again_for_each_seed_like_a_full_build() {
    let font = font();
    let pool = ui::ObfuscationGlyphs::from_catalog(&font);
    let mut nodes = hud(&font);
    nodes[3] =
        UiNode::new(id(4), Some(id(1)), rect(0.0, 20.0, 40.0, 30.0)).with_visual(UiVisual::Text {
            layout: text(&font, "§kAB§rA"),
            color: [255; 4],
            shadow: TextShadow::Offset64(64),
        });
    let scale = UiScale::new(2.0).unwrap();
    let effects = |seed| TextEffects {
        palette: None,
        obfuscation_seed: seed,
        obfuscation: Some(&pool),
    };
    let full_at = |seed| {
        let mut tree = UiTree::new(nodes.clone()).unwrap();
        tree.layout(viewport(), scale, SafeArea::ZERO).unwrap();
        tree.build_draw_list_with(effects(seed)).unwrap()
    };
    let mut draw =
        RetainedDraw::build(&nodes, viewport(), scale, SafeArea::ZERO, effects(0)).unwrap();
    let mut glyphs =
        RetainedDraw::build(&nodes, viewport(), scale, SafeArea::ZERO, effects(0)).unwrap();
    let mut last = nodes.clone();
    let mut rebuilt = false;
    for seed in 1..64 {
        let update = draw
            .update(
                &mut last,
                &nodes,
                viewport(),
                scale,
                SafeArea::ZERO,
                effects(seed),
            )
            .expect("§k text keeps the retained list");
        assert_eq!(update.emitted, 1, "only the §k label is emitted again");
        rebuilt |= update.rebuilt;
        let reroll = glyphs.reroll_text(&nodes, effects(seed)).unwrap();
        assert_eq!(reroll, update, "only the same ranges change at seed {seed}");
        let expected = full_at(seed);
        let patched = glyphs.draw_list();
        assert_eq!(
            patched.vertices, expected.vertices,
            "glyph vertices at {seed}"
        );
        assert_eq!(patched.indices, expected.indices, "glyph indices at {seed}");
        assert_eq!(patched.batches, expected.batches, "glyph batches at {seed}");
        let actual = draw.draw_list();
        assert_eq!(actual.vertices, expected.vertices, "seed {seed}");
        assert_eq!(actual.indices, expected.indices, "seed {seed}");
        assert_eq!(actual.batches, expected.batches, "seed {seed}");
    }
    assert!(
        rebuilt,
        "some seed moves a scrambled glyph to the other page"
    );
}

#[test]
fn a_new_viewport_scale_needs_a_full_build() {
    let nodes = hud(&font());
    let mut draw = retained(&nodes);
    assert!(
        draw.draw
            .update(
                &mut draw.last,
                &nodes,
                viewport(),
                UiScale::new(1.0).unwrap(),
                SafeArea::ZERO,
                TextEffects::default(),
            )
            .is_none()
    );
}

/// `nodes` numbered from one in list order, as a frame's painters number them.
fn numbered(nodes: &[UiNode]) -> Vec<UiNode> {
    let number = |old: UiNodeId| {
        let index = nodes.iter().position(|node| node.id() == old).unwrap();
        id(u32::try_from(index + 1).unwrap())
    };
    nodes
        .iter()
        .map(|node| {
            node.clone()
                .renumbered(number(node.id()), node.parent().map(number))
        })
        .collect()
}

/// Hearts emptying or flashing add and remove nodes, which renumbers every later one: the list
/// must match a full build and emit only the nodes whose output changed.
#[test]
fn added_and_removed_nodes_match_a_full_build_and_keep_the_rest() {
    let base = hud(&font());
    let mut draw = retained(&base);
    for removed in [1, 2, 3, 6, 7, 8] {
        let mut fewer = base.clone();
        fewer.remove(removed);
        let fewer = numbered(&fewer);
        let update = redraw(&mut draw, &fewer).expect("a removed node keeps the list");
        assert!(update.rebuilt);
        // The model's batches carry its node's id, so renumbering emits it again.
        let renumbered = usize::from(removed < 4);
        assert_eq!(update.emitted, renumbered, "without node {removed}");
        assert_equal(&draw, &fewer);
        let update = redraw(&mut draw, &base).expect("an added node keeps the list");
        assert_eq!(update.emitted, 1 + renumbered, "with node {removed} back");
        assert_equal(&draw, &base);
    }
    // The reshaped list keeps taking ordinary updates.
    let mut recolored = base.clone();
    recolored[1] = recolored[1].clone().with_visual(sprite(0, [7; 4]));
    let update = redraw(&mut draw, &recolored).unwrap();
    assert_eq!((update.emitted, update.rebuilt), (1, false));
    assert_equal(&draw, &recolored);
}

/// A node moving between parents, or a parent ending its clip, changes what its subtree draws
/// under.
#[test]
fn reparented_nodes_and_changed_clips_match_a_full_build() {
    let base = hud(&font());
    let mut draw = retained(&base);
    let mut reparented = base.clone();
    reparented[7] = reparented[7].clone().with_identity(id(8), Some(id(1)));
    redraw(&mut draw, &reparented).expect("a reparented node keeps the list");
    assert_equal(&draw, &reparented);
    let mut unclipped = base.clone();
    unclipped[5] = unclipped[5].clone().with_clip_children(false);
    redraw(&mut draw, &unclipped).expect("a changed clip keeps the list");
    assert_equal(&draw, &unclipped);
    redraw(&mut draw, &[]).expect("an empty list keeps drawing");
    assert_equal(&draw, &[]);
    redraw(&mut draw, &base).expect("the screen returns");
    assert_equal(&draw, &base);
}

/// Ids order siblings, so a list out of id order draws in another order than it lists, and one
/// with a missing parent is no tree: both fall back to a full build.
#[test]
fn lists_out_of_draw_order_need_a_full_build() {
    let base = hud(&font());
    let mut swapped = base.clone();
    swapped.swap(1, 2);
    let mut orphaned = base.clone();
    orphaned[7] = orphaned[7].clone().with_identity(id(8), Some(id(40)));
    let mut repeated = base.clone();
    repeated.push(base[8].clone());
    for nodes in [swapped, orphaned, repeated] {
        assert!(redraw(&mut retained(&base), &nodes).is_none());
    }
}

/// Reuses one triangle's source vertices while retaining the requested number of indices.
fn repeated_mesh(corners: usize) -> Arc<UiMesh> {
    let source = mesh(0.0);
    let indices: Vec<u32> = (0..corners).map(|index| (index % 3) as u32).collect();
    let mut batch = source.batches()[0].clone();
    batch.index_range = 0..corners as u32;
    Arc::new(UiMesh::new(source.vertices().into(), indices.into(), vec![batch].into()).unwrap())
}

#[test]
fn over_budget_replacements_are_refused_before_materializing_a_mesh() {
    let small = mesh(0.0);
    let large = repeated_mesh((UiLimits::MAX_UI_VERTICES / 4) / 3 * 3);
    let mut previous: Vec<_> = (1..=7)
        .map(|number| {
            UiNode::new(id(number), None, rect(0.0, 0.0, 10.0, 10.0))
                .with_visual(UiVisual::Mesh(Arc::clone(&small)))
        })
        .collect();
    let mut retained = RetainedDraw::build(
        &previous,
        viewport(),
        UiScale::default(),
        SafeArea::ZERO,
        TextEffects::default(),
    )
    .unwrap();
    let next: Vec<_> = previous
        .iter()
        .map(|node| node.clone().with_visual(UiVisual::Mesh(Arc::clone(&large))))
        .collect();
    let before = test_alloc::thread_allocated_bytes();
    let result = retained.update(
        &mut previous,
        &next,
        viewport(),
        UiScale::default(),
        SafeArea::ZERO,
        TextEffects::default(),
    );
    let allocated = test_alloc::thread_allocated_bytes() - before;
    assert!(result.is_none());
    assert!(
        allocated < (large.indices().len() * std::mem::size_of::<ui::UiVertex>()) as u64,
        "rejected update allocated {allocated} bytes before aggregate admission"
    );
}

#[test]
fn a_later_shrink_keeps_an_earlier_growth_within_the_final_budget() {
    let small = mesh(0.0);
    let large = repeated_mesh((UiLimits::MAX_UI_VERTICES * 3 / 4) / 3 * 3);
    let mut previous = vec![
        UiNode::new(id(1), None, rect(0.0, 0.0, 10.0, 10.0))
            .with_visual(UiVisual::Mesh(small.clone())),
        UiNode::new(id(2), None, rect(0.0, 0.0, 10.0, 10.0))
            .with_visual(UiVisual::Mesh(large.clone())),
    ];
    let mut retained = RetainedDraw::build(
        &previous,
        viewport(),
        UiScale::default(),
        SafeArea::ZERO,
        TextEffects::default(),
    )
    .unwrap();
    let next = vec![
        previous[0].clone().with_visual(UiVisual::Mesh(large)),
        previous[1].clone().with_visual(UiVisual::Mesh(small)),
    ];
    retained
        .update(
            &mut previous,
            &next,
            viewport(),
            UiScale::default(),
            SafeArea::ZERO,
            TextEffects::default(),
        )
        .unwrap();
    let mut full = UiTree::new(next).unwrap();
    full.layout(viewport(), UiScale::default(), SafeArea::ZERO)
        .unwrap();
    let expected = full.build_draw_list().unwrap();
    assert_eq!(retained.draw_list().vertices, expected.vertices);
    assert_eq!(retained.draw_list().indices, expected.indices);
    assert_eq!(retained.draw_list().batches, expected.batches);
}

/// A GPU model's tint is uniform data and must leave all retained geometry untouched.
#[test]
fn changing_gpu_model_tint_emits_no_vertices() {
    let source = mesh(0.0);
    let skinned = Arc::new(
        UiMesh::skinned(
            source.vertices().into(),
            source.indices().into(),
            source.batches().into(),
        )
        .unwrap(),
    );
    let bounds = rect(0., 0., 64., 64.);
    let mut last = vec![
        UiNode::new(id(1), None, bounds).with_visual(UiVisual::TintedMesh {
            mesh: Arc::clone(&skinned),
            color: [255; 4],
        }),
    ];
    let mut retained = RetainedDraw::build(
        &last,
        bounds,
        UiScale::default(),
        SafeArea::ZERO,
        TextEffects::default(),
    )
    .unwrap();
    let original = retained.draw_list().clone();
    for alpha in [180, 90, 0, 255] {
        let next = [
            UiNode::new(id(1), None, bounds).with_visual(UiVisual::TintedMesh {
                mesh: Arc::clone(&skinned),
                color: [255, 255, 255, alpha],
            }),
        ];
        let update = retained
            .update(
                &mut last,
                &next,
                bounds,
                UiScale::default(),
                SafeArea::ZERO,
                TextEffects::default(),
            )
            .unwrap();
        assert_eq!(update.emitted, 0);
        assert!(update.vertices.is_empty());
        assert!(!update.rebuilt);
        assert_eq!(*retained.draw_list(), original);
    }
}

/// A shadowed 80 KiB label of one-pixel lines, `scroll` pixels up inside a ten-pixel clip.
fn scrolled_label(layout: &Arc<TextLayout>, scroll: f32) -> Vec<UiNode> {
    let height = layout.size_64()[1] as f32 / 64.0;
    vec![
        UiNode::new(id(1), None, rect(0.0, 20.0, 50.0, 30.0)).with_clip_children(true),
        UiNode::new(
            id(2),
            Some(id(1)),
            rect(0.0, -scroll, 50.0, height - scroll),
        )
        .with_visual(UiVisual::Text {
            layout: Arc::clone(layout),
            color: [255; 4],
            shadow: TextShadow::Offset64(64),
        }),
    ]
}

/// Counting every glyph of a long label rejected the whole frame, however little of it showed.
#[test]
fn long_labels_draw_only_the_lines_their_clip_shows() {
    let font = font();
    let label = text(&font, &"AAA\n".repeat(20 * 1024));
    let build = |nodes: &[UiNode]| {
        let mut tree = UiTree::new(nodes.to_vec()).unwrap();
        tree.layout(viewport(), UiScale::default(), SafeArea::ZERO)
            .unwrap();
        tree.build_draw_list().unwrap()
    };
    let mut last = scrolled_label(&label, 0.0);
    let mut retained = RetainedDraw::build(
        &last,
        viewport(),
        UiScale::default(),
        SafeArea::ZERO,
        TextEffects::default(),
    )
    .unwrap();
    for scroll in [0.0, 7.5, 10_000.0, 20_000.0] {
        let next = scrolled_label(&label, scroll);
        retained
            .update(
                &mut last,
                &next,
                viewport(),
                UiScale::default(),
                SafeArea::ZERO,
                TextEffects::default(),
            )
            .unwrap();
        let full = build(&next);
        assert_eq!(retained.draw_list().vertices, full.vertices);
        assert_eq!(retained.draw_list().indices, full.indices);
        assert_eq!(retained.draw_list().batches, full.batches);
        assert!(
            full.vertices.len() < 200 * 4,
            "off-clip lines must not draw"
        );
        // Every pixel row of the clip still has its line's glyph.
        for row in 20..30 {
            let middle = row as f32 + 0.25;
            assert!(
                full.vertices
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|quad| quad[0].position[1] <= middle && middle <= quad[2].position[1]),
                "row {row} is blank at scroll {scroll}"
            );
        }
    }
}

/// Marks stacked on one letter all draw in its place, where no clip hides them. A label full of
/// them must leave room for its own later text and for the rest of the frame.
#[test]
fn a_label_of_stacked_marks_leaves_the_rest_of_the_frame_drawn() {
    let font = font();
    let label = text(&font, &format!("§lب{}\nB", "\u{64e}".repeat(100_000)));
    assert_eq!(label.glyphs().len(), 100_002);
    let place = label.glyphs()[1].bounds_64;
    assert!(
        label.glyphs()[1..=100_000]
            .iter()
            .all(|glyph| glyph.bounds_64 == place)
    );
    for shadow in [TextShadow::None, TextShadow::Offset64(64)] {
        let nodes = [
            UiNode::new(id(1), None, rect(8.0, 8.0, 40.0, 40.0)).with_visual(UiVisual::Text {
                layout: Arc::clone(&label),
                color: [255; 4],
                shadow,
            }),
            UiNode::new(id(2), None, rect(0.0, 0.0, 8.0, 8.0)).with_visual(UiVisual::Solid {
                texture_page: 0,
                color: [9; 4],
            }),
        ];
        let draw = full(&nodes);
        assert!(draw.vertices.len() > UiLimits::MAX_UI_VERTICES / 3);
        assert_eq!(draw.vertices.last().unwrap().color, [9; 4]);
        assert!(
            draw.batches.iter().any(|batch| batch.texture_page == 1),
            "the line after the marks draws"
        );
        assert_eq!(retained(&nodes).draw.draw_list().vertices, draw.vertices);
    }
}

/// A form's opening animation transforms its labels, so culling must follow the drawn position.
#[test]
fn transformed_long_labels_keep_the_lines_moved_into_the_clip() {
    let font = font();
    let label = text(&font, &"AAA\n".repeat(20 * 1024));
    let mut nodes = scrolled_label(&label, 0.0);
    // Halves the label, then lifts line 1,000 to the top of the clip.
    nodes[1] = nodes[1].clone().with_transform(UiTransform {
        linear: [0.5, 0.0, 0.0, 0.5],
        translation: [0.0, -500.0],
    });
    let mut tree = UiTree::new(nodes).unwrap();
    tree.layout(viewport(), UiScale::default(), SafeArea::ZERO)
        .unwrap();
    let draw = tree.build_draw_list().unwrap();
    assert!(draw.vertices.len() < 400 * 4);
    let tops = || {
        draw.vertices
            .as_chunks::<4>()
            .0
            .iter()
            .map(|quad| quad[0].position[1])
    };
    assert!(tops().any(|top| top == 20.0) && tops().any(|top| top == 29.5));
}

#[test]
fn two_separated_removals_preserve_the_rows_between_them() {
    let mut rows: Vec<_> = (1..=50)
        .map(|i| {
            UiNode::new(id(i), None, rect(i as f32, 0.0, i as f32 + 1.0, 8.0))
                .with_visual(sprite(0, [i as u8; 4]))
        })
        .collect();
    let mut draw = retained(&rows);
    rows.remove(40);
    rows.remove(4);
    let rows = numbered(&rows);
    let update = redraw(&mut draw, &rows).unwrap();
    assert_eq!(update.emitted, 0);
    assert_equal(&draw, &rows);
}

#[test]
fn small_glyph_count_flips_reuse_storage_with_exact_draw_lengths() {
    let font = font();
    let mut nodes = hud(&font);
    let mut current = retained(&nodes);
    let mut buffers = [None; 2];
    for i in 0..8 {
        nodes[3] = nodes[3].clone().with_visual(UiVisual::Text {
            layout: text(&font, if i % 2 == 0 { "AAAAAA" } else { "AA" }),
            color: [255; 4],
            shadow: TextShadow::None,
        });
        redraw(&mut current, &nodes).unwrap();
        assert_equal(&current, &nodes);
        let list = current.draw.draw_list();
        let storage = (list.vertices.as_ptr(), list.indices.as_ptr());
        if let Some(previous) = buffers[i % 2] {
            assert_eq!(storage, previous);
        }
        buffers[i % 2] = Some(storage);
    }
}

/// Same-page sprite changes and a counter edit keep the HUD's draw order and clipping.
#[test]
fn heart_cells_hotbar_motion_and_counter_fades_match_full_emission() {
    let font = font();
    let mut nodes = hud(&font);
    let mut draw = retained(&nodes);
    for (x, alpha, label) in [(9u16, 200, "A"), (18, 100, "AA"), (0, 255, "B")] {
        let left = f32::from(x) / 3.0;
        nodes[1] = nodes[1]
            .clone()
            .with_bounds(rect(left, 1.25, left + 9.0, 10.25))
            .with_visual(UiVisual::Sprite {
                texture_page: 0,
                uv: [x + 9, 1, x, 10],
                color: [255, alpha, 200, alpha],
            });
        nodes[3] = nodes[3].clone().with_visual(UiVisual::Text {
            layout: text(&font, label),
            color: [255, 255, 255, alpha],
            shadow: TextShadow::Offset64(64),
        });
        let update = redraw(&mut draw, &nodes).unwrap();
        assert_eq!(update.emitted, 2);
        assert_equal(&draw, &nodes);
    }
}

#[test]
fn resizing_an_unclipped_panel_keeps_children_and_patches_animated_leaves() {
    let label = text(&font(), "AB");
    let make = |width, alpha, u| {
        vec![
            UiNode::new(id(1), None, rect(3.0, 2.0, width, 70.0)),
            UiNode::new(id(2), Some(id(1)), rect(0., 0., 10., 8.)).with_visual(sprite(0, [255; 4])),
            UiNode::new(id(3), Some(id(1)), rect(5., 1., 30., 18.))
                .with_transform(UiTransform {
                    linear: [1., 0.25, 0., 1.],
                    translation: [0.75, 0.],
                })
                .with_visual(UiVisual::Text {
                    layout: Arc::clone(&label),
                    color: [255, 255, 255, alpha],
                    shadow: TextShadow::Offset64(64),
                }),
            UiNode::new(id(4), Some(id(1)), rect(9., 0., 14., 5.)).with_visual(
                UiVisual::InvertedSprite {
                    texture_page: 0,
                    uv: [u, 0, u + 1, 1],
                },
            ),
        ]
    };
    let mut draw = retained(&make(70., 255, 1));
    // Exercise direct vertex patches first, then a parent resize on the same draw.
    let leaves = make(70., 160, 2);
    let update = redraw(&mut draw, &leaves).unwrap();
    assert_eq!(update.emitted, 2);
    assert!(!update.rebuilt);
    assert_equal(&draw, &leaves);
    for nodes in [make(55., 115, 3), make(80., 64, 0)] {
        let update = redraw(&mut draw, &nodes).unwrap();
        assert_eq!(update.emitted, 3);
        assert!(!update.rebuilt);
        assert_equal(&draw, &nodes);
    }
}
