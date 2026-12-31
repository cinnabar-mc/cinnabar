//! Allocation faults reach preparation, queued draw commands and the next valid frame.

use super::super::*;
use super::*;
use bevy::{
    diagnostic::FrameCount,
    ecs::schedule::SingleThreadedExecutor,
    prelude::*,
    render::{
        batching::gpu_preprocessing::GpuPreprocessingMode,
        render_phase::{
            BinnedPhaseItem, PhaseItem, ViewBinnedRenderPhases, ViewSortedRenderPhases,
        },
        view::{ExtractedView, ViewUniforms, prepare_view_uniforms},
    },
};
use std::{cell::RefCell, rc::Rc};

#[derive(Resource, Default)]
struct Frames(u32);

#[derive(Resource, Default)]
struct ExecutedSpans(Vec<crate::actor::gpu::ActorDrawSpan>);

/// Resets the real phases and proves the render schedule keeps advancing after faults.
fn begin_frame(
    views: Query<&ExtractedView>,
    mut opaque: ResMut<ViewBinnedRenderPhases<Opaque3d>>,
    mut transparent: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    mut frames: ResMut<Frames>,
) {
    frames.0 += 1;
    for view in &views {
        opaque.prepare_for_new_frame(view.retained_view_entity, GpuPreprocessingMode::None);
        transparent.prepare_for_new_frame(view.retained_view_entity);
    }
}

/// Installs the production actor plugin, shaders, lighting and a headless validation device.
pub(crate) fn fixture() -> App {
    bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let (mut app, _) = crate::queue_review_support::app();
    let mut render = SubApp::new();
    *render.world_mut() = std::mem::take(app.world_mut());
    render
        .add_schedule(Schedule::new(RenderStartup))
        .add_schedule(Render::base_schedule())
        .add_schedule(Schedule::new(ExtractSchedule))
        .init_resource::<DrawFunctions<Opaque3d>>()
        .init_resource::<ViewBinnedRenderPhases<Opaque3d>>()
        .init_resource::<ViewUniforms>()
        .init_resource::<FrameCount>()
        .init_resource::<Frames>()
        .init_resource::<ExecutedSpans>()
        .init_resource::<render_scene::NametagSceneResource>()
        .add_systems(Render, begin_frame.in_set(RenderSystems::PrepareViews))
        .add_systems(
            Render,
            prepare_view_uniforms.in_set(RenderSystems::PrepareResources),
        )
        .add_systems(Render, execute_draws.in_set(RenderSystems::Render));
    crate::lighting::init_inputs(render.world_mut());
    app.insert_resource(Assets::<Shader>::default());
    app.insert_sub_app(RenderApp, render);
    app.add_plugins(ActorRenderPlugin);
    crate::lighting::install(&mut app);
    app.finish();
    let _view_shader =
        app.world_mut()
            .resource_mut::<Assets<Shader>>()
            .add(crate::shader_safety::from_wesl(
                crate::shader_source::VIEW,
                "embedded://bevy_render/view.wesl",
            ));
    let shaders = app
        .world()
        .resource::<Assets<Shader>>()
        .iter()
        .map(|(id, shader)| (id, shader.clone()))
        .collect::<Vec<_>>();
    let world = app.sub_app_mut(RenderApp).world_mut();
    for (id, shader) in shaders {
        world.resource_mut::<PipelineCache>().set_shader(id, shader);
    }
    world
        .resource_mut::<bevy::ecs::schedule::Schedules>()
        .get_mut(Render)
        .unwrap()
        .set_executor(SingleThreadedExecutor::new());
    world.run_schedule(RenderStartup);
    // Single-sample rendering keeps this witness small; MSAA allocation is covered separately.
    let view = world
        .query_filtered::<Entity, With<ExtractedView>>()
        .single(world)
        .unwrap();
    world.entity_mut(view).insert(Msaa::Off);
    app
}

