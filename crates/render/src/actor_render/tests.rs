use crate::shader_source;
use render_api::PoseGeneration;
use std::sync::Arc;

use bevy::{
    app::SubApp,
    asset::Assets,
    core_pipeline::core_3d::{Opaque3d, Transparent3d},
    ecs::schedule::Schedule,
    prelude::{App, Shader},
    render::{
        ExtractSchedule, Render, RenderApp, RenderStartup,
        render_phase::DrawFunctions,
        renderer::{RenderDevice, RenderQueue},
    },
};

use super::{
    ACTOR_SHADER_SOURCE, ActorGpu, ActorPipelineKey, ActorPipelineSpecializer,
    ActorRenderInstalled, ActorRenderPlugin, actor_artwork_layout, actor_bind_group_layout,
    actor_pipeline_descriptor, player_skins_resident,
};

#[path = "pipeline_prewarm_tests.rs"]
mod pipeline_prewarm_tests;

#[path = "pipeline_raster_tests.rs"]
mod pipeline_raster_tests;

#[path = "pipeline_material_gpu_tests.rs"]
mod pipeline_material_gpu_tests;

#[path = "frame_order_tests.rs"]
mod frame_order_tests;

#[path = "draw_span_tests.rs"]
mod draw_span_tests;

#[path = "allocation_fault_tests.rs"]
pub(crate) mod allocation_fault_tests;

/// A residency holding one standard-raster skin in class 0, layer 0.
fn one_resident_skin() -> Arc<render_model::ActorSkinResidency> {
    let skin = render_api::SkinRgba8::from(vec![255; render_model::STANDARD_SKIN_BYTES]);
    let mut residency = render_model::ActorSkinResidency::default();
    residency.classes[0] = Arc::from([Some(render_model::ResidentSkin {
        texels: Arc::clone(skin.pixels()),
        skin,
        admission: 1,
    })]);
    Arc::new(residency)
}

#[test]
fn shared_skin_layer_prepares_one_texture_layer_for_multiple_actors() {
    let mut frame = render_scene::ActorRenderFrame::default();
    frame.rig.instances = Arc::from([
        render_model::ActorGpuInstance {
            texture_layer: 0,
            ..Default::default()
        },
        render_model::ActorGpuInstance {
            texture_layer: 0,
            ..Default::default()
        },
    ]);
    frame.skins = one_resident_skin();

    assert!(player_skins_resident(&frame));
}

#[test]
fn dragon_dissolve_depth_and_color_passes_keep_their_distinct_depth_contracts() {
    use bevy::prelude::Msaa;
    use bevy::render::render_resource::{ColorWrites, CompareFunction, Specializer};
    for material in [
        assets::EntityRenderMaterial::DissolveDepth,
        assets::EntityRenderMaterial::DissolveColor,
    ] {
        let mut descriptor = actor_pipeline_descriptor(actor_bind_group_layout());
        ActorPipelineSpecializer
            .specialize(
                ActorPipelineKey {
                    msaa: Msaa::Off,
                    format: render_scene::SCENE_COLOR_FORMAT,
                    material: material as u32,
                    raster: assets::entity::material::UNAUTHORED_RENDER_STATE,
                },
                &mut descriptor,
            )
            .unwrap();
        let depth = descriptor.depth_stencil.unwrap();
        let target = descriptor.fragment.unwrap().targets[0].clone().unwrap();
        assert_eq!(depth.depth_write_enabled, Some(true));
        assert_eq!(target.blend, None);
        if material == assets::EntityRenderMaterial::DissolveDepth {
            assert_eq!(target.write_mask, ColorWrites::empty());
            assert_eq!(depth.depth_compare, Some(CompareFunction::GreaterEqual));
        } else {
            assert_eq!(target.write_mask, ColorWrites::ALL);
            assert_eq!(depth.depth_compare, Some(CompareFunction::Equal));
        }
    }
}

#[test]
fn actor_material_states_specialize_culling_blending_and_depth_write_independently() {
    use bevy::prelude::Msaa;
    use bevy::render::render_resource::{BlendFactor, Face, Specializer};
    for (cull, blend, depth_write) in [
        (true, false, true),
        (false, true, true),
        (true, true, false),
    ] {
        let material = crate::actor::test_material::TestMaterial {
            alpha_test: true,
            cull,
            blend,
            depth_write,
            ..Default::default()
        }
        .material(assets::EntityRenderMaterial::Default);
        let mut descriptor = actor_pipeline_descriptor(actor_bind_group_layout());
        ActorPipelineSpecializer
            .specialize(
                ActorPipelineKey {
                    msaa: Msaa::Off,
                    format: render_scene::SCENE_COLOR_FORMAT,
                    material: material.gpu_word(),
                    raster: material.raster(),
                },
                &mut descriptor,
            )
            .unwrap();
        assert_eq!(descriptor.primitive.cull_mode, cull.then_some(Face::Back));
        assert_eq!(
            descriptor.depth_stencil.unwrap().depth_write_enabled,
            Some(depth_write)
        );
        let actual = descriptor.fragment.unwrap().targets[0]
            .as_ref()
            .unwrap()
            .blend;
        assert_eq!(actual.is_some(), blend);
        if let Some(actual) = actual {
            assert_eq!(actual.color.src_factor, BlendFactor::SrcAlpha);
            assert_eq!(actual.color.dst_factor, BlendFactor::OneMinusSrcAlpha);
        }
    }
}

