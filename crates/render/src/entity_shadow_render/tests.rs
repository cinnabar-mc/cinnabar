use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::render::renderer::RenderAdapter;
use render_scene::AtmosphereFrame;
use render_scene::EntityShadowScene;
use std::future::Future;
use std::{
    pin::pin,
    task::{Context, Poll, Waker},
};

fn noop_world() -> World {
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
    let adapter = RenderAdapter::new(adapter);
    let mut world = World::new();
    world.insert_resource(EntityShadowGpu::new(&device));
    world.insert_resource(PipelineCache::new(device.clone(), true));
    world.insert_resource(device);
    world.insert_resource(adapter);
    world.insert_resource(RenderQueue::new(queue));
    world.init_resource::<EntityShadowScene>();
    world.insert_resource(AtmosphereFrame::default());
    add_view(&mut world, 0.0);
    world
}

/// An orthographic view spanning 256 blocks, centred on the caster height.
fn add_view(world: &mut World, x: f32) -> Entity {
    use bevy::{
        math::{Mat4, UVec4, Vec3},
        prelude::GlobalTransform,
        render::view::RetainedViewEntity,
    };
    let entity = world.spawn(Camera3d::default()).id();
    world.entity_mut(entity).insert(ExtractedView {
        retained_view_entity: RetainedViewEntity::new(entity.into(), None, 0),
        clip_from_view: Mat4::from_scale(Vec3::splat(1.0 / 128.0)),
        world_from_view: GlobalTransform::from_xyz(x, 64.0, -64.0),
        clip_from_world: None,
        target_format: render_scene::SCENE_COLOR_FORMAT,
        viewport: UVec4::new(0, 0, 640, 480),
        color_grading: default(),
        invert_culling: false,
    });
    entity
}

fn publish(world: &mut World, casters: &[EntityShadow]) {
    world.resource_mut::<EntityShadowScene>().0.publish(casters);
}

fn caster(x: f32) -> EntityShadow {
    EntityShadow {
        feet: [x, 64.0, 0.0],
        radius: 0.6,
    }
}

/// A frame whose casters and sky did not change uploads and allocates nothing.
#[test]
fn unchanged_frames_upload_and_allocate_nothing() {
    let mut world = noop_world();
    publish(&mut world, &[caster(0.0), caster(2.0)]);
    let mut system = IntoSystem::into_system(prepare_shadow_buffers);
    system.initialize(&mut world);
    system.run((), &mut world).unwrap();
    let first = world.resource::<EntityShadowGpu>().uploads;
    assert_eq!(first, 2, "casters and parameters upload once");
    let before = test_alloc::thread_allocations();
    system.run((), &mut world).unwrap();
    assert_eq!(test_alloc::thread_allocations() - before, 0);
    assert_eq!(world.resource::<EntityShadowGpu>().uploads, first);

    publish(&mut world, &[caster(1.0), caster(2.0)]);
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<EntityShadowGpu>().uploads, first + 1);
    assert_eq!(
        world
            .resource::<EntityShadowGpu>()
            .views
            .values()
            .next()
            .unwrap()
            .uploaded,
        [caster(1.0), caster(2.0)]
    );
}

#[test]
fn shadow_culling_reuses_only_the_same_publication_and_projection() {
    let mut world = noop_world();
    publish(&mut world, &[caster(0.0)]);
    let mut prepare = IntoSystem::into_system(prepare_shadow_buffers);
    prepare.initialize(&mut world);
    prepare.run((), &mut world).unwrap();
    let gpu = world.resource::<EntityShadowGpu>();
    let (&entity, first) = gpu.views.iter().next().unwrap();
    let rect = first.rect;
    let uploads = gpu.uploads;
    prepare.run((), &mut world).unwrap();
    let batch = &world.resource::<EntityShadowGpu>().views[&entity];
    assert_eq!((batch.culls, batch.rect), (1, rect));

    world.get_mut::<ExtractedView>(entity).unwrap().viewport.z /= 2;
    prepare.run((), &mut world).unwrap();
    let gpu = world.resource::<EntityShadowGpu>();
    assert_eq!(gpu.views[&entity].culls, 2);
    assert_ne!(gpu.views[&entity].rect, rect);
    assert_eq!(gpu.uploads, uploads);

    // A fresh scene may start with the same revision as the previous one.
    world.insert_resource(EntityShadowScene::default());
    publish(&mut world, &[caster(1.0)]);
    prepare.run((), &mut world).unwrap();
    let gpu = world.resource::<EntityShadowGpu>();
    assert_eq!(gpu.views[&entity].uploaded, [caster(1.0)]);
    assert_eq!(gpu.uploads, uploads + 1);
}

#[test]
fn the_instance_buffer_grows_to_fit_and_an_empty_frame_draws_nothing() {
    let mut world = noop_world();
    let many: Vec<_> = (0..100).map(|index| caster(index as f32)).collect();
    publish(&mut world, &many);
    world.run_system_once(prepare_shadow_buffers).unwrap();
    let gpu = world.resource::<EntityShadowGpu>();
    let batch = gpu.views.values().next().unwrap();
    assert_eq!(batch.uploaded, many);
    assert_eq!(batch.instances.size(), 128 * INSTANCE_BYTES);
    publish(&mut world, &[]);
    world.run_system_once(prepare_shadow_buffers).unwrap();
    assert!(!world.run_system_once(shadows_uploaded).unwrap());
}

