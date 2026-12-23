use super::*;
use render_model::{UI_BLEND_INVERT, UiRenderBatch, UiTextureCatalog, UiTexturePage};

/// A reusable two-triangle quad whose shared texture catalog has stable identity.
fn quad() -> UiRenderInput {
    UiRenderInput {
        models: Default::default(),
        revision: 1,
        viewport_size: [100, 80],
        safe_area: [0; 4],
        vertices: [[10.0, 20.0], [30.0, 20.0], [30.0, 40.0], [10.0, 40.0]]
            .map(|position| UiRenderVertex {
                position,
                clip_z: 0.0,
                clip_w: 1.0,
                uv: [0.0; 2],
                color: [255; 4],
                style_flags: 0,
                alpha_cutoff: -1.0,
                model_light: 1.0,
                overlay_color: [0.0; 4],
            })
            .into(),
        indices: Arc::from([0, 1, 2, 0, 2, 3]),
        batches: Arc::from([UiRenderBatch::new(
            0,
            UiScissor::new(0, 0, 100, 80),
            0,
            6,
            UI_BLEND_ALPHA,
        )]),
        textures: Arc::new(
            UiTextureCatalog::new(
                vec![UiTexturePage::owned([1, 1], Arc::from([255; 4])).unwrap()],
                1,
            )
            .unwrap(),
        ),
    }
}

/// Publishes a position change without changing topology or the texture catalog.
fn moved(input: &UiRenderInput, offset: [f32; 2]) -> UiRenderInput {
    let mut next = input.clone();
    next.revision += 1;
    for vertex in Arc::make_mut(&mut next.vertices) {
        for (position, offset) in vertex.position.iter_mut().zip(offset) {
            *position += offset;
        }
    }
    next
}

#[test]
fn unchanged_publications_retain_pixels_across_revisions_and_buffer_identity() {
    let previous = quad();
    assert_eq!(plan(&previous, &previous), UiDamage::Unchanged);
    let mut next = previous.clone();
    next.revision += 1;
    next.vertices = previous.vertices.to_vec().into();
    next.indices = previous.indices.to_vec().into();
    next.batches = previous.batches.to_vec().into();
    assert_eq!(plan(&previous, &next), UiDamage::Unchanged);
}

#[test]
fn moving_quad_includes_old_and_new_coverage_rounded_outward() {
    let previous = quad();
    let next = moved(&previous, [40.25, -5.5]);
    assert_eq!(
        plan(&previous, &next),
        UiDamage::Rect(UiScissor::new(9, 13, 63, 28))
    );
}

#[test]
fn one_changed_vertex_invalidates_its_entire_triangle() {
    let previous = quad();
    let mut next = previous.clone();
    Arc::make_mut(&mut next.vertices)[1].position = [29.0, 21.0];
    assert_eq!(
        plan(&previous, &next),
        UiDamage::Rect(UiScissor::new(9, 19, 22, 22))
    );
}

#[test]
fn damage_intersects_each_batch_scissor_and_the_viewport() {
    let mut previous = quad();
    Arc::make_mut(&mut previous.batches)[0].scissor = UiScissor::new(20, 25, 15, 10);
    assert_eq!(
        plan(&previous, &moved(&previous, [80.0, 40.0])),
        UiDamage::Rect(UiScissor::new(20, 25, 15, 10))
    );
    let previous = moved(&quad(), [80.0, 40.0]);
    assert_eq!(
        plan(&previous, &moved(&previous, [10.0, 20.0])),
        UiDamage::Rect(UiScissor::new(89, 59, 11, 21))
    );
    let previous = moved(&quad(), [200.0, 200.0]);
    assert_eq!(
        plan(&previous, &moved(&previous, [10.0, 10.0])),
        UiDamage::Unchanged
    );
}

#[test]
fn every_changed_batch_contributes_only_its_scissored_coverage() {
    let mut previous = quad();
    previous.indices = Arc::from([0, 1, 2, 0, 1, 2]);
    previous.batches = Arc::from([
        UiRenderBatch::new(0, UiScissor::new(10, 20, 3, 4), 0, 3, UI_BLEND_ALPHA),
        UiRenderBatch::new(0, UiScissor::new(27, 36, 3, 4), 3, 3, UI_BLEND_ALPHA),
    ]);
    assert_eq!(
        plan(&previous, &moved(&previous, [1.0, 1.0])),
        UiDamage::Rect(UiScissor::new(10, 20, 20, 20))
    );
}