#[test]
fn skin_preparation_rejects_slots_that_are_not_resident() {
    let mut frame = render_scene::ActorRenderFrame::default();
    frame.rig.instances = Arc::from([render_model::ActorGpuInstance {
        texture_layer: 0,
        ..Default::default()
    }]);
    assert!(!player_skins_resident(&frame));

    frame.skins = one_resident_skin();
    assert!(player_skins_resident(&frame));
    for slot in [1, render_model::pack_skin_slot(1, 0)] {
        Arc::make_mut(&mut frame.rig.instances)[0].texture_layer = slot;
        assert!(!player_skins_resident(&frame));
    }
}

#[test]
fn generic_only_frames_do_not_require_or_reinterpret_player_skins() {
    let mut frame = render_scene::ActorRenderFrame::default();
    frame.rig.instances = Arc::from([render_model::ActorGpuInstance {
        texture_layer: 17,
        ..Default::default()
    }]);
    frame.instance_pages = Arc::from([1]);
    assert!(
        player_skins_resident(&frame),
        "generic layer is not a player-skin layer"
    );
    frame.instance_pages = Arc::from([0]);
    assert!(!player_skins_resident(&frame));
}

/// Builds one valid generic draw without player skin residency or installed assets.
pub(super) fn generic_frame() -> render_scene::ActorRenderFrame {
    use render_model::{ActorDrawManifestEntry, ActorRenderIdentity, ActorRigRoute};
    use render_model::{ActorRigVertex, EntityRigId};
    let mut frame = render_scene::ActorRenderFrame::default();
    frame.rig.frame_generation = 1;
    frame.rig.geometry_revision = 1;
    frame.rig.maximum_vertex_count = 3;
    frame.rig.instances = Arc::from([render_model::ActorGpuInstance {
        texture_layer: 0,
        ..Default::default()
    }]);
    frame.instance_pages = Arc::from([1]);
    frame.rig.previous_bones = Arc::from([[[0.0; 4]; 3]]);
    frame.rig.current_bones = Arc::clone(&frame.rig.previous_bones);
    frame.rig.manifest = Arc::from([ActorDrawManifestEntry {
        identity: ActorRenderIdentity {
            session_id: 1,
            dimension: 0,
            runtime_id: 2,
            spawn_revision: std::num::NonZeroU64::new(3).unwrap(),
            ingress_sequence: 4,
            source_tick: None,
            movement_revision: 0,
            pose_generation: PoseGeneration::new(1),
            layer: 0,
        },
        rig: EntityRigId(0),
        completed_tick: 1,
        reset_generation: 1,
        route: ActorRigRoute::Compiled,
        instance_index: 0,
        previous_bone_base: 0,
        current_bone_base: 0,
        bone_count: 1,
    }]);
    frame.rig.geometry_vertices = render_model::ActorRigVertexSegments::from_vertices(
        [ActorRigVertex {
            position: [0.0; 3],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0; 2],
            back_uv: [0.0; 2],
            bone_index: 0,
            surface: Default::default(),
            glint_origin: [0.0; 2],
        }; 3],
    );
    frame.rig.geometry_spans = Arc::from([render_model::ActorRigGeometrySpan {
        first_vertex: 0,
        vertex_count: 3,
    }]);
    let mut artwork = render_model::ActorArtworkPages::default();
    artwork.identity = [1; 32];
    artwork.entity_identity = [2; 32];
    artwork.pages = Arc::from([render_model::ActorTexturePage {
        width: 16,
        height: 16,
        layers: 1,
        multitexture: false,
        rgba8: vec![255; 1024].into(),
    }]);
    frame.artwork = Arc::new(artwork);
    frame
}