/// Gives each page distinct original pixels and each instance its corresponding page.
pub(crate) fn publication(generation: u64, markers: &[u8], layers: u32) -> ActorRenderFrame {
    let mut frame = generic_frame();
    frame.rig.frame_generation = generation;
    frame.rig.geometry_revision = generation;
    let instance = frame.rig.instances[0];
    frame.rig.instances = vec![
        render_model::ActorGpuInstance {
            texture_layer: layers - 1,
            ..instance
        };
        markers.len()
    ]
    .into();
    let entry = frame.rig.manifest[0].clone();
    frame.rig.manifest = (0..markers.len())
        .map(|index| {
            let mut entry = entry.clone();
            entry.instance_index = index as u32;
            entry.identity.runtime_id += index as u64;
            entry.identity.pose_generation = PoseGeneration::new(generation);
            entry.completed_tick = generation;
            entry
        })
        .collect::<Vec<_>>()
        .into();
    frame.instance_pages = (1..=markers.len() as u16).collect::<Vec<_>>().into();
    let artwork = Arc::make_mut(&mut frame.artwork);
    artwork.entity_identity = [generation as u8; 32];
    artwork.pages = markers
        .iter()
        .map(|&marker| render_model::ActorTexturePage {
            width: 4,
            height: 4,
            layers,
            rgba8: [marker, 64, 128, 255].repeat(16 * layers as usize).into(),
            multitexture: false,
        })
        .collect::<Vec<_>>()
        .into();
    frame
}

/// Runs real queued opaque commands and returns only spans that reached a GPU draw.
pub(crate) fn draw_frame(
    app: &mut App,
    frame: &ActorRenderFrame,
) -> Vec<crate::actor::gpu::ActorDrawSpan> {
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.insert_resource(frame.clone());
    world.run_schedule(Render);
    let spans = world.resource::<ExecutedSpans>().0.clone();
    let outcome = world.resource::<render_scene::ActorDrawOutcome>();
    let gpu = world.resource::<ActorGpu>();
    for &page in frame.instance_pages.iter() {
        // This fixture executes only Opaque3d. A page shared with an unexecuted
        // sorted span must also be withheld. Hand and mask-only pages are separate.
        let mut expected = gpu.spans.iter().filter(|span| span.page == page).peekable();
        if gpu.instance_count != 0 && expected.peek().is_none() {
            continue;
        }
        assert_eq!(
            outcome.draws(page),
            gpu.instance_count != 0 && expected.all(|span| spans.contains(span)),
            "page {page} reports what was drawn"
        );
    }
    assert!(app.should_exit().is_none());
    spans
}

/// Executes the queued commands before render cleanup removes their phase.
fn execute_draws(world: &mut World) {
    let generation = world.resource::<ActorRenderFrame>().rig.frame_generation;
    let id = world
        .resource::<ActorPipeline>()
        .draw_variant(
            Msaa::Off,
            render_scene::SCENE_COLOR_FORMAT,
            assets::EntityRenderMaterial::Default as u32,
            assets::entity::material::UNAUTHORED_RENDER_STATE,
        )
        .unwrap();
    if world.contains_resource::<LeavePipelineQueued>() {
        assert!(
            world
                .resource::<PipelineCache>()
                .get_render_pipeline(id)
                .is_none()
        );
    } else {
        world
            .resource_mut::<PipelineCache>()
            .block_on_render_pipeline(id);
        assert!(
            world
                .resource::<PipelineCache>()
                .get_render_pipeline(id)
                .is_some(),
            "fixture actor pipeline: {:?}",
            world
                .resource::<PipelineCache>()
                .get_render_pipeline_state(id)
        );
    }
    let (view, retained) = world
        .query::<(Entity, &ExtractedView)>()
        .single(world)
        .map(|(entity, view)| (entity, view.retained_view_entity))
        .unwrap();
    let device = world.resource::<RenderDevice>().clone();
    let queue = world.resource::<RenderQueue>().clone();
    let attachment = |format| {
        device
            .create_texture(&TextureDescriptor {
                label: Some("allocation fault draw witness"),
                size: Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT,
                texture_binding_view_dimension: None,
                view_formats: &[],
            })
            .create_view(&Default::default())
    };
    let color = attachment(render_scene::SCENE_COLOR_FORMAT);
    let depth = attachment(CORE_3D_DEPTH_FORMAT);
    let (_, commands) = crate::render_test_support::record(world, &device, |world, context| {
        let colors = [Some(RenderPassColorAttachment {
            view: &color,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })];
        let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
            color_attachments: &colors,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let phases = world.resource::<ViewBinnedRenderPhases<Opaque3d>>();
        let phase = phases.get(&retained).unwrap();
        let mut functions = world.resource::<DrawFunctions<Opaque3d>>().write();
        functions.prepare(world);
        for ((batch, bin), entries) in &phase.non_mesh_items {
            for (main_entity, entity) in &entries.entities {
                let item = Opaque3d::new(
                    batch.clone(),
                    bin.clone(),
                    (*entity, *main_entity),
                    0..1,
                    PhaseItemExtraIndex::None,
                );
                functions
                    .get_mut(item.draw_function())
                    .unwrap()
                    .draw(world, &mut pass, view, &item)
                    .unwrap();
            }
        }
    });
    queue.submit(commands);
    let gpu = world.resource::<ActorGpu>();
    let drawn = gpu.drawn_spans.lock().unwrap().clone();
    let spans = gpu
        .spans
        .iter()
        .copied()
        .filter(|span| drawn.contains(span))
        .collect::<Vec<_>>();
    assert_eq!(
        spans.len(),
        drawn.len(),
        "each prepared span draws at most once"
    );
    assert_eq!(
        gpu.executed_instances
            .load(std::sync::atomic::Ordering::Relaxed),
        spans.iter().map(|span| span.count).sum::<u32>()
    );
    if !spans.is_empty() && spans == gpu.spans {
        assert_eq!(gpu.frame_generation, generation);
    }
    world.resource_mut::<ExecutedSpans>().0 = spans;
}