#[test]
fn viewport_safe_area_catalog_topology_and_batch_state_changes_redraw_everything() {
    let previous = quad();
    for change in 0..9 {
        let mut next = previous.clone();
        match change {
            0 => next.viewport_size[0] += 1,
            1 => next.safe_area[0] += 1,
            2 => next.textures = Arc::new((*previous.textures).clone()),
            3 => Arc::make_mut(&mut next.indices)[0] = 1,
            4 => next.vertices = next.vertices[..3].into(),
            5 => Arc::make_mut(&mut next.batches)[0].scissor.width -= 1,
            6 => Arc::make_mut(&mut next.batches)[0].blend_mode = UI_BLEND_INVERT,
            7 => Arc::make_mut(&mut next.batches)[0].depth_test = 1,
            8 => Arc::make_mut(&mut next.batches)[0].isolated_depth_scope = Some(1),
            _ => unreachable!(),
        }
        assert_eq!(plan(&previous, &next), UiDamage::Full, "change {change}");
    }
}

#[test]
fn depth_style_uv_color_and_material_edits_damage_existing_triangle_bounds() {
    let mut previous = quad();
    let batch = &mut Arc::make_mut(&mut previous.batches)[0];
    batch.depth_test = 1;
    batch.depth_write = 1;
    batch.isolated_depth_scope = Some(4);
    for change in 0..8 {
        let mut next = previous.clone();
        let vertex = &mut Arc::make_mut(&mut next.vertices)[1];
        match change {
            0 => vertex.clip_z = 0.5,
            1 => vertex.style_flags = render_api::UI_STYLE_ALPHA_TEST,
            2 => vertex.uv[0] = 0.5,
            3 => vertex.color[0] = 128,
            4 => vertex.alpha_cutoff = 0.25,
            5 => vertex.model_light = 0.75,
            6 => vertex.overlay_color[0] = 0.5,
            7 => vertex.clip_z = -0.0,
            _ => unreachable!(),
        }
        assert_eq!(
            plan(&previous, &next),
            UiDamage::Rect(UiScissor::new(9, 19, 22, 22)),
            "change {change}"
        );
    }
}

#[test]
fn positive_homogeneous_coordinates_are_divided_before_bounding() {
    let mut previous = quad();
    for vertex in Arc::make_mut(&mut previous.vertices) {
        vertex.position = vertex.position.map(|coordinate| coordinate * 2.0);
        vertex.clip_w = 2.0;
    }
    let next = moved(&previous, [20.0, 0.0]);
    assert_eq!(
        plan(&previous, &next),
        UiDamage::Rect(UiScissor::new(9, 19, 32, 22))
    );
}

/// A half-precision quad whose viewport includes both sides of the rounding boundary.
fn half_precision_quad([low, high]: [f32; 2], w: f32) -> UiRenderInput {
    let mut input = quad();
    input.viewport_size = [24_576; 2];
    let [width, height] = input.viewport_size;
    Arc::make_mut(&mut input.batches)[0].scissor = UiScissor::new(0, 0, width, height);
    for (vertex, position) in Arc::make_mut(&mut input.vertices).iter_mut().zip([
        [low, low],
        [high, low],
        [high, high],
        [low, high],
    ]) {
        vertex.position = position;
        vertex.clip_w = w;
        vertex.style_flags = render_api::UI_STYLE_HALF_FLOAT_XY;
    }
    input
}

/// Requires a partial replay covering every pixel in the shader's projected bounds.
fn assert_covers(damage: UiDamage, expected: UiScissor) {
    let UiDamage::Rect(actual) = damage else {
        panic!("expected partial damage covering {expected:?}, got {damage:?}");
    };
    assert!(actual.x <= expected.x && actual.y <= expected.y);
    assert!(actual.x + actual.width >= expected.x + expected.width);
    assert!(actual.y + actual.height >= expected.y + expected.height);
}

#[test]
fn half_precision_motion_damage_covers_old_and_new_edges_before_dividing_by_w() {
    for w in [0.5, 1.0, 2.0] {
        let previous = half_precision_quad([4098.0, 4099.0], w);
        let next = moved(&previous, [8.0; 2]);
        // The old edges round to 4096 and 4100; the new edges to 4104 and 4108.
        let low = (4096.0 / w) as u32;
        let size = (12.0 / w) as u32;
        assert_covers(
            plan_segment(&previous, &next, 0..1),
            UiScissor::new(low, low, size, size),
        );
    }
}