#[test]
fn first_generic_only_frame_prepares_after_an_empty_skin_revision() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = app_with_noop_render_sub_app();
    app.add_plugins(ActorRenderPlugin);
    app.finish();
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.run_schedule(RenderStartup);
    world.resource_mut::<ActorGpu>().skin_revision = 0;
    let frame = generic_frame();
    world.insert_resource(frame);
    world
        .run_system_once(super::prepare_actor_resources)
        .unwrap();
    let gpu = world.resource::<ActorGpu>();
    assert_eq!(gpu.instance_count, 1);
    assert_eq!(gpu.artwork.pages.len(), 1);
    let mut replacement = world
        .resource::<render_scene::ActorRenderFrame>()
        .artwork
        .as_ref()
        .clone();
    replacement.identity = [3; 32];
    replacement.entity_identity = [4; 32];
    world
        .resource_mut::<render_scene::ActorRenderFrame>()
        .artwork = Arc::new(replacement);
    world
        .run_system_once(super::prepare_actor_resources)
        .unwrap();
    // A session pack's artwork replaces the old generation instead of hiding neutral pages.
    let gpu = world.resource::<ActorGpu>();
    assert!(gpu.artwork_current);
    assert_eq!(gpu.artwork_identity, [3; 32]);
    assert_eq!(gpu.artwork.pages.len(), 1);
    assert!(gpu.artwork.page(0).unwrap().bind_group.is_none());

    let mut next = world
        .resource::<render_scene::ActorRenderFrame>()
        .artwork
        .as_ref()
        .clone();
    next.entity_identity = [5; 32];
    world
        .resource_mut::<render_scene::ActorRenderFrame>()
        .artwork = Arc::new(next);
    world
        .run_system_once(super::prepare_actor_resources)
        .unwrap();
    assert!(world.resource::<ActorGpu>().artwork_current);
}

/// Texels written into an already allocated skin layer keep the player bindings.
#[test]
fn in_place_skin_updates_keep_the_player_bind_group() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = app_with_noop_render_sub_app();
    app.add_plugins(ActorRenderPlugin);
    app.finish();
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.run_schedule(RenderStartup);
    let mut frame = generic_frame();
    frame.skins = one_resident_skin();
    frame.skin_revision = 1;
    world.insert_resource(frame);
    world
        .run_system_once(super::prepare_actor_resources)
        .unwrap();
    let device = world.resource::<RenderDevice>().clone();
    let layout = device.create_bind_group_layout("test actor layout", &[]);
    world.resource_mut::<ActorGpu>().artwork.player_bind_group =
        Some(device.create_bind_group("test actor bindings", &layout, &[]));

    let skin = render_api::SkinRgba8::from(vec![7; render_model::STANDARD_SKIN_BYTES]);
    let mut residency = render_model::ActorSkinResidency::default();
    residency.classes[0] = Arc::from([Some(render_model::ResidentSkin {
        texels: Arc::clone(skin.pixels()),
        skin,
        admission: 2,
    })]);
    let mut frame = world.resource_mut::<render_scene::ActorRenderFrame>();
    frame.skins = Arc::new(residency);
    frame.skin_revision = 2;
    world
        .run_system_once(super::prepare_actor_resources)
        .unwrap();
    let gpu = world.resource::<ActorGpu>();
    assert_eq!(gpu.skin_revision, 2);
    assert!(gpu.artwork.player_bind_group.is_some());
}

/// Installs a headless validation device and the render schedules used by actor fixtures.
pub(super) fn app_with_noop_render_sub_app() -> App {
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let mut render_app = SubApp::new();
    render_app
        .insert_resource(RenderDevice::from(device))
        .insert_resource(RenderQueue::new(queue))
        .insert_resource(DrawFunctions::<Opaque3d>::default())
        .insert_resource(DrawFunctions::<Transparent3d>::default())
        .add_schedule(Schedule::new(RenderStartup))
        .add_schedule(Render::base_schedule())
        .add_schedule(Schedule::new(ExtractSchedule));
    let mut app = App::new();
    app.insert_resource(Assets::<Shader>::default())
        .insert_sub_app(RenderApp, render_app);
    app
}

/// Composes the actor stages with the production storage strides.
fn standalone_actor_shader_source(definitions: &[&str]) -> String {
    let shader = crate::shader_safety::from_actor_wesl(
        ACTOR_SHADER_SOURCE,
        "actor.wesl",
        render_model::ACTOR_GPU_INSTANCE_WORDS,
        render_model::ACTOR_RIG_VERTEX_WORDS,
    );
    let bevy::shader::Source::Wesl(source) = shader.source else {
        panic!("actor source is WGSL");
    };
    shader_source::standalone_prepared(&source, definitions)
}