/// A live camera can resume after an empty frame even if no more storage is available.
#[test]
fn returning_shadows_reuse_the_camera_buffer_under_memory_pressure() {
    let mut world = noop_world();
    publish(&mut world, &[caster(0.0)]);
    world.run_system_once(prepare_shadow_buffers).unwrap();
    let (&view, batch) = world
        .resource::<EntityShadowGpu>()
        .views
        .iter()
        .next()
        .unwrap();
    let buffer = batch.instances.id();
    publish(&mut world, &[]);
    world.run_system_once(prepare_shadow_buffers).unwrap();
    let _failure = crate::gpu_allocation::inject(|label, _| label == "entity shadow casters");
    publish(&mut world, &[caster(1.0)]);
    world.run_system_once(prepare_shadow_buffers).unwrap();
    assert!(world.run_system_once(shadows_uploaded).unwrap());
    let batch = &world.resource::<EntityShadowGpu>().views[&view];
    assert_eq!(batch.instances.id(), buffer);
    assert_eq!(batch.uploaded, [caster(1.0)]);
}

/// An idle camera must release its depth and caster bindings.
#[test]
fn clearing_the_scene_releases_shadow_bindings() {
    let mut world = noop_world();
    publish(&mut world, &[caster(0.0)]);
    world.run_system_once(prepare_shadow_buffers).unwrap();
    let gpu = world.resource::<EntityShadowGpu>();
    let (&view, batch) = gpu.views.iter().next().unwrap();
    let device = world.resource::<RenderDevice>();
    let stencil = crate::scene_sampling::tests::texture(
        device,
        TextureFormat::Stencil8,
        1,
        TextureUsages::RENDER_ATTACHMENT,
    );
    let stencil_view = stencil.create_view(&default());
    let key = BindGroupKey {
        depth: stencil_view.id(),
        instances: batch.instances.id(),
        view_uniforms: gpu.params.id(),
    };
    let entry = gpu.layouts[0]
        .entries
        .iter()
        .find(|e| e.binding == 3)
        .unwrap();
    let layout = device.create_bind_group_layout("caster fixture", std::slice::from_ref(entry));
    let group = device.create_bind_group(
        "caster fixture",
        &layout,
        &[BindGroupEntry {
            binding: entry.binding,
            resource: batch.instances.as_entire_binding(),
        }],
    );
    world.entity_mut(view).insert(EntityShadowView {
        stencil,
        stencil_view,
        format: render_scene::SCENE_COLOR_FORMAT,
        pipeline: CachedRenderPipelineId::INVALID,
        bind_group: Some((key, group)),
    });
    assert!(reads_depth(&world, view));
    publish(&mut world, &[]);
    world.run_system_once(prepare_shadow_buffers).unwrap();
    assert!(!reads_depth(&world, view));
    assert!(
        world
            .get::<EntityShadowView>(view)
            .unwrap()
            .bind_group
            .is_none()
    );
}

/// Each camera uploads only its visible casters, even when the scene revision is unchanged.
#[test]
fn moving_one_view_changes_only_its_batch() {
    let mut world = noop_world();
    let first = world
        .query::<(Entity, &ExtractedView)>()
        .single(&world)
        .unwrap()
        .0;
    let second = add_view(&mut world, 500.0);
    publish(&mut world, &[caster(0.0), caster(500.0), caster(1000.0)]);
    let mut prepare = IntoSystem::into_system(prepare_shadow_buffers);
    prepare.initialize(&mut world);
    prepare.run((), &mut world).unwrap();
    let gpu = world.resource::<EntityShadowGpu>();
    assert_eq!(gpu.views[&first].uploaded, [caster(0.0)]);
    assert_eq!(gpu.views[&second].uploaded, [caster(500.0)]);
    assert_ne!(
        gpu.views[&first].instances.id(),
        gpu.views[&second].instances.id()
    );
    let uploads = gpu.uploads;
    world
        .get_mut::<ExtractedView>(second)
        .unwrap()
        .world_from_view = bevy::prelude::GlobalTransform::from_xyz(1000.0, 64.0, -64.0);
    prepare.run((), &mut world).unwrap();
    let gpu = world.resource::<EntityShadowGpu>();
    assert_eq!(gpu.views[&first].culls, 1);
    assert_eq!(gpu.views[&second].culls, 2);
    assert_eq!(gpu.views[&second].uploaded, [caster(1000.0)]);
    assert_eq!(gpu.uploads, uploads + 1);
    world.despawn(first);
    publish(&mut world, &[caster(20.0), caster(1000.0)]);
    prepare.run((), &mut world).unwrap();
    let gpu = world.resource::<EntityShadowGpu>();
    assert!(!gpu.views.contains_key(&first));
    assert_eq!(gpu.uploads, uploads + 1);
    publish(&mut world, &[caster(20.0)]);
    prepare.run((), &mut world).unwrap();
    assert!(!world.run_system_once(shadows_uploaded).unwrap());
}

