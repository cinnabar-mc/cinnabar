use super::*;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn replay_reuses_only_matching_swapchain_attachments() {
    use native::{CACHE_CAPACITY, ImageKey, cached};
    let key = ImageKey {
        image: 1,
        color: 2,
        encoded: 3,
        extent: wgpu::Extent3d {
            width: 800,
            height: 600,
            depth_or_array_layers: 1,
        },
        format: wgpu::TextureFormat::Bgra8Unorm,
    };
    let mut entries = Vec::new();
    assert_eq!(cached(&mut entries, key, || Some(42)), Some(42));
    for different in [
        ImageKey { image: 4, ..key },
        ImageKey { color: 5, ..key },
        ImageKey { encoded: 6, ..key },
        ImageKey {
            extent: wgpu::Extent3d {
                width: 801,
                ..key.extent
            },
            ..key
        },
        ImageKey {
            format: wgpu::TextureFormat::Rgba8Unorm,
            ..key
        },
    ] {
        assert_eq!(cached(&mut entries, different, || None), None);
    }
    assert_eq!(
        cached(&mut entries, key, || panic!("re-recorded a hit")),
        Some(42)
    );
    for image in 2..=CACHE_CAPACITY as u64 + 1 {
        assert_eq!(
            cached(&mut entries, ImageKey { image, ..key }, || Some(image)),
            Some(image)
        );
    }
    assert_eq!(entries.len(), CACHE_CAPACITY);
    assert_eq!(cached(&mut entries, key, || Some(99)), Some(99));
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn replay_keeps_outstanding_frames_and_retires_oldest_first() {
    use native::{RETAINED_FRAMES, retain_frame};
    use std::{collections::VecDeque, sync::Arc};
    let mut frames = VecDeque::with_capacity(RETAINED_FRAMES);
    let capacity = frames.capacity();
    let mut probes = Vec::new();
    for id in 0..3 * RETAINED_FRAMES {
        let frame = Arc::new(id);
        probes.push(Arc::downgrade(&frame));
        retain_frame(&mut frames, frame);
        assert_eq!(frames.capacity(), capacity);
        for (prior, probe) in probes.iter().enumerate() {
            let age = id - prior;
            assert_eq!(probe.upgrade().is_some(), age < RETAINED_FRAMES);
            if age <= crate::device_poll::DIRECT_POLL_BATCH {
                assert!(probe.upgrade().is_some());
            }
        }
    }
}

pub(crate) fn patch() -> FastReplayPatch {
    FastReplayPatch {
        camera_translation: Vec3::new(120000., 64., -110000.),
        camera_rotation: Quat::from_rotation_y(0.7),
        camera_remainder: Vec3::new(0.002, 0., -0.003),
        partial_tick: 0.5,
        frame_nanos: 10,
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn replay_clocks_require_live_matching_publications() {
    let (device, _) = wgpu::Device::noop(&default());
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 8,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let world = World::new();
    let mut draws = draws::Draws::default();
    assert!(draws.clocks_ready(&world, 0.5));
    for (actor, name) in [(true, false), (false, true), (true, true)] {
        draws.actor_clock = actor.then(|| buffer.clone());
        draws.nametag_clock = name.then(|| buffer.clone());
        for tick in [0.5, -0.1, 1.1, f32::NAN] {
            assert!(!draws.clocks_ready(&world, tick));
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn native_draws_reuse_layouts_and_preserve_mixed_pass_order() {
    use bevy::render::{renderer::RenderDevice, view::ViewUniformOffset};
    use draws::{Capture, TransparentPassTarget::*};
    let (mut app, _) = crate::queue_review_support::app();
    let entity = app
        .world_mut()
        .spawn(ViewUniformOffset { offset: 256 })
        .id();
    let world = app.world();
    let device = world.resource::<RenderDevice>().wgpu_device();
    let uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 16,
        usage: wgpu::BufferUsages::UNIFORM,
        mapped_at_creation: false,
    });
    let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &group_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        }],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        bind_group_layouts: &[Some(&group_layout); 3],
        ..default()
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(
            "@vertex fn vs() -> @builtin(position) vec4f { return vec4f(0,0,0,1); }
             @fragment fn fs() -> @location(0) vec4f { return vec4f(1); }"
                .into(),
        ),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            compilation_options: default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: default(),
            targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
        }),
        primitive: default(),
        depth_stencil: None,
        multisample: default(),
        multiview_mask: None,
        cache: None,
    });
    let mut layouts = std::collections::HashMap::new();
    let mut capture = Capture::new(world, entity, &mut layouts).unwrap();
    assert!(capture.admitted(wgpu::Backend::Dx12));
    capture.early = Some(2);
    let groups = [&group; 3];
    let draw = capture.push(&pipeline, &groups, 12..18, 1..2).clone();
    assert_eq!(draw.groups[0].as_ref().unwrap().1, Some(256));
    assert_eq!(draw.groups[2].as_ref().unwrap().1, None);
    assert!(capture.admitted(wgpu::Backend::Vulkan));
    assert!(!capture.admitted(wgpu::Backend::Dx12));
    for target in [EncodedSrgb, EncodedSrgb, LinearColor, EncodedSrgb] {
        capture.target = Some(target);
        assert!(capture.push(&pipeline, &groups, 12..18, 1..2) == &draw);
    }
    assert!(capture.admitted(wgpu::Backend::Vulkan));
    let items = &capture.draws.transparent;
    let ranges = crate::chunk::transparent::gamma_pass::contiguous_ranges(items.iter(), |d| d.0);
    assert!(ranges.eq([
        (0..2, EncodedSrgb),
        (2..3, LinearColor),
        (3..4, EncodedSrgb)
    ]));
    drop(capture);
    assert_eq!(layouts.len(), 1);
    let mut next = Capture::new(world, entity, &mut layouts).unwrap();
    next.early = Some(2);
    assert!(next.push(&pipeline, &groups, 12..18, 1..2) == &draw);
    assert!(next.push(&pipeline, &groups, 12..24, 1..2) != &draw);
    assert!(next.push(&pipeline, &groups, 12..18, 0..1) != &draw);
    let mut changed = draw.clone();
    changed.groups[0].as_mut().unwrap().1 = Some(0);
    assert!(changed != draw);
}