/// The fragment reads instance storage through a single flat index in every pipeline.
#[test]
fn actor_stages_share_a_compact_invariant_interface() {
    use naga::{Binding, BuiltIn, Interpolation, ShaderStage, TypeInner};
    let layout = |source: &str, coverage: bool, motion: bool| {
        let module = naga::front::wgsl::parse_str(source).unwrap();
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        let instances = module
            .global_variables
            .iter()
            .find(|(_, var)| {
                var.binding
                    .as_ref()
                    .is_some_and(|b| b.group == 0 && b.binding == 1)
            })
            .unwrap()
            .0;
        let mut interface = None;
        for (i, entry) in module.entry_points.iter().enumerate() {
            let ty = match entry.stage {
                ShaderStage::Vertex => entry.function.result.as_ref().unwrap().ty,
                ShaderStage::Fragment => {
                    assert!(
                        !info.get_entry_point(i)[instances].is_empty(),
                        "{}",
                        entry.name
                    );
                    entry.function.arguments[0].ty
                }
                _ => continue,
            };
            let TypeInner::Struct { members, .. } = &module.types[ty].inner else {
                panic!("actor interface must be a struct");
            };
            let fields: Vec<_> = members
                .iter()
                .map(|member| {
                    (
                        member.binding.clone().unwrap(),
                        module.types[member.ty].inner.clone(),
                    )
                })
                .collect();
            assert_eq!(
                fields.len(),
                8 + usize::from(coverage) + 2 * usize::from(motion)
            );
            assert!(fields.iter().any(|(binding, _)| matches!(
                binding,
                Binding::BuiltIn(BuiltIn::Position { invariant: true })
            )));
            for location in [1, 2] {
                assert!(fields.iter().any(|(binding, ty)| matches!(binding,
                    Binding::Location { location: slot, interpolation: Some(Interpolation::Flat), .. } if *slot == location
                ) && *ty == TypeInner::Scalar(naga::Scalar::U32)));
            }
            assert_eq!(interface.get_or_insert_with(|| fields.clone()), &fields);
        }
        interface.unwrap()
    };
    let solid = layout(&shader_source::actor_solid(), true, false);
    for defines in [
        &[][..],
        &["ALPHA_TO_COVERAGE"],
        &["ACTOR_GAMMA_BLEND"],
        &["ACTOR_MASK"],
        &["ACTOR_MASK", "ALPHA_TO_COVERAGE"],
        &["MASK_BLEND"],
        &["MASK_DISSOLVE"],
        &["MASK_DISSOLVE", "MASK_DISSOLVE_MSAA"],
        &["ACTOR_MOTION"],
        &["ACTOR_MOTION", "ALPHA_TO_COVERAGE"],
    ] {
        let coverage = defines.contains(&"ALPHA_TO_COVERAGE");
        let motion = defines.contains(&"ACTOR_MOTION");
        let fields = layout(&standalone_actor_shader_source(defines), coverage, motion);
        let mut compact = defines.to_vec();
        compact.push("COMPACT_BONES");
        assert_eq!(
            layout(&standalone_actor_shader_source(&compact), coverage, motion),
            fields
        );
        if coverage && !motion {
            assert_eq!(fields, solid);
        }
    }
}

// A binding the fragment stage reads must be visible to it, or pipeline creation fails validation.
#[test]
fn fragment_view_reads_are_visible_to_the_fragment_stage() {
    use bevy::render::render_resource::ShaderStages;
    assert!(crate::shader_test_support::fragment_reads_binding(
        &standalone_actor_shader_source(&[]),
        0,
        0
    ));
    assert!(
        actor_bind_group_layout().entries[0]
            .visibility
            .contains(ShaderStages::FRAGMENT)
    );
}

#[test]
fn plugin_install_is_idempotent_and_starts_one_shared_gpu_state() {
    let mut app = app_with_noop_render_sub_app();
    app.add_plugins(ActorRenderPlugin);
    app.finish();

    let render_app = app.sub_app_mut(RenderApp);
    assert!(
        render_app
            .world()
            .contains_resource::<ActorRenderInstalled>()
    );
    render_app.world_mut().run_schedule(RenderStartup);
    assert!(render_app.world().contains_resource::<ActorGpu>());
}

#[test]
fn initial_actor_allocation_failure_leaves_the_app_running_without_actor_resources() {
    for label in [
        "unchanged player material class",
        "actor interpolation clock",
        "bounded shared actor instance arena",
        "bounded shared actor previous-bone arena",
        "bounded shared actor current-bone arena",
        "player skin class array",
    ] {
        let mut app = app_with_noop_render_sub_app();
        app.add_plugins(ActorRenderPlugin);
        app.finish();
        let _failure = crate::gpu_allocation::inject(move |owner, _| owner == label);
        let world = app.sub_app_mut(RenderApp).world_mut();
        world
            .resource_mut::<bevy::ecs::schedule::Schedules>()
            .get_mut(RenderStartup)
            .unwrap()
            .set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        world.run_schedule(RenderStartup);
        assert!(!world.contains_resource::<ActorGpu>(), "{label}");
        assert!(world.contains_resource::<ActorRenderInstalled>());
    }
}

