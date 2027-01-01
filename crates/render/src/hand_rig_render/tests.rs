use super::*;
use bevy::prelude::Vec3;
use render_model::ActorRigVertex;
use render_model::{ActorGpuInstance, ActorRigGeometrySpan};
use {
    render_model::{
        ActorRigRenderFrame, HAND_ITEM_LAYER_FLAG, HAND_OFFHAND_LAYER_FLAG, HandItemAlphaMode,
        HandItemAtlas, HandRigLight,
    },
    render_scene::HandRigScene,
};

#[test]
fn compact_hand_uploads_both_pose_endpoints_with_four_storage_buffers() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor {
        required_limits: crate::device_settings::with_storage_buffer_limit(Default::default(), 4),
        ..Default::default()
    });
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    assert_eq!(
        crate::device_settings::vertex_storage_buffers(&gpu.layout),
        4
    );
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    let mut state =
        bevy::ecs::system::SystemState::<crate::upload_staging::FrameUploads>::new(&mut world);
    let uploads = state.get(&world).unwrap();
    let frame = scene.frame().unwrap();
    assert!(upload_pose(&mut gpu, &uploads, frame));
    assert_eq!(
        gpu.previous_bones.as_ref().unwrap().size() as usize,
        std::mem::size_of_val(&*frame.rig.previous_bones)
            + std::mem::size_of_val(&*frame.rig.current_bones)
    );
    assert!(gpu.current_bones.is_none());
    let source = crate::shader_safety::from_actor_wesl(
        include_str!("../hand_rig.wesl"),
        "hand_rig.wesl",
        render_model::ACTOR_GPU_INSTANCE_WORDS,
        render_model::ACTOR_RIG_VERTEX_WORDS,
    );
    let bevy::shader::Source::Wesl(source) = source.source else {
        panic!("hand source is WESL");
    };
    crate::shader_test_support::assert_binding_visibility(
        &crate::shader_source::standalone(&source, &["COMPACT_BONES"]),
        0,
        &gpu.layout,
    );
}

/// A different pose published under the caller's previous revision still uploads, since the
/// buffers follow the scene's own publication token.
#[test]
fn changed_pose_under_a_reused_revision_uploads() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor {
        required_limits: crate::device_settings::with_storage_buffer_limit(Default::default(), 4),
        ..Default::default()
    });
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    let mut state =
        bevy::ecs::system::SystemState::<crate::upload_staging::FrameUploads>::new(&mut world);
    let mut scene = HandRigScene::default();
    for value in [1.0, 2.0] {
        let mut rig = single_instance_frame();
        Arc::make_mut(&mut rig.current_bones)[0][0][0] = value;
        assert!(scene.publish(rig, skin(), light(), 1.2, 7));
        let uploads = state.get(&world).unwrap();
        let frame = scene.frame().unwrap();
        assert!(upload_pose(&mut gpu, &uploads, frame));
        assert_eq!(
            gpu.publication,
            Some(frame.publication),
            "each published pose uploads, whatever revision the caller reused"
        );
    }
}

/// A publication that keeps the pose allocations, such as new artwork, rewrites no pose stream;
/// a changed stream rewrites only itself.
#[test]
fn scene_only_publications_keep_unchanged_pose_streams() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor {
        required_limits: crate::device_settings::with_storage_buffer_limit(Default::default(), 4),
        ..Default::default()
    });
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    let mut state =
        bevy::ecs::system::SystemState::<crate::upload_staging::FrameUploads>::new(&mut world);
    let mut scene = HandRigScene::default();
    let rig = single_instance_frame();
    let mut upload = |gpu: &mut HandRigGpu, scene: &HandRigScene| {
        let uploads = state.get(&world).unwrap();
        assert!(upload_pose(gpu, &uploads, scene.frame().unwrap()));
    };
    assert!(scene.publish(rig.clone(), skin(), light(), 1.2, 1));
    upload(&mut gpu, &scene);
    let writes = gpu.pose_writes;
    assert!(scene.publish(rig.clone(), skin(), light(), 1.2, 2));
    upload(&mut gpu, &scene);
    assert_eq!(
        gpu.pose_writes, writes,
        "the same pose allocations need no writes"
    );
    let mut moved = rig.clone();
    Arc::make_mut(&mut moved.current_bones)[0][0][0] = 2.0;
    assert!(scene.publish(moved, skin(), light(), 1.2, 3));
    upload(&mut gpu, &scene);
    assert_eq!(
        gpu.pose_writes,
        writes + 1,
        "only the changed stream is written"
    );
}

