use crate::{actor_raster, gpu_snapshot};
use bevy::math::{Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;

const CHART_TEXTURE_SIDE: u32 = 48;
const CHART_START_X: [u32; 2] = [18, 4];
const CHART_START_Y: u32 = 21;
const CHART_SIZE: [u32; 2] = [12, 13];

/// Places a transparent face next to unrelated opaque artwork inside one texture.
fn transparent_region_plane() -> Vec<render_model::ActorRigVertex> {
    let mut vertices = actor_raster::cube([16, 0, 16], true, false);
    for vertex in &mut vertices {
        // A fractional screen edge exercises coverage where the face starts between samples.
        vertex.position[0] = vertex.position[0] * 0.75 + 0.00137;
        vertex.uv[0] += 0.5;
        vertex.back_uv[0] += 0.5;
    }
    vertices
}

#[test]
fn actor_cutout_does_not_draw_artwork_outside_a_transparent_face_region() {
    let Some(gpu) = gpu_snapshot::Gpu::for_fixture(
        "actor_cutout_does_not_draw_artwork_outside_a_transparent_face_region",
    ) else {
        return;
    };
    let plane = transparent_region_plane();
    let material = crate::actor::test_material::TestMaterial {
        alpha_test: true,
        cull: false,
        depth_write: true,
        ..Default::default()
    }
    .material(assets::EntityRenderMaterial::Default);
    for below in [false, true] {
        let raster = |texels| {
            actor_raster::raster_material_with_state(
                &gpu,
                &plane,
                material,
                below,
                texels,
                false,
                false,
                render_model::pack_actor_light_without_lightmap(),
                0,
                0,
                &[super::SHADER_DEF],
                gpu_snapshot::RasterState {
                    multisample: wgpu::MultisampleState {
                        count: 4,
                        alpha_to_coverage_enabled: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
        };
        let background = raster([[0; 4]; 2]);
        let opaque = raster([[0; 4], [0, 255, 0, 255]]);
        let center = (gpu_snapshot::SNAPSHOT_SIDE as usize / 2
            * gpu_snapshot::SNAPSHOT_SIDE as usize
            + gpu_snapshot::SNAPSHOT_SIDE as usize / 2)
            * 4;
        assert!(opaque[center + 1] > background[center + 1] + 50);
        let unrelated_artwork = raster([[255, 0, 0, 255], [0; 4]]);
        assert_eq!(
            unrelated_artwork, background,
            "opaque texels outside a fully transparent face must not become its coverage; below={below}"
        );
    }
}

/// Gives two opposing faces independent interior charts in a non-power-of-two texture.
fn chart_plane() -> Vec<render_model::ActorRigVertex> {
    let mut vertices = actor_raster::cube([16, 0, 16], true, true);
    for vertex in &mut vertices {
        let side = usize::from(vertex.normal[1] < 0.0);
        let local_u = vertex.uv[0] * 2.0 - side as f32;
        vertex.uv = [
            (CHART_START_X[side] as f32 + local_u * CHART_SIZE[0] as f32)
                / CHART_TEXTURE_SIDE as f32,
            (CHART_START_Y as f32 + vertex.uv[1] * CHART_SIZE[1] as f32)
                / CHART_TEXTURE_SIDE as f32,
        ];
        vertex.back_uv = vertex.uv;
    }
    vertices
}

/// Paints original charts without borrowing artwork from a resource pack.
fn chart_texture(interior: [u8; 4], exterior: [u8; 4]) -> Vec<[u8; 4]> {
    let mut texels = vec![exterior; (CHART_TEXTURE_SIDE * CHART_TEXTURE_SIDE) as usize];
    for start_x in CHART_START_X {
        for y in CHART_START_Y..CHART_START_Y + CHART_SIZE[1] {
            for x in start_x..start_x + CHART_SIZE[0] {
                texels[(y * CHART_TEXTURE_SIDE + x) as usize] = interior;
            }
        }
    }
    texels
}

/// Saves original GPU controls and subject images only when a capture directory is requested.
fn capture_chart(name: &str, pixels: &[u8]) {
    let Some(directory) = std::env::var_os("CINNABAR_ACTOR_CHART_SNAPSHOT_DIR") else {
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    image::save_buffer(
        directory.join(format!("{name}.png")),
        pixels,
        gpu_snapshot::SNAPSHOT_SIDE,
        gpu_snapshot::SNAPSHOT_SIDE,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

/// Draws chart coverage with a shared camera and an illumination-independent control.
fn raster_chart(
    gpu: &gpu_snapshot::Gpu,
    plane: &[render_model::ActorRigVertex],
    below: bool,
    phase: f32,
    samples: u32,
    coverage: bool,
    texels: &[[u8; 4]],
) -> Vec<u8> {
    let material = crate::actor::test_material::TestMaterial {
        alpha_test: true,
        cull: true,
        depth_write: true,
        ..Default::default()
    }
    .material(assets::EntityRenderMaterial::Default);
    let sign = if below { -1.0 } else { 1.0 };
    let clip = Mat4::from_cols(
        Vec4::new(0.75, 0.16, 0.0, 0.35),
        Vec4::ZERO,
        Vec4::new(-0.08 * sign, -0.65 * sign, 0.0, 0.2),
        Vec4::new(
            phase * 2.0 / gpu_snapshot::SNAPSHOT_SIDE as f32,
            phase * 2.0 / gpu_snapshot::SNAPSHOT_SIDE as f32,
            0.5,
            1.0,
        ),
    );
    actor_raster::raster_material_in_scene(
        gpu,
        plane,
        material,
        actor_raster::RasterScene {
            view: &gpu_snapshot::view(clip, Vec3::ZERO),
            world_from_actor: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            texture_size: [CHART_TEXTURE_SIDE; 2],
            texels,
        },
        true,
        false,
        0,
        0,
        0,
        if coverage { &[super::SHADER_DEF] } else { &[] },
        gpu_snapshot::RasterState {
            multisample: wgpu::MultisampleState {
                count: samples,
                alpha_to_coverage_enabled: coverage,
                ..Default::default()
            },
            ..Default::default()
        },
    )
}

#[test]
fn actor_transparent_charts_remain_empty_at_perspective_multisample_edges() {
    let Some(gpu) = gpu_snapshot::Gpu::for_fixture(
        "actor_transparent_charts_remain_empty_at_perspective_multisample_edges",
    ) else {
        return;
    };
    let plane = chart_plane();

    let blank = chart_texture([0; 4], [0; 4]);
    let opaque = chart_texture([0, 255, 0, 255], [0; 4]);
    let unrelated = chart_texture([0; 4], [255, 0, 0, 255]);
    let mut failures = Vec::new();
    for below in [false, true] {
        for phase in [0.0, 0.13, 0.37, 0.61, 0.87] {
            for (samples, coverage) in [(1, false), (4, false), (4, true)] {
                let raster = |texels: &[[u8; 4]]| {
                    raster_chart(&gpu, &plane, below, phase, samples, coverage, texels)
                };
                let background = raster(&blank);
                let positive = raster(&opaque);
                let positive_pixels = positive
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(background.as_chunks::<4>().0.iter())
                    .filter(|(pixel, clear)| pixel[1] > clear[1] + 50)
                    .count();
                assert!(
                    positive_pixels > 2_000,
                    "the selected face must actually draw: below={below} phase={phase} samples={samples} coverage={coverage} positive_pixels={positive_pixels}"
                );
                let subject = raster(&unrelated);
                if !below && phase == 0.13 {
                    let case = format!("samples-{samples}-coverage-{coverage}");
                    capture_chart(&format!("{case}-background"), &background);
                    capture_chart(&format!("{case}-opaque"), &positive);
                    capture_chart(&format!("{case}-subject"), &subject);
                }
                let changed_pixels = subject
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(background.as_chunks::<4>().0.iter())
                    .filter(|(pixel, clear)| pixel != clear)
                    .count();
                eprintln!(
                    "below={below} phase={phase} samples={samples} coverage={coverage}: \
                     positive_pixels={positive_pixels} outside_chart_pixels={changed_pixels}"
                );
                if changed_pixels != 0 {
                    failures.push((below, phase, samples, coverage, changed_pixels));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "unrelated artwork must not appear on transparent charts: {failures:?}"
    );
}

#[test]
fn actor_coverage_preserves_transparent_side_of_interior_contours() {
    let Some(gpu) = gpu_snapshot::Gpu::for_fixture(
        "actor_coverage_preserves_transparent_side_of_interior_contours",
    ) else {
        return;
    };
    let plane = chart_plane();
    let mut contour = chart_texture([0; 4], [0; 4]);
    for start in CHART_START_X {
        for y in CHART_START_Y..CHART_START_Y + CHART_SIZE[1] {
            for x in start + CHART_SIZE[0] / 2..start + CHART_SIZE[0] {
                contour[(y * CHART_TEXTURE_SIDE + x) as usize] = [0, 255, 0, 255];
            }
        }
    }
    let blank = chart_texture([0; 4], [0; 4]);
    for below in [false, true] {
        let raster = |pixels: &[[u8; 4]], coverage| {
            raster_chart(&gpu, &plane, below, 0.13, 4, coverage, pixels)
        };
        let clear = raster(&blank, false);
        let hard = raster(&contour, false);
        let smooth = raster(&contour, true);
        let opaque_pixels = hard
            .as_chunks::<4>()
            .0
            .iter()
            .zip(clear.as_chunks::<4>().0.iter())
            .filter(|(pixel, background)| pixel[1] > background[1] + 50)
            .count();
        assert!(
            opaque_pixels > 2_000,
            "interior contour must draw its opaque half"
        );
        let recovered = hard
            .as_chunks::<4>()
            .0
            .iter()
            .zip(smooth.as_chunks::<4>().0.iter())
            .zip(clear.as_chunks::<4>().0.iter())
            .filter(|((hard, smooth), clear)| *hard == *clear && *smooth != *clear)
            .count();
        eprintln!(
            "below={below} opaque_pixels={opaque_pixels} recovered_contour_pixels={recovered}"
        );
        capture_chart(&format!("interior-{below}-hard"), &hard);
        capture_chart(&format!("interior-{below}-smooth"), &smooth);
        assert!(
            recovered > 10,
            "valid coverage must extend across an interior alpha contour"
        );
    }
}

/// Without coverage state the raw output shows whether an uncovered texel was still shaded.
#[test]
fn actor_zero_coverage_texels_return_before_shading() {
    let Some(gpu) =
        gpu_snapshot::Gpu::for_fixture("actor_zero_coverage_texels_return_before_shading")
    else {
        return;
    };
    let material = crate::actor::test_material::TestMaterial {
        alpha_test: true,
        cull: false,
        depth_write: true,
        ..Default::default()
    }
    .material(assets::EntityRenderMaterial::Default);
    let center = |alpha| {
        // A solid white overlay lights every shaded pixel, whatever its texel.
        let pixels = actor_raster::raster_material_with_state(
            &gpu,
            &actor_raster::cube([16, 0, 16], true, false),
            material,
            false,
            [[255, 0, 0, alpha]; 2],
            false,
            false,
            0,
            u32::MAX,
            0,
            &[super::SHADER_DEF],
            gpu_snapshot::RasterState::default(),
        );
        let side = gpu_snapshot::SNAPSHOT_SIDE as usize;
        pixels.as_chunks::<4>().0[side / 2 * side + side / 2]
    };
    assert_eq!(center(255), [255; 4], "covered texels are shaded");
    assert_eq!(center(0), [0; 4], "uncovered texels are not");
}

const CONTOUR_TEXTURE_SIDE: u32 = 16;
/// Each cell of the comparison grid draws one magnification and addressing mode.
const CONTOUR_CELL_SIDE: u32 = gpu_snapshot::SNAPSHOT_SIDE / 4;

/// Compares both coverage paths around a texel corner, from 0.9 to 0.007 texels per pixel.
/// Red marks a difference, green a pixel decided by one texel and blue partial coverage.
fn contour_comparison(gpu: &gpu_snapshot::Gpu) -> Vec<[u8; 4]> {
    let texels: Vec<u8> = (0..CONTOUR_TEXTURE_SIDE * CONTOUR_TEXTURE_SIDE)
        .flat_map(|index| {
            let (x, y) = (index % CONTOUR_TEXTURE_SIDE, index / CONTOUR_TEXTURE_SIDE);
            let alpha = [0, 127, 128, 255][((x * 5 + y * 3 + x * y) % 4) as usize];
            [x as u8 * 16, y as u8 * 16, 255, alpha]
        })
        .collect();
    let image = gpu
        .device
        .create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("cutout contour comparison"),
                size: wgpu::Extent3d {
                    width: CONTOUR_TEXTURE_SIDE,
                    height: CONTOUR_TEXTURE_SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                texture_binding_view_dimension: None,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &texels,
        )
        .create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
    let sampler = gpu.device.create_sampler(&Default::default());
    let mut source = crate::shader_source::standalone(include_str!("../lighting.wesl"), &[]);
    source.push_str(&format!(
        r#"
@group(0) @binding(0) var contour_image: texture_2d_array<f32>;
@group(0) @binding(1) var contour_sampler: sampler;
@vertex fn contour_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {{
    return vec4(vec2(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - vec2(1.0), 0.5, 1.0);
}}
@fragment fn contour_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {{
    let cell = vec2<u32>(position.xy) / {CONTOUR_CELL_SIDE}u;
    let local = position.xy % f32({CONTOUR_CELL_SIDE}) - vec2(f32({CONTOUR_CELL_SIDE}) * 0.5);
    let texels_per_pixel = 0.9 / exp2(f32(cell.x * 2u + (cell.y & 1u)));
    let repeat_uv = cell.y >= 2u;
    let side = f32({CONTOUR_TEXTURE_SIDE});
    // A diagonal stretch is minified along dx while spanning under a texel on each axis.
    let stretched = cell.x == 0u && (cell.y & 1u) == 0u;
    let dx = select(vec2(0.97, 0.24), vec2(0.97, 0.97), stretched) * texels_per_pixel / side;
    let dy = select(vec2(-0.24, 0.97), vec2(-0.02, 0.02), stretched) * texels_per_pixel / side;
    var uv = vec2(5.00137) / side + dx * local.x + dy * local.y;
    if (repeat_uv) {{ uv = fract(uv); }}
    let region = vec4<i32>(3, 3, 9, 9);
    let threshold = {threshold:?};
    let sampled = textureSampleLevel(contour_image, contour_sampler, uv, 0, 0.0);
    let direct = cutout_alpha_array_region(contour_image, uv, 0, dx, dy, sampled, repeat_uv, threshold, region);
    let full = cutout_contour_array(contour_image, uv, 0, dx, dy, sampled, repeat_uv, threshold, region);
    let recoloured = full.coverage > 0.0 && any(abs(direct.colour - full.colour) > vec4(0.001));
    let bounds = select(region, vec4<i32>(0, 0, {CONTOUR_TEXTURE_SIDE} - 1, {CONTOUR_TEXTURE_SIDE} - 1), repeat_uv);
    let inside = cutout_inside_texel(uv * side, (abs(dx) + abs(dy)) * side, bounds);
    let partial = full.coverage > 0.0 && full.coverage < 1.0;
    return select(vec4(0.0), vec4(1.0), vec4(direct.coverage != full.coverage || recoloured, inside, partial, true));
}}
"#,
        threshold = assets::ENTITY_ALPHA_TEST_THRESHOLD,
    ));
    gpu.render(
        &source,
        "contour_vertex",
        &[gpu_snapshot::Draw {
            fragment: "contour_fragment",
            vertices: 0..3,
            bindings: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&image),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
            blend: None,
            write_depth: false,
        }],
    )
    .as_chunks::<4>()
    .0
    .to_vec()
}

#[test]
fn actor_texel_interiors_keep_the_full_contour_result() {
    let Some(gpu) =
        gpu_snapshot::Gpu::for_fixture("actor_texel_interiors_keep_the_full_contour_result")
    else {
        return;
    };
    let pixels = contour_comparison(&gpu);
    let count = |matches: &dyn Fn(usize, &[u8; 4]) -> bool| {
        pixels
            .iter()
            .enumerate()
            .filter(|(index, pixel)| matches(*index, pixel))
            .count()
    };
    assert_eq!(
        count(&|_, pixel| pixel[0] != 0),
        0,
        "one-texel coverage or colour differs from the four-texel contour"
    );
    assert!(
        count(&|_, pixel| pixel[2] != 0) > 500,
        "the grid must cross antialiased contours"
    );
    let side = gpu_snapshot::SNAPSHOT_SIDE as usize;
    let cell = CONTOUR_CELL_SIDE as usize;
    let magnified = |index: usize| index % side >= 3 * cell;
    let inside = count(&|index, pixel| magnified(index) && pixel[1] != 0);
    assert!(
        inside > cell * side * 4 / 5,
        "close-up pixels must skip the contour reads: {inside}"
    );
}