/// The prepare systems stop once an empty caster list has been uploaded, and resume with casters.
#[test]
fn shadow_systems_idle_once_the_last_casters_are_cleared() {
    let mut world = noop_world();
    let has_work = |world: &mut World| world.run_system_once(has_shadow_work).unwrap();
    assert!(
        has_work(&mut world),
        "the initial empty list is not uploaded yet"
    );
    world.run_system_once(prepare_shadow_buffers).unwrap();
    assert!(!has_work(&mut world));
    publish(&mut world, &[caster(0.0)]);
    assert!(has_work(&mut world));
    world.run_system_once(prepare_shadow_buffers).unwrap();
    assert!(
        has_work(&mut world),
        "a drawn caster keeps the systems running"
    );
    publish(&mut world, &[]);
    assert!(has_work(&mut world));
    world.run_system_once(prepare_shadow_buffers).unwrap();
    assert!(!has_work(&mut world));
    let view = *world
        .resource::<EntityShadowGpu>()
        .views
        .keys()
        .next()
        .unwrap();
    world.despawn(view);
    assert!(has_work(&mut world));
    world.run_system_once(prepare_shadow_buffers).unwrap();
    assert!(world.resource::<EntityShadowGpu>().views.is_empty());
    assert!(!has_work(&mut world));
}

/// Every supported count uses per-sample depth and an overlap stencil, with no colour input.
#[test]
fn pipeline_multiplies_colour_once_per_sample_and_keeps_alpha() {
    let gpu = EntityShadowGpu::new(&noop_world().resource::<RenderDevice>().clone());
    for format in [TextureFormat::Rgba8Unorm, render_scene::SCENE_HDR_FORMAT] {
        for samples in [1, 2, 4, 8] {
            let descriptor = pipeline_descriptor(
                gpu.layouts[usize::from(samples > 1)].clone(),
                format,
                samples,
            );
            let target = descriptor.fragment.as_ref().unwrap().targets[0]
                .as_ref()
                .unwrap();
            let blend = target.blend.unwrap();
            assert_eq!(blend.color.src_factor, BlendFactor::Zero);
            assert_eq!(blend.color.dst_factor, BlendFactor::Src);
            assert_eq!(target.write_mask, ColorWrites::COLOR);
            assert_eq!(descriptor.multisample.count, samples);
            assert_eq!(descriptor.primitive.cull_mode, Some(Face::Front));
            let stencil = descriptor.depth_stencil.unwrap();
            assert_eq!(stencil.format, TextureFormat::Stencil8);
            assert_eq!(stencil.stencil.back.compare, CompareFunction::NotEqual);
            assert_eq!(stencil.stencil.back.pass_op, StencilOperation::Replace);
        }
    }
}

#[path = "coverage_tests.rs"]
mod coverage;

#[test]
fn shader_parameter_block_matches_the_rust_layout() {
    let source =
        crate::shader_source::standalone(include_str!("../entity_shadow.wesl"), &["MULTISAMPLED"]);
    let module = naga::front::wgsl::parse_str(&source).expect("entity shadow shader parses");
    let mut layouter = naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).unwrap();
    let params = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("ShadowParams"))
        .map(|(handle, _)| handle)
        .expect("ShadowParams struct");
    assert_eq!(
        layouter[params].size as usize,
        size_of::<EntityShadowParams>()
    );
}

#[test]
fn shadow_depth_variants_validate_without_resolving_scene_colour() {
    for definitions in [&[][..], &["MULTISAMPLED"][..]] {
        let source =
            crate::shader_source::standalone(include_str!("../entity_shadow.wesl"), definitions);
        let module = naga::front::wgsl::parse_str(&source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
}

#[test]
fn neutral_sky_shades_with_the_plain_grey_and_the_end_has_no_glow() {
    let noon = AtmosphereFrame::from_bedrock_time(6_000.0, 0.0, 0.0);
    let colour = shadow_params(&noon).colour;
    for channel in &colour[..3] {
        assert!((0.67..=0.73).contains(channel));
    }
    let end = noon.with_sky_kind(SkyKind::End);
    assert_eq!(shadow_params(&end).colour, [0.7, 0.7, 0.7, 1.0]);
}

/// The shadow pass is encoded only while casters are uploaded.
#[test]
fn the_shadow_pass_runs_only_while_casters_are_uploaded() {
    let mut world = noop_world();
    assert!(
        !world.run_system_once(shadows_uploaded).unwrap(),
        "an empty scene draws nothing"
    );
    let mut prepare = IntoSystem::into_system(prepare_shadow_buffers);
    prepare.initialize(&mut world);

    publish(&mut world, &[caster(0.0)]);
    prepare.run((), &mut world).unwrap();
    assert!(world.run_system_once(shadows_uploaded).unwrap());

    publish(&mut world, &[]);
    prepare.run((), &mut world).unwrap();
    assert!(!world.run_system_once(shadows_uploaded).unwrap());
}