/// Missing hand depth backs off, recovers, and retries a resized request immediately.
#[test]
fn hand_depth_allocation_failure_backs_off_then_recovers() {
    use bevy::ecs::system::RunSystemOnce;
    let device = RenderDevice::from(wgpu::Device::noop(&default()).0);
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
    let failure = crate::gpu_allocation::inject({
        let attempts = attempts.clone();
        move |label, _| {
            if label != "first-person rig private reverse-Z depth" {
                return false;
            }
            attempts.set(attempts.get() + 1);
            true
        }
    });
    for _ in 0..3 {
        ensure_depth(&mut gpu, &device, [4, 4], 1);
        assert!(gpu.depth.is_none());
    }
    assert_eq!(attempts.get(), 1);
    drop(failure);
    ensure_depth(&mut gpu, &device, [4, 4], 1);
    let depth = gpu.depth.as_ref().expect("hand depth recovers").view.id();
    ensure_depth(&mut gpu, &device, [4, 4], 1);
    assert_eq!(gpu.depth.as_ref().unwrap().view.id(), depth);
    {
        let _failure = crate::gpu_allocation::inject(|_, _| true);
        ensure_depth(&mut gpu, &device, [8, 4], 1);
        assert!(gpu.depth.is_none(), "old depth cannot survive a resize");
    }
    ensure_depth(&mut gpu, &device, [8, 8], 1);
    assert_eq!(gpu.depth.as_ref().unwrap().size, [8, 8]);
}

#[test]
fn reshaped_hand_glint_reuploads_shared_pixels_and_retains_unchanged_shapes() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    let pixels: Arc<[u8]> = vec![255; 4 * 2 * 4].into();
    let mut previous = None;
    for (width, height) in [(4, 2), (2, 4), (2, 4)] {
        scene.set_item_glint(Some(render_model::EquipmentRaster {
            width,
            height,
            rgba8: Arc::clone(&pixels),
        }));
        assert!(upload_glint(
            &mut gpu,
            &device,
            &queue,
            scene.frame().unwrap()
        ));
        let texture = &gpu.glint.as_ref().unwrap()._texture;
        let size = [texture.width(), texture.height()];
        assert_eq!(size, [u32::from(width), u32::from(height)]);
        if let Some((previous_size, id)) = previous {
            assert_eq!(texture.id() == id, size == previous_size);
        }
        previous = Some((size, texture.id()));
    }
}

#[test]
fn oversized_hand_glint_is_fitted_and_unchanged_uploads_are_retained() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    let limit = device.limits().max_texture_dimension_2d;
    let width = u16::try_from(limit * 2).expect("the noop device admits oversized pack artwork");
    let pixels: Arc<[u8]> = vec![255; usize::from(width) * 4].into();
    scene.set_item_glint(Some(render_model::EquipmentRaster {
        width,
        height: 1,
        rgba8: Arc::clone(&pixels),
    }));
    let frame = scene.frame().unwrap();
    assert!(upload_glint(&mut gpu, &device, &queue, frame));
    let glint = gpu.glint.as_ref().unwrap();
    assert_eq!(
        [glint._texture.width(), glint._texture.height()],
        [limit, 1]
    );
    assert!(Arc::ptr_eq(glint.pixels.as_ref().unwrap(), &pixels));
    let id = glint._texture.id();
    let allocations = test_alloc::thread_allocations();
    assert!(upload_glint(&mut gpu, &device, &queue, frame));
    assert_eq!(test_alloc::thread_allocations() - allocations, 0);
    assert_eq!(gpu.glint.as_ref().unwrap()._texture.id(), id);
}

fn single_instance_frame() -> ActorRigRenderFrame {
    ActorRigRenderFrame {
        rasters: Arc::from([]),
        frame_generation: 1,
        geometry_revision: 1,
        instances: Arc::from([ActorGpuInstance::default()]),
        previous_bones: Arc::from([[[0.0; 4]; 3]]),
        current_bones: Arc::from([[[0.0; 4]; 3]]),
        geometry_vertices: render_model::ActorRigVertexSegments::from_vertices([
            ActorRigVertex::default(),
        ]),
        geometry_spans: Arc::from([ActorRigGeometrySpan {
            first_vertex: 0,
            vertex_count: 1,
        }]),
        manifest: Arc::from([]),
        maximum_vertex_count: 36,
        rejects: render_model::ActorRigRejects::default(),
    }
}

fn skin() -> render_api::SkinRgba8 {
    vec![0u8; render_model::STANDARD_SKIN_BYTES].into()
}