#[derive(Resource)]
struct LeavePipelineQueued;

#[test]
fn a_bound_page_waits_for_its_pipeline_before_reporting_a_pose() {
    let mut app = fixture();
    let frame = publication(1, &[20], 1);
    app.sub_app_mut(RenderApp)
        .world_mut()
        .insert_resource(LeavePipelineQueued);
    assert!(draw_frame(&mut app, &frame).is_empty());
    let world = app.sub_app_mut(RenderApp).world_mut();
    let gpu = world.resource::<ActorGpu>();
    assert!(gpu.artwork_current && gpu.bind_groups(1).is_some());
    assert!(!world.resource::<render_scene::ActorDrawOutcome>().draws(1));

    world.remove_resource::<LeavePipelineQueued>();
    assert_eq!(draw_frame(&mut app, &frame).len(), 1);
    assert!(
        app.world()
            .resource::<render_scene::ActorDrawOutcome>()
            .draws(1)
    );
}

/// Records every checked boundary so a fault cannot silently miss its intended consumer.
fn fail_at(label: &'static str, occurrence: usize) -> (impl Drop, Rc<RefCell<Vec<String>>>) {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&calls);
    let mut matched = 0;
    let hook = gpu_allocation::inject(move |owner, _| {
        observed.borrow_mut().push(owner.to_owned());
        if owner != label {
            return false;
        }
        matched += 1;
        matched >= occurrence
    });
    (hook, calls)
}