#[test]
fn half_precision_glint_damage_covers_rounded_edges_and_respects_scissors() {
    for w in [0.5, 1.0, 2.0] {
        let mut input = half_precision_quad([4098.0, 4099.0], w);
        for vertex in Arc::make_mut(&mut input.vertices) {
            vertex.style_flags |= UI_STYLE_GLINT;
        }
        let low = (4096.0 / w) as u32;
        let size = (4.0 / w) as u32;
        assert_covers(
            animated_batches(&input)[0],
            UiScissor::new(low, low, size, size),
        );
        let scissor = UiScissor::new(low, low, 1, 1);
        Arc::make_mut(&mut input.batches)[0].scissor = scissor;
        assert_eq!(animated_batches(&input), [UiDamage::Rect(scissor)]);
    }
}

#[test]
fn half_precision_subnormal_rounding_still_bounds_homogeneous_coverage() {
    let mut previous = half_precision_quad(
        [1.0 / 33_554_432.0, 3.0 / 33_554_432.0],
        1.0 / 137_438_953_472.0,
    );
    for vertex in Arc::make_mut(&mut previous.vertices) {
        vertex.style_flags |= UI_STYLE_GLINT;
    }
    let mut next = previous.clone();
    Arc::make_mut(&mut next.vertices)[0].color[0] = 128;
    // The coordinates round to 0 and 2^-23, projecting to 0 and 16384.
    let expected = UiScissor::new(0, 0, 16_384, 16_384);
    assert_covers(plan_segment(&previous, &next, 0..1), expected);
    assert_covers(animated_batches(&previous)[0], expected);
}

#[test]
fn half_precision_overflow_falls_back_to_full_damage() {
    for coordinate in [65_520.0, -65_520.0, f32::MAX] {
        let mut input = half_precision_quad([coordinate; 2], 1.0);
        for vertex in Arc::make_mut(&mut input.vertices) {
            vertex.style_flags |= UI_STYLE_GLINT;
        }
        assert_eq!(plan_segment(&input, &input, 0..1), UiDamage::Full);
        assert_eq!(animated_batches(&input), [UiDamage::Full]);
    }
}

#[test]
fn invalid_coordinates_and_projected_content_never_retain() {
    for change in 0..10 {
        let mut input = quad();
        let vertex = &mut Arc::make_mut(&mut input.vertices)[0];
        match change {
            0 => vertex.clip_w = 0.0,
            1 => vertex.clip_w = -1.0,
            2 => vertex.clip_w = f32::NAN,
            3 => vertex.clip_w = f32::INFINITY,
            4 => vertex.position[0] = f32::INFINITY,
            5 => vertex.clip_z = f32::NAN,
            6 => vertex.uv[0] = f32::NAN,
            7 => vertex.overlay_color[0] = f32::NAN,
            8 => vertex.clip_w = f32::from_bits(1),
            9 => Arc::make_mut(&mut input.batches)[0].world_projection = 1,
            _ => unreachable!(),
        }
        assert_eq!(plan(&input, &input), UiDamage::Full, "change {change}");
    }
}

#[test]
fn malformed_topology_scissors_and_scope_lifetimes_fall_back() {
    for change in 0..8 {
        let mut input = quad();
        match change {
            0 => Arc::make_mut(&mut input.indices)[0] = u32::MAX,
            1 => Arc::make_mut(&mut input.batches)[0].index_count = 5,
            2 => Arc::make_mut(&mut input.batches)[0].first_index = 3,
            3 => Arc::make_mut(&mut input.batches)[0].scissor.x = u32::MAX,
            4 => input.viewport_size[0] = 0,
            5 => input.safe_area = [u32::MAX, 0, 1, 0],
            6 => Arc::make_mut(&mut input.batches)[0].texture_page = 1,
            7 => {
                input.indices = Arc::from([0, 1, 2, 0, 1, 2, 0, 1, 2]);
                input.batches = [Some(1), None, Some(1)]
                    .into_iter()
                    .enumerate()
                    .map(|(index, scope)| {
                        UiRenderBatch::new(
                            0,
                            UiScissor::new(0, 0, 100, 80),
                            index as u32 * 3,
                            3,
                            UI_BLEND_ALPHA,
                        )
                        .with_isolated_depth_scope(scope)
                    })
                    .collect::<Vec<_>>()
                    .into();
            }
            _ => unreachable!(),
        }
        assert_eq!(plan(&input, &input), UiDamage::Full, "change {change}");
    }
}

