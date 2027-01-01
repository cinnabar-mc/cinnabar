use super::super::composite::TILE_BINDING;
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

/// One quad under the same viewport and scissor as a HUD publication.
fn hud_quad([left, top, right, bottom]: [f32; 4], [width, height]: [u32; 2]) -> UiRenderInput {
    let mut input = quad();
    input.viewport_size = [width, height];
    Arc::make_mut(&mut input.batches)[0].scissor = UiScissor::new(0, 0, width, height);
    for (vertex, position) in Arc::make_mut(&mut input.vertices).iter_mut().zip([
        [left, top],
        [right, top],
        [right, bottom],
        [left, bottom],
    ]) {
        vertex.position = position;
    }
    input
}

#[test]
fn tiles_round_outward_then_apply_half_open_scissors() {
    let mut input = hud_quad([63.9, 64.1, 127.1, 128.0], [192; 2]);
    let mut expected = UiTiles::EMPTY;
    expected.0[..3].fill(0b111_u64.to_le());
    assert_eq!(UiTiles::coverage(&input), expected);
    Arc::make_mut(&mut input.batches)[0].scissor = UiScissor::new(64, 64, 64, 64);
    let mut clipped = UiTiles::EMPTY;
    clipped.0[1] = 2_u64.to_le();
    assert_eq!(UiTiles::coverage(&input), clipped);
    assert_eq!(clipped.sparse_spans([129, 65]), Some(vec![[1, 2, 1, 0]]));
    assert_eq!(
        UiTiles::coverage(&moved(&input, [-256.0; 2])),
        UiTiles::EMPTY
    );
}

#[test]
fn tile_words_keep_distant_quads_separate_and_clip_partial_screen_edges() {
    let mut input = labels(
        &quad(),
        &[
            ("a", [-2.0, -3.0]),
            ("b", [2045.0, 68.0]),
            ("c", [3839.0, 2159.0]),
        ],
        true,
    );
    input.viewport_size = [3840, 2160];
    Arc::make_mut(&mut input.batches)[0].scissor = UiScissor::new(0, 0, 3840, 2160);
    let mut expected = UiTiles::EMPTY;
    expected.0[0] = 1_u64.to_le();
    expected.0[1] = (3_u64 << 31).to_le();
    expected.0[33] = (1_u64 << 59).to_le();
    assert_eq!(UiTiles::coverage(&input), expected);
    let corner = hud_quad([4095.0, 4095.0, 4200.0, 4200.0], [4096; 2]);
    let mask = UiTiles::coverage(&corner);
    assert_eq!(mask.sparse_spans([4096; 2]), Some(vec![[63, 64, 63, 0]]));
    assert_eq!(mask.bytes().last(), Some(&0x80));
    assert_eq!(mask.bytes().iter().filter(|&&b| b != 0).count(), 1);
}

#[test]
fn tiles_include_half_float_rounding_before_the_perspective_divide() {
    let mut input = hud_quad([4000.0, 10.0, 4030.5, 25.0], [4096, 128]);
    for vertex in Arc::make_mut(&mut input.vertices) {
        vertex.clip_w = 2.0;
        vertex.position = vertex.position.map(|p| p * 2.0);
        vertex.style_flags = render_api::UI_STYLE_HALF_FLOAT_XY;
    }
    assert_eq!(UiTiles::coverage(&input).0[0], (3_u64 << 62).to_le());
}

#[test]
fn posed_vertices_cover_their_scissor_across_palette_changes() {
    let mut input = hud_quad([2.0, 4.0, 8.0, 10.0], [256; 2]);
    for vertex in Arc::make_mut(&mut input.vertices) {
        vertex.style_flags = render_api::UI_STYLE_MODEL_VERTEX;
    }
    Arc::make_mut(&mut input.batches)[0].scissor = UiScissor::new(130, 70, 40, 44);
    let mut expected = UiTiles::EMPTY;
    expected.0[1] = 4_u64.to_le();
    assert_eq!(UiTiles::coverage(&input), expected);
}