#[test]
fn gpu_fault_matrix_pages_retain_compatible_artwork_and_recover_draws() {
    for label in [
        "immutable actor page",
        "actor page upload",
        "actor page view",
    ] {
        for (first, layers, occurrence) in
            [(true, 1, 1), (false, 1, 1), (false, 2, 1), (false, 2, 2)]
        {
            let mut app = fixture();
            let control = publication(1, &[20, 40], 1);
            assert_eq!(draw_frame(&mut app, &control).len(), 2);
            let world = app.sub_app_mut(RenderApp).world_mut();
            let previous = world
                .resource::<ActorGpu>()
                .artwork
                .pages
                .iter()
                .flatten()
                .map(|page| page.view.id())
                .collect::<Vec<_>>();
            if first {
                let mut artwork = GpuArtwork::default();
                assert!(artwork.prepare(
                    &render_model::ActorArtworkPages::default(),
                    world.resource::<RenderDevice>(),
                    world.resource::<RenderQueue>(),
                ));
                world.resource_mut::<ActorGpu>().artwork = artwork;
            }
            let compatible = !first && layers == 1;
            let markers: &[u8] = if compatible || occurrence == 2 {
                &[60, 80]
            } else {
                &[60]
            };
            let next = publication(2, markers, layers);
            let (fault, calls) = fail_at(label, occurrence);
            let attempts = if compatible || label == "immutable actor page" {
                1
            } else {
                let page = &next.artwork.pages[0];
                page.width.max(page.height).ilog2() + 1
            };
            for attempt in 0..attempts {
                let previous_calls = calls.borrow().len();
                let drawn = draw_frame(&mut app, &next);
                assert!(
                    calls.borrow()[previous_calls..]
                        .iter()
                        .any(|owner| owner == label),
                    "{label}: each reduced size must reach the failing boundary"
                );
                let expected = if compatible {
                    vec![1, 2]
                } else if attempt + 1 < attempts {
                    // Pending uploads can draw earlier completed pages.
                    (1..occurrence as u16).collect()
                } else {
                    // A failed publication suppresses generic draws but retains completed pages.
                    Vec::new()
                };
                assert_eq!(
                    drawn.iter().map(|span| span.page).collect::<Vec<_>>(),
                    expected,
                    "{label}: pending pages draw only completed artwork; failed demand draws nothing"
                );
                for index in 0..occurrence - 1 {
                    assert!(
                        app.sub_app(RenderApp)
                            .world()
                            .resource::<ActorGpu>()
                            .artwork
                            .page(index)
                            .is_some(),
                        "{label}: a later failure retains earlier completed pages"
                    );
                }
                if compatible {
                    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
                    assert_eq!(
                        gpu.artwork
                            .pages
                            .iter()
                            .flatten()
                            .map(|page| page.view.id())
                            .collect::<Vec<_>>(),
                        previous
                    );
                }
            }
            assert!(
                calls
                    .borrow()
                    .iter()
                    .filter(|owner| owner.as_str() == label)
                    .count()
                    >= occurrence
            );
            if label == "immutable actor page" {
                let page = &next.artwork.pages[0];
                let expected = if compatible {
                    next.artwork.pages.len()
                } else {
                    occurrence + page.width.max(page.height).ilog2() as usize
                };
                assert_eq!(
                    calls
                        .borrow()
                        .iter()
                        .filter(|owner| owner.as_str() == label)
                        .count(),
                    expected,
                    "texture creation exhausts every size synchronously"
                );
            }
            if label == "immutable actor page" && occurrence == 1 {
                assert!(
                    !calls
                        .borrow()
                        .iter()
                        .any(|owner| owner == "actor page upload"),
                    "failed textures must never receive uploads"
                );
            }
            let attempts = calls.borrow().len();
            if !first {
                // Replacing incompatible artwork releases pages; completed work permits a retry.
                app.sub_app(RenderApp)
                    .world()
                    .resource::<RenderDevice>()
                    .poll(wgpu::PollType::wait_indefinitely())
                    .unwrap();
            }
            let _ = draw_frame(&mut app, &next);
            if !first {
                assert!(
                    calls.borrow().len() > attempts,
                    "demanded artwork retries after a fallback or released pages retire"
                );
            } else {
                assert_eq!(
                    calls.borrow().len(),
                    attempts,
                    "a failed first publication must back off without released pages"
                );
            }
            drop(fault);
            let recovered = publication(3, &[100, 120], layers);
            let drawn = draw_frame(&mut app, &recovered);
            assert_eq!(
                drawn
                    .iter()
                    .map(|span| (span.page, span.count))
                    .collect::<Vec<_>>(),
                [(1, 1), (2, 1)]
            );
            let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
            assert_eq!(
                gpu.artwork.pages[0]
                    .as_ref()
                    .unwrap()
                    .view
                    .texture()
                    .depth_or_array_layers(),
                layers
            );
            assert_ne!(gpu.artwork.page(0).unwrap().view.id(), previous[0]);
        }
    }
}