#[test]
fn unused_changed_vertices_and_empty_inputs_have_no_pixel_damage() {
    let mut previous = quad();
    previous.indices = Arc::from([0, 1, 2]);
    Arc::make_mut(&mut previous.batches)[0].index_count = 3;
    let mut next = previous.clone();
    Arc::make_mut(&mut next.vertices)[3].color[0] = 0;
    assert_eq!(plan(&previous, &next), UiDamage::Unchanged);
    previous.vertices = Arc::from([]);
    previous.indices = Arc::from([]);
    previous.batches = Arc::from([]);
    assert_eq!(plan(&previous, &previous), UiDamage::Unchanged);
}

#[test]
fn subnormal_homogeneous_projection_falls_back_before_gpu_flush_to_zero() {
    for (w, position) in [
        (f32::from_bits(1), 60.0 * f32::from_bits(1)),
        (f32::MIN_POSITIVE, 60.0 * f32::MIN_POSITIVE),
        (f32::MIN_POSITIVE, f32::from_bits(1)),
        (2.0 * f32::MIN_POSITIVE, 125.0 * f32::MIN_POSITIVE),
    ] {
        let mut previous = quad();
        let vertex = &mut Arc::make_mut(&mut previous.vertices)[0];
        vertex.clip_w = w;
        vertex.position = [position; 2];
        let mut current = previous.clone();
        Arc::make_mut(&mut current.vertices)[0].color[0] = 128;
        assert_eq!(plan(&previous, &current), UiDamage::Full);
    }
}

/// Identical geometry still restores glint coverage whenever its clock or binding changes.
#[test]
fn glint_damage_is_clipped_and_unioned_without_invalidating_static_batches() {
    let mut input = quad();
    for vertex in Arc::make_mut(&mut input.vertices) {
        vertex.style_flags |= UI_STYLE_GLINT;
    }
    let animation = animated_batches(&input);
    assert_eq!(animation, [UiDamage::Rect(UiScissor::new(9, 19, 22, 22))]);
    assert_eq!(
        plan(&input, &input),
        UiDamage::Unchanged,
        "geometry and animation have separate lifetimes"
    );
    assert_eq!(animation[0].for_projection(false), UiDamage::Full);
    Arc::make_mut(&mut input.batches)[0].scissor = UiScissor::new(20, 25, 5, 5);
    assert_eq!(
        animated_batches(&input),
        [UiDamage::Rect(UiScissor::new(20, 25, 5, 5))]
    );
    Arc::make_mut(&mut input.vertices)[0].clip_w = -1.0;
    assert_eq!(animated_batches(&input), [UiDamage::Full]);
}

/// Geometry motion on the other side of an invert does not damage this alpha segment.
#[test]
fn changed_vertices_in_another_segment_preserve_independent_static_pixels() {
    let mut previous = quad();
    let mut vertices = previous.vertices.to_vec();
    vertices.extend(previous.vertices.iter().map(|vertex| UiRenderVertex {
        position: vertex.position.map(|x| x + 40.0),
        ..*vertex
    }));
    previous.vertices = vertices.into();
    previous.indices = Arc::from([0, 1, 2, 0, 2, 3, 0, 1, 2, 4, 5, 6, 4, 6, 7]);
    previous.batches = [
        UiRenderBatch::new(0, UiScissor::new(0, 0, 100, 80), 0, 6, UI_BLEND_ALPHA),
        UiRenderBatch::new(0, UiScissor::new(0, 0, 100, 80), 6, 3, UI_BLEND_INVERT),
        UiRenderBatch::new(0, UiScissor::new(0, 0, 100, 80), 9, 6, UI_BLEND_ALPHA),
    ]
    .into();
    let mut current = previous.clone();
    current.revision += 1;
    Arc::make_mut(&mut current.vertices)[4].color[0] = 50;
    assert_eq!(plan_segment(&previous, &current, 0..1), UiDamage::Unchanged);
    assert!(matches!(
        plan_segment(&previous, &current, 2..3),
        UiDamage::Rect(_)
    ));
}

