//! Geometry-frame depth, custom-image feedback and viewport coverage.

use super::*;

#[test]
fn native_depth_does_not_replace_pack_depth_before_translucent() {
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    let (pack, bytes) = render_frame_options(
        &gpu,
        &[
            ("gbuffers_basic.vsh", PASS_VERTEX),
            ("gbuffers_basic.fsh", FILL),
            ("gbuffers_terrain.vsh", PASS_VERTEX),
            ("gbuffers_terrain.fsh", INVERT),
            ("final.vsh", PASS_VERTEX),
            (
                "final.fsh",
                "#version 120\nuniform sampler2D depthtex1; varying vec2 texcoord; void main() { gl_FragColor = vec4(vec3(texture2D(depthtex1, texcoord).r), 1.0); }",
            ),
        ],
        1,
        [0, 0, 4, 4],
        false,
        true,
    );
    assert!(pack.float_depths[1]);
    assert_pixels(&bytes, |_| [255; 3]);
}

/// A full-screen-only pack reads the Vanilla scene's depth: an entity 0.2 blocks in front
/// of the camera across the screen (reverse-Z 0.5 at the scene's 0.1 near plane) reaches
/// `final`'s `centerDepthSmooth` as its OpenGL depth under the pack's projection.
#[test]
fn scene_depth_at_the_centre_reaches_center_depth_smooth() {
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    let (_, bytes) = render_frame_options(
        &gpu,
        &[
            ("final.vsh", PASS_VERTEX),
            (
                "final.fsh",
                "#version 120\nuniform float centerDepthSmooth; void main() { gl_FragColor = vec4(vec3(centerDepthSmooth), 1.0); }",
            ),
        ],
        1,
        [0, 0, 4, 4],
        false,
        true,
    );
    let (near, far, distance) = (0.05_f32, 1024.0_f32, 0.2_f32);
    let ndc = (far + near) / (far - near) - 2.0 * far * near / ((far - near) * distance);
    let expected = ((ndc * 0.5 + 0.5) * 255.0).round() as i32;
    for (index, pixel) in bytes.as_chunks::<4>().0.iter().take(4).enumerate() {
        for channel in &pixel[..3] {
            assert!(
                (i32::from(*channel) - expected).abs() <= 1,
                "pixel {index}: {channel} for depth {expected}"
            );
        }
    }
}

/// Geometry packs can use the native scene while terrain resources are arriving.
#[test]
fn geometry_pack_fallback_samples_the_copied_depth_with_compatible_bindings() {
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    let (pack, bytes) = render_frame_options(
        &gpu,
        &[
            ("gbuffers_basic.vsh", PASS_VERTEX),
            ("gbuffers_basic.fsh", FILL),
            ("gbuffers_terrain.vsh", PASS_VERTEX),
            ("gbuffers_terrain.fsh", FILL),
            ("final.vsh", PASS_VERTEX),
            (
                "final.fsh",
                "#version 120\nuniform float centerDepthSmooth; void main() { gl_FragColor = vec4(vec3(centerDepthSmooth), 1.0); }",
            ),
        ],
        1,
        [0, 0, 4, 4],
        false,
        false,
    );
    assert!(!pack.draws.is_empty(), "fixture must load geometry draws");
    assert_eq!(pack.float_depths, [false; 3]);
    assert_pixels(&bytes, |_| [255; 3]);
}

#[test]
fn custom_uniform_alias_receives_the_smoothed_scene_depth() {
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    let (_, bytes) = render_frame_options(
        &gpu,
        &[
            (
                "shaders.properties",
                "uniform.float.focus = centerDepthSmooth\n",
            ),
            ("final.vsh", PASS_VERTEX),
            (
                "final.fsh",
                "#version 120\nuniform float focus; void main() { gl_FragColor = vec4(vec3(focus), 1.0); }",
            ),
        ],
        1,
        [0, 0, 4, 4],
        false,
        false,
    );
    assert_pixels(&bytes, |_| [255; 3]);
}