fn light() -> HandRigLight {
    HandRigLight {
        block_level: 15,
        sky_level: 0,
        daylight: 1.0,
        pad: 0,
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
#[test]
fn recurring_hand_pose_updates_allocate_no_gpu_staging_buffers() {
    use bevy::{ecs::system::RunSystemOnce, render::view::RetainedViewEntity};
    let Some(mut app) = crate::upload_allocation_tests::app(HandRigRenderPlugin) else {
        return;
    };
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.spawn((
        Msaa::Off,
        crate::render_test_support::camera(false),
        ExtractedView {
            retained_view_entity: RetainedViewEntity::new(Entity::PLACEHOLDER.into(), None, 0),
            clip_from_view: Mat4::IDENTITY,
            world_from_view: GlobalTransform::IDENTITY,
            clip_from_world: None,
            target_format: render_scene::SCENE_COLOR_FORMAT,
            viewport: UVec4::new(0, 0, 64, 64),
            color_grading: default(),
            invert_culling: false,
        },
    ));
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    world.insert_resource(scene);
    world.run_system_once(prepare).unwrap();
    assert_eq!(world.resource::<HandRigGpu>().publication, Some(1));
    let initial_buffers = crate::upload_allocation_tests::buffers(world);
    for revision in 2..=4 {
        let mut rig = single_instance_frame();
        Arc::make_mut(&mut rig.current_bones)[0][0][0] = revision as f32;
        assert!(
            world
                .resource_mut::<HandRigScene>()
                .publish(rig, skin(), light(), 1.2, revision,)
        );
        world.run_system_once(prepare).unwrap();
        assert_eq!(world.resource::<HandRigGpu>().publication, Some(revision));
        assert_eq!(
            crate::upload_allocation_tests::buffers(world),
            initial_buffers,
            "a changed hand pose must not allocate another Metal staging buffer"
        );
    }
}

/// Failed artwork must not pair a new pose with stale pixels in either hand pass.
#[test]
fn failed_artwork_deactivates_the_rig_until_a_complete_retry() {
    use bevy::ecs::system::RunSystemOnce;
    for label in [
        "first-person rig skin",
        "first-person item atlas",
        "first-person item glint",
    ] {
        let (mut app, _) = crate::queue_review_support::app();
        let world = app.world_mut();
        world.run_system_once(init_gpu).unwrap();
        let mut scene = HandRigScene::default();
        let publish = |scene: &mut HandRigScene, value: u8| {
            let pixels = vec![value; render_model::STANDARD_SKIN_BYTES].into();
            assert!(scene.publish(single_instance_frame(), pixels, light(), 1.2, value.into()));
            scene.set_item_atlases([
                Some(HandItemAtlas {
                    animation: None,
                    width: 1,
                    height: 1,
                    layers: 1,
                    rgba8: vec![value; 4].into(),
                }),
                None,
            ]);
            scene.set_item_glint(Some(render_model::EquipmentRaster {
                width: 1,
                height: 1,
                rgba8: vec![value; 4].into(),
            }));
        };
        publish(&mut scene, 1);
        world.insert_resource(scene);
        world.run_system_once(prepare).unwrap();
        let view = |gpu: &HandRigGpu| match label {
            "first-person rig skin" => gpu.skin.as_ref().unwrap().view.id(),
            "first-person item atlas" => gpu.atlases[0].as_ref().unwrap().view.id(),
            _ => gpu.glint.as_ref().unwrap().view.id(),
        };
        let old = view(world.resource::<HandRigGpu>());
        publish(&mut world.resource_mut::<HandRigScene>(), 2);
        {
            let _failure = crate::gpu_allocation::inject(move |site, _| site == label);
            world.run_system_once(prepare).unwrap();
        }
        let gpu = world.resource::<HandRigGpu>();
        assert_eq!(gpu.publication, None, "{label}");
        assert_eq!(gpu.instance_count, 0);
        assert!(gpu.bind_group.is_none());
        assert_eq!(view(gpu), old);
        assert!(shaderpack_source::shaderpack_hand(world).is_none());
        world.run_system_once(prepare).unwrap();
        let gpu = world.resource::<HandRigGpu>();
        assert_eq!(
            gpu.publication,
            world.resource::<HandRigScene>().publication()
        );
        assert_eq!(gpu.instance_count, 1);
        assert!(gpu.bind_group.is_some());
        assert_ne!(view(gpu), old);
    }
}

/// A pose the device has no memory to resize must not be drawn with the previous bones.
#[cfg(target_os = "macos")]
#[test]
fn failed_pose_resize_skips_the_hand_draw_and_retries() {
    use bevy::{ecs::system::RunSystemOnce, render::view::RetainedViewEntity};
    let Some(mut app) = crate::upload_allocation_tests::app(HandRigRenderPlugin) else {
        return;
    };
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.spawn((
        Msaa::Off,
        crate::render_test_support::camera(false),
        ExtractedView {
            retained_view_entity: RetainedViewEntity::new(Entity::PLACEHOLDER.into(), None, 0),
            clip_from_view: Mat4::IDENTITY,
            world_from_view: GlobalTransform::IDENTITY,
            clip_from_world: None,
            target_format: render_scene::SCENE_COLOR_FORMAT,
            viewport: UVec4::new(0, 0, 64, 64),
            color_grading: default(),
            invert_culling: false,
        },
    ));
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    world.insert_resource(scene);
    world.run_system_once(prepare).unwrap();
    assert_eq!(world.resource::<HandRigGpu>().instance_count, 1);

    let mut rig = single_instance_frame();
    rig.instances = Arc::from([ActorGpuInstance::default(); 2]);
    assert!(
        world
            .resource_mut::<HandRigScene>()
            .publish(rig, skin(), light(), 1.2, 2)
    );
    {
        let _failure =
            crate::gpu_allocation::inject(|label, _| label == "first-person rig instance");
        world.run_system_once(prepare).unwrap();
    }
    let gpu = world.resource::<HandRigGpu>();
    assert_eq!(gpu.instance_count, 0);
    assert!(gpu.bind_group.is_none());
    assert_eq!(gpu.publication, None);

    world.run_system_once(prepare).unwrap();
    let gpu = world.resource::<HandRigGpu>();
    assert_eq!(gpu.publication, Some(2));
    assert_eq!(gpu.instance_count, 2);
}

#[test]
fn steady_uploads_hand_uniforms_are_independent_and_allocation_free() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let queue = RenderQueue::new(queue);
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    world.insert_resource(queue.clone());
    let mut upload_state =
        bevy::ecs::system::SystemState::<crate::upload_staging::FrameUploads>::new(&mut world);
    let uploads = upload_state.get(&world).unwrap();
    let buffers = [gpu.view_uniform.id(), gpu.light_uniform.id()];
    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(
        1.2,
        1.5,
        CAMERA_NEAR_PLANE_BLOCKS,
    );
    let mut light = light();
    upload_uniforms(&mut gpu, &uploads, projection, light);
    assert_eq!(gpu.uniform_uploads, [1, 1]);
    let allocated = test_alloc::thread_allocations();
    upload_uniforms(&mut gpu, &uploads, projection, light);
    assert_eq!(
        gpu.uniform_uploads,
        [1, 1],
        "equal uniforms issue no queue writes"
    );
    assert_eq!(test_alloc::thread_allocations() - allocated, 0);

    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(
        1.2,
        2.0,
        CAMERA_NEAR_PLANE_BLOCKS,
    );
    upload_uniforms(&mut gpu, &uploads, projection, light);
    assert_eq!(gpu.uniform_uploads, [2, 1]);
    light.java_lights[1][2] = 0.75;
    upload_uniforms(&mut gpu, &uploads, projection, light);
    assert_eq!(gpu.uniform_uploads, [2, 2]);
    light.java_normal_axes[2][0] = 0.25;
    upload_uniforms(&mut gpu, &uploads, projection, light);
    assert_eq!(gpu.uniform_uploads, [2, 3]);
    light.java_normal_axes[2][0] = f32::from_bits(0x7fc0_0001);
    upload_uniforms(&mut gpu, &uploads, projection, light);
    upload_uniforms(&mut gpu, &uploads, projection, light);
    assert_eq!(
        gpu.uniform_uploads,
        [2, 4],
        "identical NaN payloads reuse the upload"
    );
    assert_eq!([gpu.view_uniform.id(), gpu.light_uniform.id()], buffers);
}

#[test]
fn java_fixed_light_directions_rotate_without_translation_or_world_brightness_changes() {
    let base = light();
    let transform = Mat4::from_translation(Vec3::new(3.0, 4.0, 5.0))
        * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let java = base.with_java_lighting(transform);
    assert_eq!(java.block_level, base.block_level);
    assert_eq!(java.sky_level, base.sky_level);
    for (direction, original) in java
        .java_lights
        .into_iter()
        .zip([Vec3::new(0.2, 1.0, -0.7), Vec3::new(-0.2, 1.0, 0.7)])
    {
        let expected = transform.transform_vector3(original.normalize());
        assert!(Vec3::from_slice(&direction).abs_diff_eq(expected, 1e-6));
        assert_eq!(direction[3], 1.0);
    }
    assert_eq!(base.java_lights, [[0.0; 4]; 2]);
}

#[test]
fn first_person_target_blends_translucent_block_texels_over_the_scene() {
    let pipeline = pipeline_descriptor(hand_rig_layout());
    let target = pipeline.fragment.unwrap().targets.remove(0).unwrap();
    assert_eq!(target.blend, Some(BlendState::ALPHA_BLENDING));
}

#[test]
fn held_alpha_selectors_preserve_each_hands_artwork_layer() {
    for alpha_mode in [
        HandItemAlphaMode::Opaque,
        HandItemAlphaMode::Cutout,
        HandItemAlphaMode::Blend,
    ] {
        for hand in [0, HAND_OFFHAND_LAYER_FLAG] {
            let layer = 17 | HAND_ITEM_LAYER_FLAG | hand | alpha_mode.texture_layer_flag();
            assert_eq!(layer & HAND_TEXTURE_LAYER_MASK, 17);
            assert_eq!(layer & HAND_OFFHAND_LAYER_FLAG, hand);
            assert_eq!(
                layer & (HAND_BLEND_LAYER_FLAG | HAND_CUTOUT_LAYER_FLAG),
                alpha_mode.texture_layer_flag(),
            );
        }
    }
}

#[test]
fn publish_accepts_a_single_instance_lit_rig_and_activates() {
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 7));
    assert!(scene.is_active());
}