/// Loading still sees actor pipeline readiness when the initial actor allocation fails.
#[test]
fn initial_actor_allocation_failure_still_prepares_actor_pipelines() {
    use bevy::{
        math::{Mat4, UVec4},
        prelude::{GlobalTransform, Msaa},
        render::{
            render_resource::PipelineCache,
            renderer::RenderDevice,
            view::{ExtractedView, RetainedViewEntity},
        },
    };
    let mut app = app_with_noop_render_sub_app();
    app.add_plugins(ActorRenderPlugin);
    app.finish();
    let _failure =
        crate::gpu_allocation::inject(|owner, _| owner == "bounded shared actor instance arena");
    let world = app.sub_app_mut(RenderApp).world_mut();
    let device = world.resource::<RenderDevice>().clone();
    world.insert_resource(PipelineCache::new(device, false));
    let mut schedules = world.resource_mut::<bevy::ecs::schedule::Schedules>();
    let single = bevy::ecs::schedule::SingleThreadedExecutor::new;
    schedules
        .get_mut(RenderStartup)
        .unwrap()
        .set_executor(single());
    schedules.get_mut(Render).unwrap().set_executor(single());
    world.run_schedule(RenderStartup);
    assert!(!world.contains_resource::<ActorGpu>());
    // Unrelated render systems lack their resources in this harness; only actor readiness matters.
    world.insert_resource(bevy::ecs::error::FallbackErrorHandler(
        bevy::ecs::error::ignore,
    ));
    let view = world.spawn_empty().id();
    world.entity_mut(view).insert((
        Msaa::Off,
        crate::render_test_support::camera(false),
        ExtractedView {
            retained_view_entity: RetainedViewEntity::new(view.into(), None, 0),
            clip_from_view: Mat4::IDENTITY,
            world_from_view: GlobalTransform::IDENTITY,
            clip_from_world: None,
            target_format: render_scene::SCENE_COLOR_FORMAT,
            viewport: UVec4::new(0, 0, 1, 1),
            color_grading: Default::default(),
            invert_culling: false,
        },
    ));
    world.run_schedule(Render);
    assert!(
        world
            .resource::<super::ActorPipeline>()
            .draw_variant(
                Msaa::Off,
                render_scene::SCENE_COLOR_FORMAT,
                assets::EntityRenderMaterial::Default as u32,
                assets::entity::material::UNAUTHORED_RENDER_STATE
            )
            .is_some(),
        "actor pipelines are requested without actor resources"
    );
}

#[test]
fn skin_array_allocation_failure_keeps_old_view_and_does_not_publish_residency() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut gpu = super::GpuSkinArrays::new(&device).unwrap();
    let first = one_resident_skin();
    gpu.sync(&first, &device, &queue);
    let previous = gpu.view(0).id();
    let mut next = (*first).clone();
    next.classes[0] = Arc::from([first.classes[0][0].clone(), first.classes[0][0].clone()]);
    let next = Arc::new(next);
    let uploaded = gpu.uploaded_bytes;
    {
        let _failure = crate::gpu_allocation::inject(|owner, _| owner == "player skin class array");
        gpu.sync(&next, &device, &queue);
    }
    assert!(!gpu.is_synced(&next));
    assert_eq!(gpu.view(0).id(), previous);
    assert_eq!(gpu.uploaded_bytes, uploaded);
    let retry = Arc::new((*next).clone());
    gpu.sync(&retry, &device, &queue);
    assert!(gpu.is_synced(&retry));
}

/// Skin arrays allow the pack's raw view only while a pack draws, re-homed by GPU copies.
#[test]
fn skin_arrays_allow_raw_views_only_while_a_pack_draws() {
    use crate::actor::gpu::{ArtworkRawViews, permits_raw_view};
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut gpu = super::GpuSkinArrays::new(&device).unwrap();
    let skins = one_resident_skin();
    gpu.sync(&skins, &device, &queue);
    assert!(
        gpu.raw_texture(0).is_none(),
        "Vanilla arrays keep one view format"
    );
    let uploaded = gpu.uploaded_bytes;
    for pack in [true, false] {
        gpu.set_raw_views(ArtworkRawViews(pack));
        assert!(!gpu.is_synced(&skins), "a change resyncs");
        assert!(gpu.sync(&skins, &device, &queue), "the array is replaced");
        assert!(gpu.is_synced(&skins));
        assert_eq!(gpu.raw_texture(0).is_some(), pack);
        assert_eq!(gpu.uploaded_bytes, uploaded, "layers move by GPU copy");
    }
    gpu.set_raw_views(ArtworkRawViews(true));
    gpu.sync(&skins, &device, &queue);
    assert!(permits_raw_view(
        device.wgpu_device(),
        gpu.raw_texture(0).unwrap()
    ));
}