#[test]
fn demanded_artwork_burst_draws_complete_appearances_in_its_first_frame() {
    let mut app = fixture();
    let mut frame = publication(1, &[20, 40, 60, 80, 100], 1);
    let entries = Arc::make_mut(&mut frame.rig.manifest);
    entries[4].identity = entries[0].identity;
    entries[4].identity.layer = render_model::ACTOR_LAYER_BODY + 1;
    let first = draw_frame(&mut app, &frame);
    assert_eq!(
        first.iter().map(|span| span.page).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
}

#[test]
fn one_cold_artwork_page_retains_existing_page_bindings() {
    let mut app = fixture();
    let control = publication(1, &[20], 1);
    assert_eq!(draw_frame(&mut app, &control).len(), 1);
    let previous = app
        .sub_app(RenderApp)
        .world()
        .resource::<ActorGpu>()
        .artwork
        .page(0)
        .unwrap()
        .bind_group
        .as_ref()
        .unwrap()
        .id();
    let mut next = publication(2, &[20, 40], 1);
    next.rig.geometry_revision = control.rig.geometry_revision;
    Arc::make_mut(&mut Arc::make_mut(&mut next.artwork).pages)[0] =
        control.artwork.pages[0].clone();
    assert_eq!(draw_frame(&mut app, &next).len(), 2);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(
        gpu.artwork
            .page(0)
            .unwrap()
            .bind_group
            .as_ref()
            .unwrap()
            .id(),
        previous
    );
}

/// A new mesh rebinds only the buffers it replaced and leaves resident bones in place.
#[test]
fn appended_meshes_retain_page_bindings_and_bone_slots() {
    let mut app = fixture();
    let first = publication(1, &[20, 40], 1);
    assert_eq!(draw_frame(&mut app, &first).len(), 2);
    let bindings = |app: &App| {
        let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
        let pages = [1, 2].map(|page| gpu.bind_groups(page).unwrap().1.id());
        let player = gpu.bind_groups(0).unwrap().1.id();
        (gpu.bind_group.as_ref().unwrap().id(), pages, player)
    };
    let (frame_group, pages, player) = bindings(&app);

    // Only the second actor stays, so refilling the bone arena would move it to the front.
    let mut next = first.clone();
    next.rig.frame_generation = 2;
    next.rig.geometry_revision = 2;
    next.rig.instances = Arc::from([first.rig.instances[1]]);
    let mut entry = first.rig.manifest[1].clone();
    entry.instance_index = 0;
    next.rig.manifest = Arc::from([entry]);
    next.instance_pages = Arc::from([2]);
    let mesh = |count| -> Arc<[render_model::ActorRigVertex]> {
        vec![render_model::ActorRigVertex::default(); count].into()
    };
    next.rig.geometry_vertices = first.rig.geometry_vertices.with_segment(mesh(60));
    next.rig.geometry_spans = vec![first.rig.geometry_spans[0]; 8].into();
    assert_eq!(draw_frame(&mut app, &next).len(), 1);
    let (grown, grown_pages, grown_player) = bindings(&app);
    assert_ne!(grown, frame_group, "replaced buffers must be rebound");
    assert_eq!((grown_pages, grown_player), (pages, player));
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.manifest[0].current_bone_base, 1);

    // Within the buffers' headroom an append rebinds nothing.
    next.rig.frame_generation = 3;
    next.rig.geometry_revision = 3;
    next.rig.geometry_vertices = next.rig.geometry_vertices.with_segment(mesh(3));
    next.rig.geometry_spans = vec![first.rig.geometry_spans[0]; 9].into();
    assert_eq!(draw_frame(&mut app, &next).len(), 1);
    assert_eq!(bindings(&app), (grown, pages, player));
}

/// Repacking one artwork page rebinds that page alone and leaves resident bones in place.
#[test]
fn a_repacked_page_rebinds_only_itself_and_keeps_bone_slots() {
    let mut app = fixture();
    let first = publication(1, &[20, 40], 1);
    assert_eq!(draw_frame(&mut app, &first).len(), 2);
    let bindings = |app: &App| {
        let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
        let [repacked, kept, player] = [1, 2, 0].map(|page| gpu.bind_groups(page).unwrap().1.id());
        let frame = gpu.bind_group.as_ref().unwrap().id();
        (repacked, (kept, player, frame))
    };
    let (old, retained) = bindings(&app);

    // Only the second actor stays, so refilling the bone arena would move it to the front.
    let mut next = first.clone();
    next.rig.frame_generation = 2;
    next.rig.instances = Arc::from([first.rig.instances[1]]);
    let mut entry = first.rig.manifest[1].clone();
    entry.instance_index = 0;
    next.rig.manifest = Arc::from([entry]);
    next.instance_pages = Arc::from([1]);
    let artwork = Arc::make_mut(&mut next.artwork);
    artwork.identity = [2; 32];
    artwork.entity_identity = [2; 32];
    Arc::make_mut(&mut artwork.pages)[0] = publication(2, &[90], 1).artwork.pages[0].clone();
    assert_eq!(draw_frame(&mut app, &next).len(), 1);
    let (new, kept) = bindings(&app);
    assert_ne!(new, old, "the repacked page binds its new pixels");
    assert_eq!(kept, retained);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.manifest[0].current_bone_base, 1);
}