#[test]
fn overlays_filters_and_uncertain_coverage_force_full_sampling() {
    let overlay = hud_quad([0.0, 0.0, 3440.0, 1440.0], [3440, 1440]);
    assert_eq!(UiTiles::coverage(&overlay), UiTiles::FULL);
    assert_eq!(UiTiles::coverage(&compact_quad(1.0)), UiTiles::FULL);
    for mode in [
        render_model::UI_BLEND_BACKDROP,
        render_model::UI_BLEND_FILTER,
    ] {
        let mut input = quad();
        Arc::make_mut(&mut input.batches)[0].blend_mode = mode;
        assert_eq!(UiTiles::coverage(&input), UiTiles::FULL);
    }
    let mut filtered = quad();
    Arc::make_mut(&mut filtered.batches)[0].filter_group = Some(1);
    assert_eq!(UiTiles::coverage(&filtered), UiTiles::FULL);
    let mut unbounded = quad();
    Arc::make_mut(&mut unbounded.vertices)[0].clip_w = 0.0;
    assert_eq!(UiTiles::coverage(&unbounded), UiTiles::FULL);
    let mut partial = quad();
    Arc::make_mut(&mut partial.batches)[0].index_count -= 1;
    assert_eq!(UiTiles::coverage(&partial), UiTiles::FULL);
}

#[test]
fn inverse_crosshair_and_world_batches_do_not_fill_the_alpha_layer() {
    let mut input = quad();
    Arc::make_mut(&mut input.batches)[0].blend_mode = UI_BLEND_INVERT;
    assert_eq!(UiTiles::coverage(&input), UiTiles::EMPTY);
    let mut input = quad();
    Arc::make_mut(&mut input.batches)[0].world_projection = 1;
    assert_eq!(UiTiles::coverage(&input), UiTiles::EMPTY);
}

#[test]
fn shader_reads_both_ends_of_each_tile_in_the_uploaded_mask() {
    use crate::gpu_snapshot::Gpu;
    let Some(gpu) = Gpu::for_fixture("HUD tile addressing") else {
        return;
    };
    let mut tiles = UiTiles::EMPTY;
    for y in 0..UiTiles::SIDE {
        let x = (y * 17) % UiTiles::SIDE;
        tiles.mark(UiScissor::new(x * UiTiles::SIDE, y * UiTiles::SIDE, 1, 1));
    }
    let uniform = gpu.words(
        bytemuck::cast_slice(tiles.bytes()),
        wgpu::BufferUsages::UNIFORM,
    );
    let shader = concat!(
        include_str!("../../ui_composite.wgsl"),
        "
        @group(0) @binding(7) var<storage, read_write> result: array<vec4<u32>>;
        @compute @workgroup_size(64)
        fn witness(@builtin(global_invocation_id) id: vec3<u32>) {
            let p = vec2<i32>(i32(id.x % 64u), i32(id.x / 64u)) * 64;
            result[id.x] = vec4(u32(occupied(p)), u32(occupied(p + 63)), 0u, 0u);
        }"
    );
    let results = gpu.compute_readback(
        shader,
        &[wgpu::BindGroupEntry {
            binding: TILE_BINDING,
            resource: uniform.as_entire_binding(),
        }],
        7,
        (UiTiles::SIDE * UiTiles::SIDE) as usize,
        UiTiles::SIDE,
    );
    for (index, value) in results.iter().enumerate() {
        let side = UiTiles::SIDE as usize;
        let set = u32::from(index % side == (index / side * 17) % side);
        assert_eq!(*value, [set, set, 0, 0], "tile {index}");
    }
}