#[test]
fn pipeline_descriptor_specializes_and_noop_backend_accepts_the_binding_layout() {
    use bevy::prelude::Msaa;
    use bevy::render::render_resource::Specializer;

    let layout = actor_bind_group_layout();
    for (group, layout) in [(0, &layout), (2, &actor_artwork_layout())] {
        crate::shader_test_support::assert_binding_visibility(
            &standalone_actor_shader_source(&[]),
            group,
            layout,
        );
    }

    for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
        let mut descriptor = actor_pipeline_descriptor(layout.clone());
        ActorPipelineSpecializer
            .specialize(
                ActorPipelineKey {
                    material: 0,
                    raster: assets::entity::material::UNAUTHORED_RENDER_STATE,
                    msaa,
                    format: render_scene::SCENE_HDR_FORMAT,
                },
                &mut descriptor,
            )
            .expect("actor pipeline specializes");
        assert_eq!(descriptor.multisample.count, msaa.samples());
        assert_eq!(
            descriptor.fragment.as_ref().unwrap().targets[0]
                .as_ref()
                .unwrap()
                .format,
            render_scene::SCENE_HDR_FORMAT
        );
    }

    let app = app_with_noop_render_sub_app();
    let render_device = app.sub_app(RenderApp).world().resource::<RenderDevice>();
    render_device.create_bind_group_layout("actor layout validation", &layout.entries);
}

#[test]
fn compact_actor_layout_preserves_both_endpoints_with_four_storage_buffers() {
    use bevy::prelude::{FromWorld, World};
    let Some(gpu) = crate::gpu_snapshot::Gpu::for_fixture_with_limits(
        "compact actor endpoints",
        wgpu::Features::empty(),
        crate::device_settings::with_storage_buffer_limit(Default::default(), 4),
    ) else {
        return;
    };
    let device = RenderDevice::from(gpu.device);
    let mut world = World::new();
    world.insert_resource(device.clone());
    let pipeline = super::pipeline::ActorPipeline::from_world(&mut world);
    assert!(pipeline.compact);
    assert!(!pipeline.motion_supported);
    assert_eq!(
        crate::device_settings::vertex_storage_buffers(&pipeline.bind_group_layout),
        4
    );
    let (previous, current, offset) = super::bones::gpu_buffers(&device).unwrap();
    assert_eq!(previous.id(), current.id());
    assert_eq!(
        offset as usize,
        render_model::actor::MAX_ACTOR_POSE_BONES * render_model::actor::ACTOR_BONE_MATRIX_BYTES
    );
    assert!(offset * 2 <= previous.size());
    let shader = crate::shader_safety::from_actor_wesl(
        ACTOR_SHADER_SOURCE,
        "actor.wesl",
        render_model::ACTOR_GPU_INSTANCE_WORDS,
        render_model::ACTOR_RIG_VERTEX_WORDS,
    );
    let bevy::shader::Source::Wesl(source) = shader.source else {
        panic!("actor source is WESL");
    };
    crate::shader_test_support::assert_binding_visibility(
        &shader_source::standalone(&source, &["COMPACT_BONES"]),
        0,
        &pipeline.bind_group_layout,
    );
    device.create_bind_group_layout(
        "compact actor layout validation",
        &pipeline.bind_group_layout.entries,
    );
}

#[test]
fn rig_vertex_shader_stride_includes_both_uvs_without_changing_player_alpha() {
    assert_eq!(
        std::mem::size_of::<render_model::ActorRigVertex>(),
        render_model::ACTOR_RIG_VERTEX_WORDS * 4
    );
    assert_eq!(
        std::mem::offset_of!(render_model::ActorRigVertex, bone_index),
        40
    );
    assert!(ACTOR_SHADER_SOURCE.contains("instance_index * ACTOR_GPU_INSTANCE_WORDS"));
    assert!(ACTOR_SHADER_SOURCE.contains("vertex_words[vertex_base + 10u]"));
    assert!(ACTOR_SHADER_SOURCE.contains("material_class.x == 0u && color.a < 0.1"));
    // The one-sided plane sentinel lies below the shader's discard threshold.
    assert!(ACTOR_SHADER_SOURCE.contains("input.back_uv.x < -1.0e8"));
    const { assert!(render_model::ONE_SIDED_BACK_UV[0] < -1.0e8) };
    assert!(ACTOR_SHADER_SOURCE.contains("material_class.x == 1u && color.a == 0.0"));
}

#[test]
fn native_color_mask_alpha_controls_dye_not_opacity() {
    assert!(ACTOR_SHADER_SOURCE.contains("!color_mask_material && !multitexture_material &&"));
    assert!(ACTOR_SHADER_SOURCE.contains("mix(color.rgb, color.rgb * dye, color.a)"));
    assert!(ACTOR_SHADER_SOURCE.contains("color.a * change_color.a"));
    let descriptor = actor_pipeline_descriptor(actor_bind_group_layout());
    assert!(
        descriptor.fragment.unwrap().targets[0]
            .as_ref()
            .unwrap()
            .blend
            .is_none()
    );
    assert_eq!(
        descriptor.depth_stencil.unwrap().depth_write_enabled,
        Some(true)
    );
}