#[test]
fn retained_clock_draws_the_same_spans_and_restores_direct_pack_fractions() {
    let mut app = fixture();
    let mut frame = publication(1, &[20, 30], 1);
    let spans = draw_frame(&mut app, &frame);
    assert_eq!(spans.len(), 2);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    let instances = gpu.instances.clone();
    let manifest = gpu.manifest.clone();
    for tick in [0.25, 0.625] {
        frame.retained_clock = Some(tick);
        for instance in Arc::make_mut(&mut frame.rig.instances) {
            instance.partial_tick = tick;
        }
        assert_eq!(draw_frame(&mut app, &frame), spans);
        let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
        assert_eq!(gpu.retained_clock, Some(tick));
        assert!(gpu.instance_writes.is_empty());
        assert!(Arc::ptr_eq(&gpu.instances, &instances));
        assert!(Arc::ptr_eq(&gpu.manifest, &manifest));
    }
    app.sub_app_mut(RenderApp)
        .insert_resource(crate::actor::gpu::ArtworkRawViews(true));
    assert_eq!(draw_frame(&mut app, &frame), spans);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.retained_clock, None);
    assert!(
        gpu.instances
            .iter()
            .all(|instance| instance.partial_tick == 0.625)
    );
}

#[test]
fn clock_only_frames_retain_instance_storage_until_pack_skinning_needs_the_words() {
    let mut app = fixture();
    let mut frame = publication(1, &[20, 30], 1);
    assert_eq!(draw_frame(&mut app, &frame).len(), 2);
    let binding = app
        .sub_app(RenderApp)
        .world()
        .resource::<ActorGpu>()
        .bind_group
        .as_ref()
        .unwrap()
        .id();
    frame.rig.frame_generation += 1;
    for instance in Arc::make_mut(&mut frame.rig.instances) {
        instance.partial_tick = 0.625;
    }
    assert_eq!(draw_frame(&mut app, &frame).len(), 2);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.shared_tick, Some(0.625));
    assert!(gpu.instance_writes.is_empty());
    assert_eq!(gpu.bind_group.as_ref().unwrap().id(), binding);
    frame.rig.frame_generation += 1;
    Arc::make_mut(&mut frame.rig.instances)[1].tint ^= 1;
    draw_frame(&mut app, &frame);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(
        gpu.instance_writes.as_slice(),
        std::slice::from_ref(&(1..2))
    );
    app.sub_app_mut(RenderApp)
        .insert_resource(crate::actor::gpu::ArtworkRawViews(true));
    draw_frame(&mut app, &frame);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.shared_tick, None);
    assert_eq!(
        gpu.instance_writes.as_slice(),
        std::slice::from_ref(&(0..2))
    );
}

#[test]
fn a_local_clock_keeps_its_fraction_until_pack_skinning_restores_direct_bases() {
    let mut app = fixture();
    let mut frame = publication(1, &[20, 30, 40], 1);
    for (instance, tick) in Arc::make_mut(&mut frame.rig.instances)
        .iter_mut()
        .zip([0.125, 0.25, 0.25])
    {
        instance.partial_tick = tick;
    }
    assert_eq!(draw_frame(&mut app, &frame).len(), 3);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.shared_tick, Some(0.25));
    assert_eq!(gpu.mixed_instances[0].previous_bone_base, u32::MAX);
    assert_eq!(gpu.mixed_instances[0].partial_tick, 0.125);
    frame.rig.frame_generation += 1;
    for instance in &mut Arc::make_mut(&mut frame.rig.instances)[1..] {
        instance.partial_tick = 0.75;
    }
    assert_eq!(draw_frame(&mut app, &frame).len(), 3);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.shared_tick, Some(0.75));
    assert!(gpu.instance_writes.is_empty());
    app.sub_app_mut(RenderApp)
        .insert_resource(crate::actor::gpu::ArtworkRawViews(true));
    draw_frame(&mut app, &frame);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.shared_tick, None);
    assert_eq!(
        gpu.instance_writes.as_slice(),
        std::slice::from_ref(&(0..3))
    );
    assert_eq!(
        gpu.instances[0].previous_bone_base,
        gpu.instances[0].current_bone_base
    );
}