#[test]
fn publish_rejects_a_wrong_sized_skin_and_stays_inactive() {
    let mut scene = HandRigScene::default();
    let bad_skin = vec![0u8; 10].into();
    assert!(!scene.publish(single_instance_frame(), bad_skin, light(), 1.2, 7));
    assert!(!scene.is_active());
}

#[test]
fn publish_rejects_non_finite_or_out_of_range_fov_and_zero_revision() {
    let mut scene = HandRigScene::default();
    assert!(!scene.publish(single_instance_frame(), skin(), light(), f32::NAN, 7));
    assert!(!scene.publish(single_instance_frame(), skin(), light(), 0.0, 7));
    assert!(!scene.publish(single_instance_frame(), skin(), light(), 4.0, 7));
    assert!(!scene.publish(single_instance_frame(), skin(), light(), 1.2, 0));
    assert!(!scene.is_active());
}

#[test]
fn publish_rejects_an_empty_rig_and_clears_a_prior_frame() {
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 7));
    assert!(!scene.publish(ActorRigRenderFrame::default(), skin(), light(), 1.2, 8));
    assert!(!scene.is_active());
}

#[test]
fn item_atlas_is_kept_only_when_its_pixel_count_matches_and_a_frame_is_active() {
    let atlas = |bytes: usize| HandItemAtlas {
        animation: None,
        width: 2,
        height: 2,
        layers: 2,
        rgba8: vec![0u8; bytes].into(),
    };
    let mut scene = HandRigScene::default();
    scene.set_item_atlases([Some(atlas(32)), None]);
    assert!(!scene.is_active());

    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 7));
    scene.set_item_atlases([Some(atlas(31)), Some(atlas(32))]);
    let frame = scene.frame().unwrap();
    assert!(frame.item_atlases[0].is_none());
    assert!(frame.item_atlases[1].is_some());
    scene.set_item_atlases([Some(atlas(32)), None]);
    assert!(scene.frame().unwrap().item_atlases[0].is_some());
    assert!(scene.frame().unwrap().item_atlases[1].is_none());
    scene.set_item_atlases([
        Some(HandItemAtlas {
            animation: None,
            width: u16::MAX,
            height: u16::MAX,
            layers: u32::MAX,
            rgba8: Vec::new().into(),
        }),
        None,
    ]);
    assert!(scene.frame().unwrap().item_atlases[0].is_none());
}

