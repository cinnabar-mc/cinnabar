//! Admission checks for overlapping render attachments.

use crate::shaderpack::{loader::build, passes::ViewState, pipelines::GpuContext};
use std::sync::Arc;

/// Creates a headless device that still validates resource and pass descriptors.
fn gpu() -> GpuContext {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::NOOP,
        backend_options: wgpu::BackendOptions {
            noop: wgpu::NoopBackendOptions {
                enable: true,
                ..Default::default()
            },
            ..Default::default()
        },
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = bevy::tasks::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = bevy::tasks::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits {
            max_storage_buffers_per_shader_stage: crate::required_vertex_storage_buffers(),
            ..Default::default()
        },
        ..Default::default()
    }))
    .unwrap();
    GpuContext {
        device,
        queue,
        adapter,
    }
}

#[test]
fn duplicate_active_colour_attachments_fail_view_admission() {
    let gpu = gpu();
    for program in ["composite", "gbuffers_terrain", "shadow"] {
        for (destinations, second_output, accepted) in
            [("00", true, false), ("01", true, true), ("00", false, true)]
        {
            let fragment = format!(
                "#version 120\n/* DRAWBUFFERS:{destinations} */\nvoid main() {{ gl_FragData[0] = vec4(1.0); {} }}",
                if second_output {
                    "gl_FragData[1] = vec4(0.5);"
                } else {
                    ""
                }
            );
            let vertex_name = format!("{program}.vsh");
            let fragment_name = format!("{program}.fsh");
            let vertex = "#version 120\nvoid main() { gl_Position = ftransform(); }";
            let mut files = vec![
                (vertex_name.as_str(), vertex),
                (fragment_name.as_str(), fragment.as_str()),
            ];
            if program != "composite" {
                files.extend([
                    ("gbuffers_basic.vsh", vertex),
                    (
                        "gbuffers_basic.fsh",
                        "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }",
                    ),
                ]);
            }
            let source = shaderpack::ShaderPack::new(shaderpack::PackSource::from_files(files));
            let pack = build(
                &source,
                "attachments",
                "",
                &Default::default(),
                None,
                &gpu,
                &Default::default(),
                &Default::default(),
            )
            .unwrap();
            if program != "composite" {
                assert!(
                    pack.draws
                        .iter()
                        .any(|draw| pack.programs[draw.program].name == program),
                    "{program} must produce a draw"
                );
            }
            let state = ViewState::new(&gpu.device, Arc::new(pack), [4, 4]);
            assert_eq!(
                state.is_ok(),
                accepted,
                "{program} {destinations}: {:?}",
                state.err()
            );
        }
    }
}

#[test]
fn shadow_colour_feedback_fails_loading() {
    let gpu = gpu();
    let vertex = "#version 120\nvoid main() { gl_Position = ftransform(); }";
    for (sample, accepted) in [("shadowcolor0", false), ("shadowcolor1", true)] {
        let fragment = format!(
            "#version 120\n/* DRAWBUFFERS:0 */\nuniform sampler2D {sample};\nvoid main() {{ gl_FragData[0] = texture2D({sample}, vec2(0.5)); }}"
        );
        let source = shaderpack::ShaderPack::new(shaderpack::PackSource::from_files([
            ("gbuffers_basic.vsh", vertex),
            (
                "gbuffers_basic.fsh",
                "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }",
            ),
            ("shadow.vsh", vertex),
            ("shadow.fsh", fragment.as_str()),
        ]));
        let result = build(
            &source,
            "shadow feedback",
            "",
            &Default::default(),
            None,
            &gpu,
            &Default::default(),
            &Default::default(),
        );
        assert_eq!(
            result.is_ok(),
            accepted,
            "{sample}: {:?}",
            result.as_ref().err()
        );
        if !accepted {
            assert!(
                result
                    .err()
                    .unwrap()
                    .contains("samples shadowcolor0 while writing it")
            );
        }
    }
}