#[test]
fn native_multitexture_mixes_rgb_once_without_using_base_alpha_as_coverage() {
    assert_eq!(
        std::mem::offset_of!(render_model::ActorGpuInstance, multitexture_layers) / 4,
        25
    );
    assert!(ACTOR_SHADER_SOURCE.contains("!color_mask_material && !multitexture_material &&"));
    assert_eq!(
        std::mem::offset_of!(render_model::ActorGpuInstance, multitexture_layers) / 4,
        std::mem::offset_of!(render_model::ActorGpuInstance, material) / 4 - 2
    );
}

fn diagnostic_body(runtime_id: u64, texture_layer: u32) -> render_model::ActorRigSubmission {
    use render_model::{ActorRenderIdentity, ActorRigRenderInput, ActorRigRoute};
    let bone = render_model::RenderBoneTransform {
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation_scale: [0.0, 0.0, 0.0, 1.0],
        axis_scale: render_model::UNIT_AXIS_SCALE,
    };
    render_model::ActorRigSubmission {
        material: Default::default(),
        culling_bounds: Default::default(),
        input: ActorRigRenderInput {
            identity: ActorRenderIdentity {
                session_id: 1,
                dimension: 0,
                runtime_id,
                spawn_revision: std::num::NonZeroU64::MIN,
                ingress_sequence: 1,
                source_tick: Some(1),
                movement_revision: 1,
                pose_generation: PoseGeneration::new(1),
                layer: 0,
            },
            rig: render_model::EntityRigId(u32::MAX),
            previous_bones: Arc::from([bone; 6]),
            current_bones: Arc::from([bone; 6]),
            completed_tick: 1,
            reset_generation: 1,
        },
        world_from_actor: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 64.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        position_remainder: [0.0; 3],
        texture_layer,
        route: ActorRigRoute::Diagnostic,
        tint: 0,
        uv_anim: render_model::IDENTITY_UV_ANIM,
        light: 0,
        overlay_rgba8: 0,
    }
}

/// A standard raster upscaled from a `side`-texel skin of one varying colour per texel.
fn upscaled_skin(seed: u8, side: usize) -> render_api::SkinRgba8 {
    let standard = render_model::STANDARD_SKIN_SIDE;
    let scale = standard / side;
    let mut out = vec![0; render_model::STANDARD_SKIN_BYTES];
    for (index, texel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % standard / scale, index / standard / scale);
        texel.copy_from_slice(&[seed, x as u8, y as u8, 255]);
    }
    out.into()
}

/// Publishes the players in `shown` (runtime id, skin) and syncs the GPU arrays to that frame.
fn publish_and_sync(
    scene: &mut render_scene::ActorRenderScene,
    gpu: &mut super::GpuSkinArrays,
    device: &RenderDevice,
    queue: &RenderQueue,
    shown: &[(u64, &render_api::SkinRgba8)],
) -> Vec<u32> {
    let skins: Vec<_> = shown.iter().map(|(_, skin)| (*skin).clone()).collect();
    let frame = scene.update_rigs(
        0.5,
        None,
        shown
            .iter()
            .enumerate()
            .map(|(index, (runtime_id, _))| diagnostic_body(*runtime_id, index as u32)),
        &skins,
    );
    assert!(player_skins_resident(frame));
    gpu.sync(&frame.skins, device, queue);
    assert!(gpu.is_synced(&frame.skins));
    frame
        .rig
        .instances
        .iter()
        .map(|instance| instance.texture_layer)
        .collect()
}

#[test]
fn skin_arrays_upload_only_newly_admitted_skins() {
    let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut gpu = super::GpuSkinArrays::new(&device).unwrap();
    let mut scene = render_scene::ActorRenderScene::default();
    let skins: Vec<_> = (0..6).map(|seed| upscaled_skin(seed, 64)).collect();
    let classic = 64 * 64 * 4;

    let first: Vec<_> = (0..4)
        .map(|index| (index + 1, &skins[index as usize]))
        .collect();
    let layers = publish_and_sync(&mut scene, &mut gpu, &device, &queue, &first);
    assert_eq!(gpu.uploaded_bytes, 4 * classic);

    // Players leaving and re-entering view sample their existing layers.
    let subset = [first[3], first[1]];
    let mut moved = publish_and_sync(&mut scene, &mut gpu, &device, &queue, &subset);
    moved.sort_unstable();
    let mut expected = [layers[1], layers[3]];
    expected.sort_unstable();
    assert_eq!(moved, expected);
    publish_and_sync(&mut scene, &mut gpu, &device, &queue, &first);
    assert_eq!(gpu.uploaded_bytes, 4 * classic);

    // HD skins upload only their native layer; growing the array copies resident layers on
    // the GPU instead of re-uploading them.
    let hd = [upscaled_skin(9, 256), upscaled_skin(10, 256)];
    let mut shown = first.clone();
    shown.push((5, &hd[0]));
    let one = publish_and_sync(&mut scene, &mut gpu, &device, &queue, &shown);
    assert_eq!(gpu.uploaded_bytes, 4 * classic + 256 * 256 * 4);
    shown.push((6, &hd[1]));
    let two = publish_and_sync(&mut scene, &mut gpu, &device, &queue, &shown);
    assert_eq!(scene.frame().skins.classes[3].len(), 2);
    assert_eq!(two[..5], one[..]);
    assert_eq!(gpu.uploaded_bytes, 4 * classic + 2 * 256 * 256 * 4);
}