/// A per-frame pose rewrites the same buffers instead of reallocating them and the bind group.
#[test]
fn pose_updates_reuse_their_buffers() {
    use bevy::{
        ecs::system::RunSystemOnce,
        render::renderer::{RenderDevice, RenderQueue},
    };
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };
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
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready(Ok(adapter)) =
        pin!(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).poll(&mut context)
    else {
        panic!("noop adapter must be immediate");
    };
    let Poll::Ready(Ok((device, queue))) =
        pin!(adapter.request_device(&wgpu::DeviceDescriptor::default())).poll(&mut context)
    else {
        panic!("noop device must be immediate");
    };
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut world = bevy::prelude::World::new();
    world.insert_resource(device.clone());
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    world.insert_resource(queue.clone());
    let mut upload_state =
        bevy::ecs::system::SystemState::<crate::upload_staging::FrameUploads>::new(&mut world);
    let uploads = upload_state.get(&world).unwrap();
    let mut scene = HandRigScene::default();
    let mut buffers = Vec::new();
    for revision in 1..=3 {
        assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, revision));
        assert!(upload_pose(&mut gpu, &uploads, scene.frame().unwrap()));
        buffers.push(gpu.instances.as_ref().unwrap().id());
    }
    assert!(buffers.windows(2).all(|pair| pair[0] == pair[1]));

    // Main and offhand pages may have unrelated dimensions and layer counts.
    let main_pixels: render_model::PagePixels = vec![255; 16].into();
    let off_pixels: render_model::PagePixels = vec![127; 48].into();
    scene.set_item_atlases([
        Some(HandItemAtlas {
            animation: None,
            width: 2,
            height: 2,
            layers: 1,
            rgba8: main_pixels.clone(),
        }),
        Some(HandItemAtlas {
            animation: None,
            width: 4,
            height: 1,
            layers: 3,
            rgba8: off_pixels.clone(),
        }),
    ]);
    assert!(upload_atlas(
        &mut gpu,
        &device,
        &queue,
        scene.frame().unwrap()
    ));
    assert_eq!(gpu.atlases[0].as_ref().unwrap().size, [2, 2, 1]);
    assert_eq!(gpu.atlases[1].as_ref().unwrap().size, [4, 1, 3]);
    assert!(gpu.atlases[1].as_ref().unwrap().pixels.ptr_eq(&off_pixels));

    // Switching animation settings preserves the artwork but changes its sampling format.
    let frame = &mut scene.frame().unwrap().clone();
    for light in [light().with_java_lighting(Mat4::IDENTITY), light()] {
        let previous = gpu.atlases[0].as_ref().unwrap()._texture.id();
        frame.light = light;
        assert!(upload_atlas(&mut gpu, &device, &queue, frame));
        let atlas = gpu.atlases[0].as_ref().unwrap();
        assert_ne!(atlas._texture.id(), previous);
        assert_eq!(
            atlas._texture.format(),
            bindings::hand_artwork_format(&light)
        );
        let uploaded = atlas._texture.id();
        assert!(upload_atlas(&mut gpu, &device, &queue, frame));
        assert_eq!(gpu.atlases[0].as_ref().unwrap()._texture.id(), uploaded);
    }

    // Switching animation settings preserves the artwork but changes its sampling format.
    let frame = &mut scene.frame().unwrap().clone();
    for light in [light().with_java_lighting(Mat4::IDENTITY), light()] {
        let previous = gpu.atlases[0].as_ref().unwrap()._texture.id();
        frame.light = light;
        assert!(upload_atlas(&mut gpu, &device, &queue, frame));
        let atlas = gpu.atlases[0].as_ref().unwrap();
        assert_ne!(atlas._texture.id(), previous);
        assert_eq!(
            atlas._texture.format(),
            bindings::hand_artwork_format(&light)
        );
        let uploaded = atlas._texture.id();
        assert!(upload_atlas(&mut gpu, &device, &queue, frame));
        assert_eq!(gpu.atlases[0].as_ref().unwrap()._texture.id(), uploaded);
    }

    // The same pixel allocation with new dimensions is not the same texture.
    scene.set_item_atlases([
        Some(HandItemAtlas {
            animation: None,
            width: 1,
            height: 4,
            layers: 1,
            rgba8: main_pixels,
        }),
        Some(HandItemAtlas {
            animation: None,
            width: 4,
            height: 1,
            layers: 3,
            rgba8: off_pixels.clone(),
        }),
    ]);
    assert!(upload_atlas(
        &mut gpu,
        &device,
        &queue,
        scene.frame().unwrap()
    ));
    assert_eq!(gpu.atlases[0].as_ref().unwrap().size, [1, 4, 1]);
    assert_eq!(gpu.atlases[1].as_ref().unwrap().size, [4, 1, 3]);
    scene.set_item_atlases([
        None,
        Some(HandItemAtlas {
            animation: None,
            width: 4,
            height: 1,
            layers: 3,
            rgba8: off_pixels,
        }),
    ]);
    assert!(upload_atlas(
        &mut gpu,
        &device,
        &queue,
        scene.frame().unwrap()
    ));
    assert!(gpu.atlases[0].is_none());
    assert!(gpu.atlases[1].is_some());
}