#[test]
fn unrecorded_passes_and_unsupported_targets_preserve_the_graph() {
    use render_scene::RawHalMiss::*;
    use wgpu::Backend::*;
    for backend in [Vulkan, Dx12] {
        assert_eq!(eligible(backend, 1, false, Ok(()), false), Ok(()));
        assert_eq!(
            eligible(backend, 1, true, Ok(()), false),
            Err(UnsupportedTarget)
        );
        assert_eq!(
            eligible(backend, 2, false, Ok(()), false),
            Err(UnsupportedTarget)
        );
        for reason in [
            NotDirectOutput,
            DirectHand,
            UiScreenOrder,
            UiPipelinePending,
        ] {
            assert_eq!(
                eligible(backend, 1, false, Err::<(), _>(reason), false),
                Err(reason)
            );
        }
        assert_eq!(
            eligible(backend, 1, false, Ok(()), true),
            Err(SkyHostNotOpaque)
        );
    }
    for backend in [Noop, Metal, BrowserWebGpu, Gl] {
        assert_eq!(
            eligible(backend, 1, false, Ok(()), false),
            Err(UnsupportedTarget)
        );
    }
}

#[test]
fn steady_replay_preserves_the_configured_surface_until_a_real_resize() {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::render::view::window::{ExtractedWindow, need_surface_configuration};
    let mut world = World::new();
    crate::swap_chain::tests::surface::open_window(
        &mut world,
        Entity::PLACEHOLDER,
        [32, 32],
        || {},
    );
    world.insert_resource(FastRenderFrame(true));
    world.insert_resource(patch());
    let mut schedule = Schedule::default();
    schedule
        .add_systems((|| -> () { panic!("steady replay ran surface policy") }).run_if(full_frame));
    for _ in 0..3 {
        schedule.run(&mut world);
        assert!(!world.run_system_once(need_surface_configuration).unwrap());
    }
    world.insert_resource(FastRenderFrame(false));
    world
        .query::<&mut ExtractedWindow>()
        .single_mut(&mut world)
        .unwrap()
        .size_changed = true;
    assert!(world.run_system_once(need_surface_configuration).unwrap());
}