/// The quick test may only admit what the exact one does, at every viewport and magnitude.
#[test]
fn plainly_supported_vertices_are_supported() {
    let values = [
        0.0,
        -0.0,
        f32::from_bits(1),
        f32::MIN_POSITIVE,
        1.0e-21,
        1.0e-20,
        0.3,
        1.0,
        1.5,
        2.0,
        960.0,
        65_519.0,
        65_520.0,
        65_536.0,
        65_537.0,
        f32::MAX,
        f32::INFINITY,
        f32::NAN,
    ];
    let mut plain = 0;
    for viewport in [[1, 1], [100, 80], [u32::MAX, u32::MAX]] {
        for position in values {
            for clip_w in values {
                for sign in [1.0, -1.0] {
                    let vertex = UiRenderVertex {
                        position: [sign * position, 1.0],
                        clip_w,
                        style_flags: render_api::UI_STYLE_HALF_FLOAT_XY,
                        ..quad().vertices[0]
                    };
                    if plainly_supported(&vertex) {
                        plain += 1;
                        assert!(
                            supported_vertex(&vertex, viewport),
                            "{vertex:?} {viewport:?}"
                        );
                    }
                }
            }
        }
    }
    assert!(plain > 0);
    assert!(plainly_supported(&quad().vertices[0]));
}

/// Changes past the first compared run are found, and an unsupported vertex there still redraws
/// the layer whether or not it changed.
#[test]
fn long_layers_find_late_changes_and_late_unsupported_vertices() {
    let mut previous = quad();
    let corners = previous.vertices.to_vec();
    previous.vertices = corners.iter().cycle().take(4 * 50).copied().collect();
    previous.indices = (0..50_u32)
        .flat_map(|quad| [0, 1, 2, 0, 2, 3].map(|corner| quad * 4 + corner))
        .collect();
    Arc::make_mut(&mut previous.batches)[0].index_count = 300;
    let mut next = previous.clone();
    Arc::make_mut(&mut next.vertices)[197].color[0] = 7;
    assert_eq!(
        plan(&previous, &next),
        UiDamage::Rect(UiScissor::new(9, 19, 22, 22))
    );
    assert_eq!(plan(&previous, &previous.clone()), UiDamage::Unchanged);
    let mut broken = previous.clone();
    Arc::make_mut(&mut broken.vertices)[198].clip_w = f32::NAN;
    assert_eq!(plan(&broken, &broken), UiDamage::Full);
    assert_eq!(plan(&broken, &previous), UiDamage::Full);
    assert_eq!(plan(&previous, &broken), UiDamage::Full);
}

/// Places compact model vertices at binary16 ties on a wide framebuffer.
fn compact_quad(clip_w: f32) -> UiRenderInput {
    let mut input = quad();
    input.viewport_size = [5120; 2];
    Arc::make_mut(&mut input.batches)[0].scissor = UiScissor::new(0, 0, 5120, 5120);
    for (vertex, position) in Arc::make_mut(&mut input.vertices).iter_mut().zip([
        [4098.0, 4098.0],
        [4126.0, 4098.0],
        [4126.0, 4126.0],
        [4098.0, 4126.0],
    ]) {
        vertex.position = position.map(|coordinate| coordinate * clip_w);
        vertex.clip_w = clip_w;
        vertex.style_flags = render_api::UI_STYLE_HALF_FLOAT_XY;
    }
    input
}

#[test]
fn compact_model_edits_damage_old_and_new_rounded_edges() {
    for clip_w in [0.5, 1.0, 2.0] {
        let previous = compact_quad(clip_w);
        for change in 0..3 {
            let mut current = previous.clone();
            for vertex in Arc::make_mut(&mut current.vertices) {
                match change {
                    0 => vertex.color[0] = 128,
                    1 => vertex.position = vertex.position.map(|value| value + 32.0 * clip_w),
                    2 => vertex.style_flags = 0,
                    _ => unreachable!(),
                }
            }
            let UiDamage::Rect(rect) = plan_segment(&previous, &current, 0..1) else {
                panic!("compact model edit must damage its rounded coverage");
            };
            let end = if change == 1 { 4160 } else { 4128 };
            assert!(rect.x <= 4096 && rect.y <= 4096);
            assert!(rect.x + rect.width >= end && rect.y + rect.height >= end);
        }
    }
}

#[test]
fn compact_model_glint_damages_rounded_edges() {
    for clip_w in [0.5, 1.0, 2.0] {
        let mut input = compact_quad(clip_w);
        for vertex in Arc::make_mut(&mut input.vertices) {
            vertex.style_flags |= UI_STYLE_GLINT;
        }
        let [UiDamage::Rect(rect)] = animated_batches(&input)[..] else {
            panic!("compact model glint must damage its rounded coverage");
        };
        assert!(rect.x <= 4096 && rect.y <= 4096);
        assert!(rect.x + rect.width >= 4128 && rect.y + rect.height >= 4128);
    }
}