/// Switching between hotbar items, or to an empty hand and back, uploads each item once.
#[test]
fn switching_back_to_a_held_item_reuses_its_texture() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    let mut hold = |gpu: &mut HandRigGpu, pixels: Option<&Arc<[u8]>>, width: u16| {
        let atlas = pixels.map(|pixels| HandItemAtlas {
            animation: None,
            width,
            height: (pixels.len() / 4 / usize::from(width)) as u16,
            layers: 1,
            rgba8: Arc::clone(pixels).into(),
        });
        scene.set_item_atlases([atlas, None]);
        assert!(upload_atlas(gpu, &device, &queue, scene.frame().unwrap()));
        gpu.atlases[0].as_ref().map(|atlas| atlas._texture.id())
    };
    let layer = |value: u8| Arc::<[u8]>::from(vec![value; 16]);
    let (sword, bow) = (layer(1), layer(2));
    let first = hold(&mut gpu, Some(&sword), 2);
    let second = hold(&mut gpu, Some(&bow), 2);
    assert!(first.is_some() && second.is_some());
    assert_ne!(first, second);
    assert_eq!(hold(&mut gpu, Some(&sword), 2), first);
    assert_eq!(hold(&mut gpu, None, 2), None);
    assert_eq!(hold(&mut gpu, Some(&bow), 2), second);
    // Equal pixels in new storage are the same artwork; the same storage reshaped is not.
    assert_eq!(hold(&mut gpu, Some(&layer(2)), 2), second);
    assert_ne!(hold(&mut gpu, Some(&bow), 4), second);

    // Retired textures stay bounded by count and by size.
    for value in 10..40 {
        hold(&mut gpu, Some(&layer(value)), 2);
        assert!(gpu.idle_atlases.len() <= MAX_IDLE_ATLASES);
    }
    let large = Arc::<[u8]>::from(vec![5; MAX_IDLE_ATLAS_BYTES + 4096 * 4]);
    hold(&mut gpu, Some(&large), 4096);
    hold(&mut gpu, None, 2);
    assert!(gpu.idle_atlases.is_empty());
}