#[test]
fn extracted_preparation_resumes_after_replay_and_requires_a_patch_to_skip() {
    #[derive(Resource, Default)]
    struct Publications(u32);
    let mut world = World::new();
    world.init_resource::<Publications>();
    let mut schedule = Schedule::default();
    schedule.add_systems((|mut count: ResMut<Publications>| count.0 += 1).run_if(full_frame));
    schedule.run(&mut world);
    world.insert_resource(FastRenderFrame(true));
    schedule.run(&mut world);
    world.insert_resource(patch());
    schedule.run(&mut world);
    assert_eq!(world.resource::<Publications>().0, 2);
    world.insert_resource(FastRenderFrame(false));
    schedule.run(&mut world);
    assert_eq!(world.resource::<Publications>().0, 3);
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn sky_replay_preserves_layer_ranges_and_terrain_order() {
    use crate::atmosphere_render::sky_pass::ReplaySky;
    let mut sky = ReplaySky {
        stock: 1,
        stars: Some((2, 96)),
        skybox: None,
    };
    assert!(!sky.before_phase(false));
    assert!(sky.before_phase(true));
    assert!(sky.draws().eq([(&1, 0, 3), (&2, 3, 96)]));
    sky.skybox = Some(3);
    assert!(sky.before_phase(false));
    assert!(!sky.before_phase(true));
    assert!(sky.draws().eq([(&1, 0, 3), (&2, 3, 96), (&3, 0, 3)]));
    sky.stars = None;
    assert!(sky.draws().eq([(&1, 0, 3), (&3, 0, 3)]));
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn empty_cull_streams_require_known_bins_and_zero_late_bounds() {
    use crate::chunk::pipeline::replay::empty_streams;
    let known = &[1, 2, 3, 4];
    assert_eq!(empty_streams(&[0; 4], [].into_iter(), known), Some(true));
    assert_eq!(
        empty_streams(&[0; 4], [2, 4].into_iter(), known),
        Some(true)
    );
    assert_eq!(empty_streams(&[0; 4], [2, 5].into_iter(), known), None);
    assert_eq!(
        empty_streams(&[0, 0, 1, 0], [].into_iter(), known),
        Some(false)
    );
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn direct_replay_requires_witnessed_vulkan_without_graph_work() {
    use native::direct::admitted;
    use wgpu::Backend::{Dx12, Vulkan};
    let patch = patch();
    let fast = Some(&FastRenderFrame(true));
    let input = Some(&patch);
    assert!(admitted(Vulkan, fast, input, true, false, false));
    assert!(!admitted(Dx12, fast, input, true, false, false));
    assert!(!admitted(Vulkan, fast, input, false, false, false));
    assert!(!admitted(
        Vulkan,
        Some(&FastRenderFrame(false)),
        input,
        true,
        false,
        false,
    ));
    assert!(!admitted(Vulkan, None, input, true, false, false));
    assert!(!admitted(Vulkan, fast, None, true, false, false));
    assert!(!admitted(Vulkan, fast, input, true, true, false));
    assert!(!admitted(Vulkan, fast, input, true, false, true));
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn direct_replay_rejects_cull_view_changes_before_patching() {
    use native::direct::patched_camera;
    let lens =
        bevy::camera::CameraProjection::get_clip_from_view(&bevy::camera::PerspectiveProjection {
            fov: 1.2,
            aspect_ratio: 1.6,
            near: 0.1,
            ..default()
        });
    let mut input = patch();
    let (transform, projection, clip) = patched_camera(lens, &input, None).unwrap();
    let captured = Some((transform.to_matrix(), projection, Some(clip)));
    assert_ne!(lens, projection);
    assert!(patched_camera(lens, &input, captured).is_some());
    let missing_clip = Some((transform.to_matrix(), projection, None));
    assert!(patched_camera(lens, &input, missing_clip).is_none());
    input.camera_remainder.x += 0.001;
    assert!(patched_camera(lens, &input, captured).is_none());
    input = patch();
    input.camera_translation.y += 1.0;
    assert!(patched_camera(lens, &input, captured).is_none());
    assert!(patched_camera(lens, &input, None).is_some());
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn shadow_replay_retains_opaque_depth_and_writes_only_stencil() {
    use native::record::{opaque_ops, stencil_usage};
    use wgpu::{TextureUses, hal::AttachmentOps as Ops};
    for (shadow, transparent) in [(true, false), (true, true), (false, true)] {
        assert_eq!(
            opaque_ops(shadow, transparent),
            Ops::LOAD_CLEAR | Ops::STORE
        );
    }
    assert_eq!(
        opaque_ops(false, false),
        Ops::LOAD_CLEAR | Ops::STORE_DISCARD
    );
    assert_eq!(
        stencil_usage(),
        TextureUses::DEPTH_READ | TextureUses::STENCIL_WRITE
    );
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn replay_expands_selection_edges_and_clips_overlay_runs() {
    use crate::block_entity::BlockEntityGpu;
    use render_model::block_entity::draw_ranges::DrawRun;
    let runs = [
        DrawRun {
            vertices: 0..12,
            low: [0.0; 3],
            high: [0.5; 3],
        },
        DrawRun {
            vertices: 12..18,
            low: [2.0; 3],
            high: [3.0; 3],
        },
    ];
    let mut ranges = Vec::new();
    for (outline, keep) in [(true, 0..4), (false, 0..18), (false, 0..6), (false, 6..18)] {
        BlockEntityGpu::replay_ranges(&runs, Mat4::IDENTITY, outline, keep, |range| {
            ranges.push(range)
        });
    }
    assert_eq!(
        ranges,
        [
            0..2 * render_model::BLOCK_SELECTION_VERTICES_PER_EDGE,
            0..12,
            0..6,
            6..12
        ]
    );
}

#[test]
fn replay_shadow_capture_clips_to_the_attachment_and_rejects_hidden_views() {
    use crate::entity_shadow_render::shadow_rect;
    let mut world = World::new();
    let bounds = [30, 20, 90, 70];
    assert_eq!(
        shadow_rect(&world, bounds, [64, 48]),
        Some(render_model::UiScissor::new(30, 20, 34, 28))
    );
    assert_eq!(shadow_rect(&world, bounds, [30, 48]), None);
    world.init_resource::<render_scene::PanoramaScene>();
    world
        .resource_mut::<render_scene::PanoramaScene>()
        .set_game_visible(false);
    assert_eq!(shadow_rect(&world, bounds, [64, 48]), None);
}