#[test]
fn after_deferred_effect_storage_alias_fails_admission() {
    let gpu = gpu();
    let vertex = "#version 430 compatibility\nvoid main() { gl_Position = ftransform(); }";
    for (program, properties) in [
        ("gbuffers_weather", ""),
        ("gbuffers_particles", "particles.ordering=AFTER"),
        (
            "gbuffers_particles_translucent",
            "particles.ordering=BEFORE",
        ),
    ] {
        for (sample, accepted) in [(false, false), (true, true)] {
            let fragment = format!(
                "#version 430 compatibility\n/* DRAWBUFFERS:0 */\nlayout(rgba8) writeonly uniform image2D colorimg0;\nuniform sampler2D colortex0;\nvoid main() {{ imageStore(colorimg0, ivec2(0), vec4(1.0)); gl_FragData[0] = {}; }}",
                if sample {
                    "texture(colortex0, vec2(0.5))"
                } else {
                    "vec4(0.5)"
                }
            );
            let vertex_name = format!("{program}.vsh");
            let fragment_name = format!("{program}.fsh");
            let source = shaderpack::ShaderPack::new(shaderpack::PackSource::from_files([
                ("shaders.properties", properties),
                ("gbuffers_basic.vsh", vertex),
                (
                    "gbuffers_basic.fsh",
                    "#version 430 compatibility\nvoid main() { gl_FragColor = vec4(1.0); }",
                ),
                ("deferred.vsh", vertex),
                (
                    "deferred.fsh",
                    "#version 430 compatibility\nvoid main() { gl_FragColor = vec4(1.0); }",
                ),
                (vertex_name.as_str(), vertex),
                (fragment_name.as_str(), fragment.as_str()),
            ]));
            let pack = build(
                &source,
                "effect alias",
                "",
                &Default::default(),
                None,
                &gpu,
                &Default::default(),
                &Default::default(),
            )
            .unwrap();
            assert!(
                pack.draws
                    .iter()
                    .any(|draw| pack.programs[draw.program].name == program)
            );
            assert_ne!(pack.frame.scene_alt & 1, pack.frame.translucent_alt & 1);
            let result = ViewState::new(&gpu.device, Arc::new(pack), [4, 4]);
            assert_eq!(
                result.is_ok(),
                accepted,
                "{program} samples={sample}: {:?}",
                result.err()
            );
        }
    }
}

/// Gives the selected program a sampler and gives water a distinct output.
fn fixture(
    gpu: &GpuContext,
    program: &str,
    sample: &str,
) -> Arc<crate::shaderpack::loader::PackGpu> {
    let vertex = "#version 120\nvoid main() { gl_Position = ftransform(); }";
    let fragment = format!(
        "#version 120\nuniform sampler2D {sample};\nvoid main() {{ gl_FragData[0] = texture2D({sample}, vec2(0.5)); }}"
    );
    let vertex_name = format!("{program}.vsh");
    let fragment_name = format!("{program}.fsh");
    let source = shaderpack::ShaderPack::new(shaderpack::PackSource::from_files([
        ("gbuffers_basic.vsh", vertex),
        (
            "gbuffers_basic.fsh",
            "#version 120\nvoid main() { gl_FragColor = vec4(1.0); }",
        ),
        ("gbuffers_water.vsh", vertex),
        (
            "gbuffers_water.fsh",
            "#version 120\n/* DRAWBUFFERS:1 */\nvoid main() { gl_FragData[0] = vec4(0.5); }",
        ),
        (vertex_name.as_str(), vertex),
        (fragment_name.as_str(), fragment.as_str()),
    ]));
    let pack = build(
        &source,
        "attachment reads",
        "",
        &Default::default(),
        None,
        gpu,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(pack.programs.iter().any(|p| p.name == program));
    Arc::new(pack)
}

#[test]
fn opaque_depth_is_allocated_for_all_pack_stages_and_attached_aliases() {
    let gpu = gpu();
    for program in [
        "gbuffers_terrain",
        "prepare",
        "deferred",
        "composite",
        "final",
        "shadow",
    ] {
        let pack = fixture(&gpu, program, "depthtex1");
        let state = ViewState::new(&gpu.device, pack, [4, 4]).unwrap();
        assert!(state.targets.depth[1].is_some(), "{program}");
    }
    for (program, need_copy) in [
        ("final", false),
        ("shadow", false),
        ("gbuffers_terrain", true),
    ] {
        let pack = fixture(&gpu, program, "depthtex0");
        let state = ViewState::new(&gpu.device, pack, [4, 4]).unwrap();
        assert_eq!(state.targets.depth[1].is_some(), need_copy, "{program}");
    }
}

#[test]
fn compatible_draws_share_a_pass_until_an_encoder_operation_or_target_change() {
    use crate::shaderpack::draws::DrawKind;
    use crate::shaderpack::frame_geometry::ActiveGeometryPass;
    let gpu = gpu();
    let pack = fixture(&gpu, "gbuffers_terrain", "colortex0");
    let mut state = ViewState::new(&gpu.device, pack, [4, 4]).unwrap();
    assert!(state.targets.depth[1].is_none());
    let depth = state.targets.geometry_depth.as_ref().unwrap().view.clone();
    let device = bevy::render::renderer::RenderDevice::from(gpu.device.clone());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let mut passes = ActiveGeometryPass::new(&mut encoder, &device);
    let depth = Some((&depth, [4, 4]));
    passes
        .open(&mut state, DrawKind::TerrainSolid, 0, depth)
        .unwrap();
    passes
        .open(&mut state, DrawKind::TerrainCutout, 0, depth)
        .unwrap();
    assert_eq!(passes.opened, 1);
    passes.encoder().insert_debug_marker("copy boundary");
    passes
        .open(&mut state, DrawKind::TerrainSolid, 0, depth)
        .unwrap();
    assert_eq!(passes.opened, 2);
    passes
        .open(&mut state, DrawKind::Translucent, 0, depth)
        .unwrap();
    assert_eq!(passes.opened, 3);
}