#[test]
fn review_render_hand_atlas_rejects_device_dimension_and_layer_limits() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    let wide = u16::try_from(device.limits().max_texture_dimension_2d + 1).unwrap();
    let layers = device.limits().max_texture_array_layers + 1;
    for (width, layer_count) in [(wide, 1), (1, layers)] {
        scene.set_item_atlases([
            Some(HandItemAtlas {
                animation: None,
                width,
                height: 1,
                layers: layer_count,
                rgba8: vec![255; width as usize * layer_count as usize * 4].into(),
            }),
            None,
        ]);
        assert!(upload_atlas(
            &mut gpu,
            &device,
            &queue,
            scene.frame().unwrap()
        ));
        assert!(gpu.atlases[0].is_none());
    }
}

#[test]
fn native_skin_hand_uploads_match_source_dimensions_and_reuse_textures() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    for side in render_model::SKIN_CLASS_SIDES {
        let pixels = vec![73; side * side * 4].into();
        let mut scene = HandRigScene::default();
        assert!(scene.publish(single_instance_frame(), pixels, light(), 1.2, 7));
        let frame = scene.frame().unwrap();
        assert!(upload_skin(&mut gpu, &device, &queue, frame));
        let texture = &gpu.skin.as_ref().unwrap()._texture;
        assert_eq!(
            (texture.width(), texture.height()),
            (side as u32, side as u32)
        );
        let id = texture.id();
        assert!(upload_skin(&mut gpu, &device, &queue, frame));
        assert_eq!(gpu.skin.as_ref().unwrap()._texture.id(), id);
        assert!(!HandRigScene::accepts_skin_and_fov(
            &vec![0; side * side * 4 - 1].into(),
            1.2
        ));
    }
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    let frame = &mut scene.frame().unwrap().clone();
    assert!(upload_skin(&mut gpu, &device, &queue, frame));
    for light in [light().with_java_lighting(Mat4::IDENTITY), light()] {
        let previous = gpu.skin.as_ref().unwrap()._texture.id();
        frame.light = light;
        assert!(upload_skin(&mut gpu, &device, &queue, frame));
        let skin = gpu.skin.as_ref().unwrap();
        assert_ne!(skin._texture.id(), previous);
        assert_eq!(
            skin._texture.format(),
            bindings::hand_artwork_format(&light)
        );
        let uploaded = skin._texture.id();
        assert!(upload_skin(&mut gpu, &device, &queue, frame));
        assert_eq!(gpu.skin.as_ref().unwrap()._texture.id(), uploaded);
    }
}

#[test]
fn animated_hand_pipeline_matches_every_scene_sample_count_and_format() {
    for samples in [1, 2, 4, 8] {
        for format in render_scene::SCENE_FORMATS {
            let descriptor = specialized_pipeline(hand_rig_layout(), samples, format, false);
            assert_eq!(descriptor.multisample.count, samples);
            assert_eq!(
                descriptor.depth_stencil.unwrap().format,
                CORE_3D_DEPTH_FORMAT
            );
            assert_eq!(
                descriptor.fragment.unwrap().targets[0]
                    .as_ref()
                    .unwrap()
                    .format,
                format
            );
        }
    }
}