#[test]
fn gpu_fault_matrix_buffers_skip_partial_publications_and_recover_draws() {
    for label in [
        "shared actor rig vertices",
        "actor rig transfer",
        "shared actor rig geometry spans",
        "actor instance and bone upload",
        "actor bindings",
    ] {
        for first in [true, false] {
            let mut app = fixture();
            let control = publication(1, &[20], 1);
            assert_eq!(draw_frame(&mut app, &control).len(), 1);
            if first {
                let world = app.sub_app_mut(RenderApp).world_mut();
                let gpu = create_actor_gpu(
                    world.resource::<RenderDevice>(),
                    world.resource::<RenderQueue>(),
                )
                .unwrap();
                world.insert_resource(gpu);
            }
            let mut next = publication(2, &[60], 1);
            Arc::make_mut(&mut next.rig.instances)[0].tint ^= 1;
            let previous = app
                .sub_app(RenderApp)
                .world()
                .resource::<ActorGpu>()
                .geometry_vertices
                .buffer()
                .map(|buffer| buffer.id());
            // Force replacement growth rather than rewriting the retained geometry allocation.
            next.rig.geometry_vertices = render_model::ActorRigVertexSegments::from_vertices(
                vec![render_model::ActorRigVertex::default(); 64],
            );
            next.rig.geometry_spans = vec![next.rig.geometry_spans[0]; 2].into();
            let (fault, calls) = fail_at(label, 1);
            assert!(draw_frame(&mut app, &next).is_empty(), "{label}");
            assert!(calls.borrow().iter().any(|owner| owner == label), "{label}");
            if label == "shared actor rig vertices" {
                assert!(
                    !calls
                        .borrow()
                        .iter()
                        .any(|owner| owner == "actor rig transfer")
                );
                assert_eq!(
                    app.sub_app(RenderApp)
                        .world()
                        .resource::<ActorGpu>()
                        .geometry_vertices
                        .buffer()
                        .map(|buffer| buffer.id()),
                    previous,
                    "a failed replacement keeps the previous buffer"
                );
            }
            if label == "shared actor rig geometry spans" {
                assert_ne!(
                    app.sub_app(RenderApp)
                        .world()
                        .resource::<ActorGpu>()
                        .geometry_vertices
                        .buffer()
                        .map(|buffer| buffer.id()),
                    previous,
                    "the first buffer replacement succeeded before the second failed"
                );
            }
            drop(fault);
            let recovered = publication(3, &[100], 1);
            assert_eq!(draw_frame(&mut app, &recovered).len(), 1, "{label}");
            assert_eq!(app.sub_app(RenderApp).world().resource::<Frames>().0, 3);
        }
    }
}

#[test]
fn frame_clock_preserves_the_blended_draw_in_a_cpu_sampled_majority() {
    let mut app = fixture();
    let mut frame = publication(1, &[20, 30, 40], 1);
    frame.frame_partial_tick = Some(0.25);
    let mut previous = frame.rig.previous_bones.to_vec();
    previous.push([[1.0; 4]; 3]);
    frame.rig.previous_bones = previous.into();
    frame.rig.current_bones = vec![[[0.0; 4]; 3]; 2].into();
    Arc::make_mut(&mut frame.rig.instances)[1].previous_bone_base = 1;
    Arc::make_mut(&mut frame.rig.manifest)[1].previous_bone_base = 1;
    for (draw, tick) in Arc::make_mut(&mut frame.rig.instances)
        .iter_mut()
        .zip([1.0, 0.25, 1.0])
    {
        draw.partial_tick = tick;
    }
    assert_eq!(draw_frame(&mut app, &frame).len(), 3);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.shared_tick, Some(0.25));
    assert_eq!(gpu.mixed_instances[0].previous_bone_base, u32::MAX);
    assert_eq!(gpu.mixed_instances[2].previous_bone_base, u32::MAX);
    assert_eq!(
        gpu.mixed_instances[1].previous_bone_base,
        gpu.manifest[1].previous_bone_base
    );
}

#[test]
fn fast_replay_keeps_draw_plan_and_buffers_and_restores_the_extracted_clock() {
    for cpu_sampled in [false, true] {
        check_replay_placement(cpu_sampled);
    }
}