#[test]
fn geometry_draws_refresh_custom_image_feedback_before_opening_the_pass() {
    use crate::shaderpack::frame_geometry::ActiveGeometryPass;
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    let source = pack(&[
        ("gbuffers_basic.vsh", PASS_VERTEX),
        ("gbuffers_basic.fsh", FILL),
        (
            "shaders.properties",
            "image.marker = markerSampler RGBA RGBA8 UNSIGNED_BYTE true false 1 1\n",
        ),
        ("gbuffers_terrain.vsh", PASS_VERTEX),
        (
            "gbuffers_terrain.fsh",
            "#version 430\nuniform image2D marker; uniform sampler2D markerSampler; void main() { vec4 c = texelFetch(markerSampler, ivec2(0), 0); imageStore(marker, ivec2(0), c); gl_FragData[0] = c; }",
        ),
    ]);
    let pack = Arc::new(
        build(
            &source,
            "fixture",
            JAVA_DIMENSIONS[0],
            &Default::default(),
            None,
            &gpu,
            &Default::default(),
            &Default::default(),
        )
        .unwrap(),
    );
    let mut state = ViewState::new(&gpu.device, Arc::clone(&pack), SIZE).unwrap();
    let texture = &state.targets.images[0].0;
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &[255, 0, 0, 255],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: None,
        },
        texture.size(),
    );
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let depth = state.targets.geometry_depth.as_ref().unwrap().view.clone();
    let extent = state.targets.screen_size;
    let device = bevy::render::renderer::RenderDevice::from(gpu.device.clone());
    {
        let mut passes = ActiveGeometryPass::new(&mut encoder, &device);
        for _ in 0..2 {
            passes
                .open(
                    &mut state,
                    crate::shaderpack::draws::DrawKind::TerrainSolid,
                    0,
                    Some((&depth, extent)),
                )
                .unwrap();
        }
        assert_eq!(passes.opened, 2, "each feedback snapshot closes the pass");
    }
    let source = &state.targets.image_snapshots[0].as_ref().unwrap().view;
    let pipeline = &pack
        .host
        .present
        .iter()
        .find(|(f, _)| *f == render_scene::SCENE_COLOR_FORMAT)
        .unwrap()
        .1;
    let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(source),
        }],
    });
    // Read the snapshot through a compatible color attachment, without requiring COPY_SRC on it.
    let output = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: render_scene::SCENE_COLOR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    {
        let view = output.create_view(&Default::default());
        let mut pass = crate::shaderpack::passes::pass(
            &mut encoder,
            "snapshot probe",
            &[crate::shaderpack::passes::load_attachment(&view)],
            None,
        );
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        output.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    assert_eq!(
        &readback.slice(..).get_mapped_range().unwrap()[..4],
        &[255, 0, 0, 255]
    );
}

#[test]
fn pack_final_replaces_only_its_camera_viewport() {
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    let (_, bytes) = render_frame_options(
        &gpu,
        &[
            ("gbuffers_basic.vsh", PASS_VERTEX),
            ("gbuffers_basic.fsh", FILL),
            ("gbuffers_terrain.vsh", PASS_VERTEX),
            ("gbuffers_terrain.fsh", INVERT),
            ("final.vsh", PASS_VERTEX),
            (
                "final.fsh",
                "#version 120\nconst vec4 colortex0ClearColor = vec4(0.0, 0.0, 1.0, 1.0);\nuniform sampler2D colortex0; varying vec2 texcoord; void main() { gl_FragColor = texture2D(colortex0, texcoord); }",
            ),
        ],
        1,
        [1, 0, 2, 2],
        false,
        true,
    );
    for (y, row) in bytes
        .as_chunks::<{ wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize }>()
        .0
        .iter()
        .enumerate()
    {
        for (x, pixel) in row[..SIZE[0] as usize * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
        {
            let expected = if y < 2 && (1..3).contains(&x) {
                [0, 0, 255]
            } else if y < 2 {
                [255, 0, 0]
            } else {
                [128; 3]
            };
            assert_eq!(&pixel[..3], &expected, "pixel {x},{y}");
        }
    }
}

#[test]
fn first_read_and_partial_write_both_see_their_clear_colour() {
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    let partial = "#version 120
        /* DRAWBUFFERS:5 */
        const vec4 colortex5ClearColor = vec4(1.0, 0.0, 0.0, 1.0);
        uniform sampler2D colortex5;
        void main() {
            if (gl_FragCoord.y < 2.0) discard;
            gl_FragData[0] = vec4(0.0, texture2D(colortex5, vec2(0.5)).r, 0.0, 1.0);
        }";
    let (_, bytes) = render_frames(
        &gpu,
        &[
            ("composite.vsh", PASS_VERTEX),
            ("composite.fsh", partial),
            ("final.vsh", PASS_VERTEX),
            ("final.fsh", SHOW_5),
        ],
        2,
    );
    assert_pixels(
        &bytes,
        |row| if row < 2 { [0, 255, 0] } else { [255, 0, 0] },
    );
}