#[test]
fn skin_array_burst_uses_existing_geometric_headroom() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let mut gpu = super::GpuSkinArrays::new(&device).unwrap();
    let mut scene = render_scene::ActorRenderScene::default();
    let skins: Vec<_> = (0..8).map(|seed| upscaled_skin(seed, 64)).collect();
    let mut view = None;
    for count in 1..=skins.len() {
        let shown: Vec<_> = skins[..count]
            .iter()
            .enumerate()
            .map(|(index, skin)| (index as u64 + 1, skin))
            .collect();
        publish_and_sync(&mut scene, &mut gpu, &device, &queue, &shown);
        let current = gpu.view(1).id();
        assert_eq!(*view.get_or_insert(current), current);
    }
    assert_eq!(gpu.uploaded_bytes, (skins.len() * 64 * 64 * 4) as u64);
}

#[test]
fn failed_actor_buffer_publications_skip_draws_and_later_publications_recover() {
    use bevy::ecs::system::RunSystemOnce;
    for label in [
        "shared actor rig vertices",
        "shared actor rig geometry spans",
        "actor instance and bone upload",
    ] {
        let mut app = app_with_noop_render_sub_app();
        app.add_plugins(ActorRenderPlugin);
        app.finish();
        let world = app.sub_app_mut(RenderApp).world_mut();
        world.run_schedule(RenderStartup);
        world.insert_resource(generic_frame());
        world
            .run_system_once(super::prepare_actor_resources)
            .unwrap();
        assert_eq!(world.resource::<ActorGpu>().instance_count, 1);
        {
            let mut frame = world.resource_mut::<render_scene::ActorRenderFrame>();
            frame.rig.geometry_revision += 1;
            frame.rig.frame_generation += 1;
            Arc::make_mut(&mut frame.rig.instances)[0].tint ^= 1;
            frame.rig.geometry_vertices = render_model::ActorRigVertexSegments::from_vertices(
                vec![render_model::ActorRigVertex::default(); 12],
            );
            frame.rig.geometry_spans = vec![frame.rig.geometry_spans[0]; 2].into();
        }
        {
            let _failure = crate::gpu_allocation::inject(move |owner, _| owner == label);
            world
                .run_system_once(super::prepare_actor_resources)
                .unwrap();
        }
        assert_eq!(world.resource::<ActorGpu>().instance_count, 0, "{label}");
        world
            .run_system_once(super::prepare_actor_resources)
            .unwrap();
        assert_eq!(
            world.resource::<ActorGpu>().instance_count,
            0,
            "failed publication stays suppressed: {label}"
        );
        {
            let mut frame = world.resource_mut::<render_scene::ActorRenderFrame>();
            frame.rig.geometry_revision += 1;
            frame.rig.frame_generation += 1;
        }
        world
            .run_system_once(super::prepare_actor_resources)
            .unwrap();
        assert_eq!(world.resource::<ActorGpu>().instance_count, 1, "{label}");
    }
}

#[test]
fn unchanged_actor_publications_skip_writes_and_fraction_changes_only_upload_the_clock() {
    use bevy::ecs::system::RunSystemOnce;
    use std::{cell::RefCell, rc::Rc};

    let mut app = app_with_noop_render_sub_app();
    app.add_plugins(ActorRenderPlugin);
    app.finish();
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.run_schedule(RenderStartup);
    let mut frame = generic_frame();
    world.insert_resource(frame.clone());
    world
        .run_system_once(super::prepare_actor_resources)
        .unwrap();
    let writes = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&writes);
    let _record = crate::gpu_allocation::inject(move |label, bytes| {
        if label == "actor instance and bone upload" {
            seen.borrow_mut().push(bytes);
        }
        false
    });
    frame.rig.frame_generation += 1;
    world.insert_resource(frame.clone());
    world
        .run_system_once(super::prepare_actor_resources)
        .unwrap();
    assert!(writes.borrow().is_empty());
    assert_eq!(world.resource::<ActorGpu>().instance_count, 1);
    Arc::make_mut(&mut frame.rig.instances)[0].partial_tick = 0.5;
    frame.rig.frame_generation += 1;
    world.insert_resource(frame);
    world
        .run_system_once(super::prepare_actor_resources)
        .unwrap();
    assert_eq!(&*writes.borrow(), &[size_of::<[f32; 2]>() as u64]);
    assert_eq!(world.resource::<ActorGpu>().instances[0].partial_tick, 0.5);
}