/// Exercise the same trajectory with clock-blended bones and fixed CPU samples.
fn check_replay_placement(cpu_sampled: bool) {
    use bevy::render::pipelined_rendering::FastRenderFrame;
    let mut app = fixture();
    let mut frame = publication(1, &[20, 30], 1);
    frame.frame_partial_tick = Some(0.25);
    for draw in Arc::make_mut(&mut frame.rig.instances) {
        draw.partial_tick = if cpu_sampled { 1.0 } else { 0.25 };
    }
    let mut rows = frame.rig.instances[0].world_from_actor;
    rows[0][3] = 2.0;
    let base = render_scene::actor::PlacementBasis {
        rows,
        remainder: [0.00001, 0.0, 0.0],
        motion: [0.5, 0.0, 0.0, 0.25, 0.0],
    };
    frame.placement_bases = Some(Arc::new(std::collections::HashMap::from([(
        frame.rig.manifest[0].identity,
        base,
    )])));
    Arc::make_mut(&mut frame.rig.instances)[0].world_from_actor[0][3] = 2.125;
    app.sub_app_mut(RenderApp)
        .insert_resource(FastRenderFrame(false))
        .insert_resource(render_scene::FastReplayPatch {
            camera_translation: Vec3::ZERO,
            camera_rotation: bevy::math::Quat::IDENTITY,
            camera_remainder: Vec3::ZERO,
            partial_tick: 0.75,
            frame_nanos: 1,
        });
    let spans = draw_frame(&mut app, &frame);
    assert_eq!(spans.len(), 2);
    let buffers = |gpu: &ActorGpu| {
        [
            gpu.instance_buffer.id(),
            gpu.previous_bone_buffer.id(),
            gpu.current_bone_buffer.id(),
            gpu.clock_buffer.id(),
        ]
    };
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.retained_clock, None);
    assert_eq!(gpu.shared_tick, Some(0.25));
    assert!(gpu.clock_compatible);
    assert_eq!(gpu.instances[0].world_from_actor, base.rows);
    assert_eq!(gpu.instances[0].position_remainder, base.remainder);
    assert_eq!(gpu.instances[0].placement_motion, base.motion);
    if cpu_sampled {
        assert_eq!(gpu.mixed_instances[0].previous_bone_base, u32::MAX);
        assert_eq!(gpu.mixed_instances[0].placement_motion, base.motion);
    }
    assert_eq!(gpu.instances[1].placement_motion, [0.0; 5]);
    let ids = buffers(gpu);
    let manifest = gpu.manifest.clone();
    let instances = gpu.instances.clone();
    app.sub_app_mut(RenderApp)
        .insert_resource(FastRenderFrame(true));
    assert_eq!(draw_frame(&mut app, &frame), spans);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.retained_clock, Some(0.75));
    assert_eq!(buffers(gpu), ids);
    assert!(gpu.instance_writes.is_empty());
    assert!(Arc::ptr_eq(&manifest, &gpu.manifest));
    assert!(Arc::ptr_eq(&instances, &gpu.instances));
    app.sub_app_mut(RenderApp)
        .insert_resource(FastRenderFrame(false));
    assert_eq!(draw_frame(&mut app, &frame), spans);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.retained_clock, None);
    assert_eq!(gpu.shared_tick, Some(0.25));
    assert!(Arc::ptr_eq(&instances, &gpu.instances));

    app.sub_app_mut(RenderApp)
        .insert_resource(FastRenderFrame(true));
    assert_eq!(draw_frame(&mut app, &frame), spans);
    app.sub_app_mut(RenderApp)
        .insert_resource(FastRenderFrame(false));
    frame.rig.frame_generation += 1;
    frame.frame_partial_tick = Some(0.875);
    for draw in Arc::make_mut(&mut frame.rig.instances) {
        draw.partial_tick = if cpu_sampled { 1.0 } else { 0.875 };
    }
    Arc::make_mut(&mut frame.rig.instances)[0].world_from_actor[0][3] = 2.4375;
    assert_eq!(draw_frame(&mut app, &frame), spans);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.retained_clock, None);
    assert_eq!(gpu.shared_tick, Some(0.875));
    assert!(gpu.instance_writes.is_empty());
    assert_eq!(gpu.instances[0].world_from_actor, base.rows);
    assert_eq!(gpu.instances[0].placement_motion, base.motion);

    app.sub_app_mut(RenderApp)
        .insert_resource(crate::actor::gpu::ArtworkRawViews(true));
    assert_eq!(draw_frame(&mut app, &frame), spans);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert!(!gpu.clock_compatible);
    assert_eq!(gpu.instances[0].world_from_actor[0][3], 2.4375);
    app.sub_app_mut(RenderApp)
        .insert_resource(crate::actor::gpu::ArtworkRawViews(false));
    assert_eq!(draw_frame(&mut app, &frame), spans);
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.shared_tick, Some(0.875));
    assert_eq!(gpu.instances[0].world_from_actor, base.rows);
    assert_eq!(gpu.instances[0].placement_motion, base.motion);
}