#[test]
fn empty_crosshair_hud_and_overlay_composites_match_unmasked_pixels() {
    use crate::gpu_snapshot::{Draw, Gpu, SNAPSHOT_SIDE as SIDE};
    use wgpu::util::DeviceExt;
    let Some(gpu) = Gpu::for_fixture("sparse HUD composite") else {
        return;
    };
    let texture = |pixels: &[[u8; 4]], format| {
        gpu.device
            .create_texture_with_data(
                &gpu.queue,
                &wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: SIDE,
                        height: SIDE,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    texture_binding_view_dimension: None,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                bytemuck::cast_slice(pixels),
            )
            .create_view(&Default::default())
    };
    let len = (SIDE * SIDE) as usize;
    let scene = texture(
        &vec![[120, 48, 205, 81]; len],
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    let crosshair = UiScissor::new(SIDE / 2 - 4, SIDE / 2 - 4, 8, 8);
    for rectangles in [
        vec![],
        vec![crosshair],
        vec![
            crosshair,
            UiScissor::new(0, 0, 71, 22),
            UiScissor::new(33, SIDE - 20, SIDE - 45, 20),
        ],
        vec![UiScissor::new(0, 0, SIDE, SIDE)],
    ] {
        let mut pixels = vec![[0; 4]; len];
        let mut tiles = UiTiles::EMPTY;
        for rect in rectangles {
            tiles.mark(rect);
            for y in rect.y..rect.y + rect.height {
                for x in rect.x..rect.x + rect.width {
                    pixels[(y * SIDE + x) as usize] = match x % 3 {
                        0 => [72, 34, 11, 128],
                        1 => [43, 22, 17, 255],
                        _ => [8, 3, 0, 0],
                    };
                }
            }
        }
        let ui = texture(&pixels, super::super::composite::UI_LAYER_FORMAT);
        let uniform = gpu.words(
            bytemuck::cast_slice(tiles.bytes()),
            wgpu::BufferUsages::UNIFORM,
        );
        let entries = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&ui),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&scene),
            },
            wgpu::BindGroupEntry {
                binding: TILE_BINDING,
                resource: uniform.as_entire_binding(),
            },
        ];
        let draw = |fragment, bindings: &[_]| {
            gpu.render_srgb(
                include_str!("../../ui_composite.wgsl"),
                "composite_vertex",
                &[Draw {
                    fragment,
                    vertices: 0..3,
                    bindings,
                    blend: None,
                    write_depth: false,
                }],
            )
        };
        let baseline = draw("composite_fragment", &entries[..2]);
        let masked = draw("tiled_composite_fragment", &entries);
        assert!(baseline == masked, "a tile lost HUD pixels");
    }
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

/// Text labels as a HUD draws them, over `template`'s textures: a quad per glyph, 5 px wide on a
/// 6 px pitch and 8 px tall, in one batch per label or, when `merged`, one batch for all.
fn labels(template: &UiRenderInput, texts: &[(&str, [f32; 2])], merged: bool) -> UiRenderInput {
    let (mut vertices, mut indices, mut batches) = (Vec::new(), Vec::<u32>::new(), Vec::new());
    for (text, [x, y]) in texts {
        let first = if merged { 0 } else { indices.len() as u32 };
        for (column, glyph) in text.bytes().enumerate() {
            let base = vertices.len() as u32;
            let left = x + column as f32 * 6.0;
            vertices.extend(
                [
                    [left, *y],
                    [left + 5.0, *y],
                    [left + 5.0, y + 8.0],
                    [left, y + 8.0],
                ]
                .map(|position| UiRenderVertex {
                    position,
                    uv: [f32::from(glyph) / 128.0; 2],
                    ..template.vertices[0]
                }),
            );
            indices.extend([0, 1, 2, 0, 2, 3].map(|corner| base + corner));
        }
        if merged {
            batches.clear();
        }
        batches.push(UiRenderBatch::new(
            0,
            UiScissor::new(0, 0, 100, 80),
            first,
            indices.len() as u32 - first,
            UI_BLEND_ALPHA,
        ));
    }
    UiRenderInput {
        vertices: vertices.into(),
        indices: indices.into(),
        batches: batches.into(),
        ..template.clone()
    }
}

