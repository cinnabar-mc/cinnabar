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
            if age <= crate::device_poll::MAX_FRAMES_IN_FLIGHT {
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
    let lens = Mat4::perspective_infinite_reverse_rh(1.2, 1.6, 0.1);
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