/// Bedrock artwork is already raw; Java artwork and glint gain raw views for packs.
#[test]
fn hand_artwork_allows_raw_views_only_while_a_pack_draws() {
    use crate::actor::gpu::{ArtworkRawViews, permits_raw_view};
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.run_system_once(init_gpu).unwrap();
    let mut gpu = world.remove_resource::<HandRigGpu>().unwrap();
    let mut scene = HandRigScene::default();
    assert!(scene.publish(single_instance_frame(), skin(), light(), 1.2, 1));
    scene.set_item_atlases([
        Some(HandItemAtlas {
            animation: None,
            width: 2,
            height: 2,
            layers: 1,
            rgba8: vec![255; 16].into(),
        }),
        None,
    ]);
    for pack in [false, true, false] {
        gpu.raw_views = ArtworkRawViews(pack);
        let frame = scene.frame().unwrap();
        assert!(upload_skin(&mut gpu, &device, &queue, frame));
        assert!(upload_atlas(&mut gpu, &device, &queue, frame));
        assert!(upload_glint(&mut gpu, &device, &queue, frame));
        let textures = [
            &gpu.skin.as_ref().unwrap()._texture,
            &gpu.atlases[0].as_ref().unwrap()._texture,
            &gpu.glint.as_ref().unwrap()._texture,
        ];
        for texture in textures {
            assert_eq!(
                permits_raw_view(device.wgpu_device(), texture),
                pack || texture.format() == TextureFormat::Rgba8Unorm
            );
        }
    }
}

#[test]
fn bedrock_sdr_hands_use_gamma_blending_independently_of_java_and_hdr() {
    for java in [false, true] {
        let light = if java {
            light().with_java_lighting(Mat4::IDENTITY)
        } else {
            light()
        };
        for hdr in [false, true] {
            assert_eq!(
                bindings::hand_uses_encoded_color(&light, hdr),
                !java && !hdr
            );
        }
    }
    let mut entries = std::array::from_fn(|_| None);
    let mut created = 0;
    for samples in [1, 2] {
        for format in render_scene::SCENE_FORMATS
            .into_iter()
            .filter(TextureFormat::has_srgb_suffix)
        {
            let first = created + 1;
            for encoded in [false, true, false, true] {
                let id = memoized_pipeline(&mut entries, samples, format, encoded, || {
                    created += 1;
                    created
                })
                .unwrap();
                assert_eq!(id, first + u32::from(encoded));
                let descriptor = specialized_pipeline(hand_rig_layout(), samples, format, encoded);
                assert_eq!(descriptor.multisample.count, samples);
                assert_eq!(
                    descriptor.fragment.unwrap().targets[0]
                        .as_ref()
                        .unwrap()
                        .format,
                    if encoded {
                        format.remove_srgb_suffix()
                    } else {
                        format
                    }
                );
            }
        }
    }
    assert_eq!(created, 8);
}

#[test]
fn only_opaque_or_cutout_hands_admit_a_linear_final_resolve() {
    let mut world = World::new();
    let formats = [
        render_scene::SCENE_COLOR_FORMAT,
        render_scene::SCENE_BGRA_FORMAT,
    ];
    for format in formats {
        assert!(node::permits_direct(&world, 2, format));
    }
    let mut foil = ActorGpuInstance::default();
    foil.glint[5] = 1.;
    for (instance, allowed) in [
        (ActorGpuInstance::default(), true),
        (
            ActorGpuInstance {
                texture_layer: HAND_ITEM_LAYER_FLAG | HAND_CUTOUT_LAYER_FLAG,
                ..default()
            },
            true,
        ),
        (
            ActorGpuInstance {
                texture_layer: HAND_ITEM_LAYER_FLAG | HAND_BLEND_LAYER_FLAG,
                ..default()
            },
            false,
        ),
        (
            ActorGpuInstance {
                material: assets::EntityRenderMaterial::Glint as u32,
                ..default()
            },
            false,
        ),
        (foil, false),
    ] {
        let mut rig = single_instance_frame();
        rig.instances = Arc::from([ActorGpuInstance::default(), instance]);
        let mut scene = HandRigScene::default();
        assert!(scene.publish(rig, skin(), light(), 1.2, 1));
        world.insert_resource(scene);
        for samples in [1, 2] {
            for format in formats {
                assert_eq!(node::permits_direct(&world, samples, format), allowed);
            }
        }
    }
}