/// A growing or shrinking label used to clear and redraw the whole layer.
#[test]
fn a_label_changing_length_damages_only_its_old_and_new_glyphs() {
    let template = quad();
    let hud = |ping, merged| {
        let texts = [
            ("Score", [10.0, 10.0]),
            (ping, [10.0, 30.0]),
            ("Lobby", [10.0, 60.0]),
        ];
        labels(&template, &texts, merged)
    };
    for merged in [false, true] {
        let (short, long) = (hud("Ping: 9", merged), hud("Ping: 10", merged));
        assert_ne!(short.vertices.len(), long.vertices.len());
        assert_ne!(short.indices.len(), long.indices.len());
        // The 9 or 1 starts at x 46 and the 0 ends at 57, each padded by a pixel.
        let digits = UiDamage::Rect(UiScissor::new(45, 29, 13, 10));
        assert_eq!(plan(&short, &long), digits, "merged {merged}");
        assert_eq!(plan(&long, &short), digits, "merged {merged}");
        // A label that also moves damages where it was and where it is.
        let mut moved = long.clone();
        for vertex in &mut Arc::make_mut(&mut moved.vertices)[20..52] {
            vertex.position[0] += 20.0;
        }
        assert_eq!(
            plan(&short, &moved),
            UiDamage::Rect(UiScissor::new(9, 29, 69, 10)),
            "merged {merged}"
        );
    }
}

/// Batches after an inserted one keep their pixels though every index of theirs moves.
#[test]
fn a_label_appearing_or_leaving_damages_only_its_own_bounds() {
    let template = quad();
    let (first, second, last) = (
        ("Score", [10.0, 10.0]),
        ("Ping", [10.0, 30.0]),
        ("Lobby", [10.0, 60.0]),
    );
    let without = labels(&template, &[first, last], false);
    for texts in [
        [first, second, last],
        [second, first, last],
        [first, last, second],
    ] {
        let with = labels(&template, &texts, false);
        assert_ne!(without.batches.len(), with.batches.len());
        let label = UiDamage::Rect(UiScissor::new(9, 29, 25, 10));
        assert_eq!(plan(&without, &with), label);
        assert_eq!(plan(&with, &without), label);
    }
    let empty = labels(&template, &[], false);
    assert_eq!(
        plan(&empty, &labels(&template, &[second], false)),
        UiDamage::Rect(UiScissor::new(9, 29, 25, 10))
    );
}

/// Blending the same quad once more changes its pixels, so equal draws match at most once.
#[test]
fn another_copy_of_a_repeated_draw_still_damages_it() {
    let template = quad();
    let copies = |count| labels(&template, &vec![("A", [10.0, 10.0]); count], false);
    let glyph = UiDamage::Rect(UiScissor::new(9, 9, 7, 10));
    assert_eq!(plan(&copies(2), &copies(3)), glyph);
    assert_eq!(plan(&copies(3), &copies(1)), glyph);
}

/// Geometry before a segment moves its batches along without damaging it.
#[test]
fn a_segment_after_a_longer_one_keeps_its_pixels() {
    let template = quad();
    let last = ("Lobby", [10.0, 60.0]);
    let previous = labels(&template, &[("Ping", [10.0, 10.0]), last], false);
    let texts = [("Score", [10.0, 10.0]), ("Ping: 10", [10.0, 30.0]), last];
    let current = labels(&template, &texts, false);
    assert_eq!(
        plan_layer((&previous, 1..2), (&current, 2..3)),
        UiDamage::Unchanged
    );
    assert!(matches!(
        plan_layer((&previous, 0..1), (&current, 0..2)),
        UiDamage::Rect(_)
    ));
}

#[test]
fn a_longer_label_still_redraws_everything_under_other_layer_state() {
    let template = quad();
    let previous = labels(&template, &[("Ping: 9", [10.0, 30.0])], false);
    let longer = labels(&template, &[("Ping: 10", [10.0, 30.0])], false);
    for change in 0..9 {
        let mut next = longer.clone();
        match change {
            0 => next.viewport_size[0] += 1,
            1 => next.safe_area[0] += 1,
            2 => next.textures = Arc::new((*previous.textures).clone()),
            3 => Arc::make_mut(&mut next.batches)[0].blend_mode = render_model::UI_BLEND_FILTER,
            4 => Arc::make_mut(&mut next.batches)[0].blend_mode = UI_BLEND_INVERT,
            5 => Arc::make_mut(&mut next.batches)[0].depth_write = 1,
            6 => Arc::make_mut(&mut next.indices)[47] = u32::MAX,
            7 => Arc::make_mut(&mut next.vertices)[0].clip_w = f32::NAN,
            8 => {
                Arc::make_mut(&mut next.vertices)[0].style_flags = render_api::UI_STYLE_MODEL_VERTEX
            }
            _ => unreachable!(),
        }
        assert_eq!(plan(&previous, &next), UiDamage::Full, "change {change}");
    }
}

/// A clip change beside the growth is bounded by both clips.
#[test]
fn a_longer_label_under_a_new_clip_damages_both_clipped_bounds() {
    let template = quad();
    let mut previous = labels(&template, &[("Ping: 9", [10.0, 30.0])], false);
    let mut current = labels(&template, &[("Ping: 10", [10.0, 30.0])], false);
    Arc::make_mut(&mut previous.batches)[0].scissor = UiScissor::new(0, 0, 20, 80);
    Arc::make_mut(&mut current.batches)[0].scissor = UiScissor::new(40, 32, 60, 48);
    assert_eq!(
        plan(&previous, &current),
        UiDamage::Rect(UiScissor::new(9, 29, 49, 10))
    );
}

/// A model that leaves with its palette damages the bounds it had.
#[test]
fn a_removed_model_damages_its_retired_bounds() {
    let template = quad();
    let label = ("Lobby", [10.0, 60.0]);
    let without = labels(&template, &[label], false);
    let mut with = labels(&template, &[label, ("M", [40.0, 10.0])], false);
    for vertex in &mut Arc::make_mut(&mut with.vertices)[20..] {
        vertex.style_flags = render_api::UI_STYLE_MODEL_VERTEX;
    }
    Arc::make_mut(&mut with.batches)[1].isolated_depth_scope = Some(3);
    let bounds = UiScissor::new(38, 8, 20, 22);
    with.models = Arc::from([render_model::UiModelPose {
        scope: 3,
        bones: Arc::from([]),
        bounds,
    }]);
    assert_eq!(plan(&with, &without), UiDamage::Rect(bounds));
    assert_eq!(plan(&without, &with), UiDamage::Rect(bounds));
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

#[test]
fn checked_corner_change_covers_both_triangles_and_rejects_stale_layers() {
    let old = Arc::new(quad());
    let mut next = (*old).clone();
    Arc::make_mut(&mut next.vertices)[0].position = [76., 58.];
    let next = Arc::new(next);
    let patch = VertexUses::default().patch(&old, &next, std::slice::from_ref(&(0..1)));
    assert_eq!(patch.between(&old, &next), Some(plan(&old, &next)));
    assert!(patch.between(&quad(), &next).is_none());
    let mut tiles = UiTiles::coverage(&old);
    patch.extend(&mut tiles);
    let expected = UiTiles::coverage(&next);
    assert!(
        tiles
            .0
            .iter()
            .zip(expected.0)
            .all(|(actual, needed)| (*actual & needed) == needed)
    );
}

#[test]
fn shared_corner_damage_survives_stamp_wrap_and_topology_reset() {
    let old = Arc::new(quad());
    let next = Arc::new(moved(&old, [6., 9.]));
    let expected = Some(plan(&old, &next));
    let mut uses = VertexUses::default();
    for frame in 0..260 {
        if frame == 2 {
            uses.clear();
        }
        let patch = uses.patch(&old, &next, std::slice::from_ref(&(0..4)));
        assert_eq!(patch.between(&old, &next), expected);
    }
}
