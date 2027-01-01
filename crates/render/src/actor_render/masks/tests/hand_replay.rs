use super::*;
use render_api::render_state::BlendFactor;

/// The fixture's view, given scene depth and one retained mask.
fn retain(app: &mut App, mask: &mod_render::masks::Mask) -> Entity {
    let world = app.sub_app_mut(RenderApp).world_mut();
    let view = world
        .query_filtered::<Entity, bevy::prelude::With<ExtractedView>>()
        .single(world)
        .unwrap();
    let depth = test_depth(world.resource::<RenderDevice>(), 64, 1);
    world.entity_mut(view).insert(depth);
    world.init_resource::<render_scene::ModRenderScene>();
    world.resource_mut::<render_scene::ModRenderScene>().masks = vec![mask.clone()].into();
    view
}

#[test]
fn a_mixed_mask_keeps_its_hand_while_actors_cannot_draw() {
    let mut app = fixture();
    let mut frame = publication(1, &[20], 1);
    let mut mask = coverage_of(&frame.rig.manifest[0].identity);
    mask.subjects.hand = true;
    let view = retain(&mut app, &mask);
    draw_frame(&mut app, &frame);
    let state = |app: &App| {
        let world = app.sub_app(RenderApp).world();
        let target = &world.resource::<MaskGpu>().targets[&(view, mask.handle)];
        (
            hand::requested(world, view).is_some() && target.ready,
            !target.actors_pending,
            target.part_ready(true, true),
            target.part_ready(false, false),
        )
    };
    // The actor's mask pipeline is only queued. Without the hand there is nothing to publish.
    assert_eq!(state(&app), (true, false, true, false));

    let mut cache = app
        .sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<PipelineCache>();
    cache.process_queue();
    let waiting: Vec<_> = cache.waiting_pipelines().collect();
    for id in waiting {
        cache.block_on_render_pipeline(CachedRenderPipelineId::new(id));
    }
    draw_frame(&mut app, &frame);
    assert_eq!(state(&app), (true, true, true, true));

    frame.rig.frame_generation += 1;
    // Identical instances need no upload, so advance the blend before injecting the failure.
    std::sync::Arc::make_mut(&mut frame.rig.instances)[0].partial_tick = 0.5;
    let _fault = gpu_allocation::inject(|owner, _| owner == "actor instance and bone upload");
    assert!(draw_frame(&mut app, &frame).is_empty());
    assert_eq!(state(&app), (true, false, true, false));
}

#[test]
fn naming_one_subject_readies_every_selection_together() {
    use crate::hand_rig_render::{HandRigGpu, init_gpu};
    use crate::pipeline_warmup::{PrewarmPipelines, WarmView};
    use bevy::ecs::system::RunSystemOnce;
    let mut app = fixture();
    let mut frame = publication(1, &[20, 30], 1);
    let glow = crate::actor::test_material::TestMaterial {
        blend: true,
        additive: true,
        ..Default::default()
    };
    frame.rig.rasters = std::sync::Arc::from([
        assets::entity::material::UNAUTHORED_RENDER_STATE,
        glow.raster(),
    ]);
    let instances = std::sync::Arc::make_mut(&mut frame.rig.instances);
    instances[1].material = glow.word(assets::EntityRenderMaterial::Default);
    instances[1].raster = 1;
    let mut mask = coverage_of(&frame.rig.manifest[0].identity);
    let layers = std::sync::Arc::make_mut(&mut frame.rig.manifest);
    for (layer, entry) in (0..).zip(layers) {
        entry.identity.runtime_id = render_model::hand::HAND_LAYER_RUNTIME_ID;
        entry.identity.layer = layer;
    }
    mask.entities.clear();
    let view = retain(&mut app, &mask);
    let world = app.sub_app_mut(RenderApp).world_mut();
    world.init_resource::<render_scene::HandRigScene>();
    world.run_system_once(init_gpu).unwrap();
    crate::hand_rig_render::insert_shader(&mut world.resource_mut::<PipelineCache>());
    let mut rig = Vec::new();
    world.resource_scope(|world, mut gpu: bevy::prelude::Mut<HandRigGpu>| {
        let view = WarmView {
            msaa: Msaa::Off,
            format: render_scene::SCENE_COLOR_FORMAT,
            shader_pack: false,
            output: None,
        };
        gpu.prewarm(world.resource::<PipelineCache>(), view, &mut rig)
            .unwrap();
    });
    let queued = |app: &App| -> Vec<CachedRenderPipelineId> {
        let world = app.sub_app(RenderApp).world();
        let ids = world.resource::<MaskGpu>().hand_pipelines.0.lock().unwrap();
        ids.values().copied().collect()
    };
    draw_frame(&mut app, &frame);
    let world = app.sub_app_mut(RenderApp).world_mut();
    assert_eq!(world.resource::<ActorGpu>().hand_spans.len(), 2);
    world.resource_mut::<PipelineCache>().process_queue();
    draw_frame(&mut app, &frame);
    assert!(queued(&app).is_empty(), "no mask names a subject yet");

    mask.subjects.hand = true;
    retain(&mut app, &mask);
    draw_frame(&mut app, &frame);
    let first = queued(&app);
    assert_eq!(first.len(), 3 * rig.len() + 2 * 2);
    let mut cache = app
        .sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<PipelineCache>();
    for id in &first {
        cache.block_on_render_pipeline(*id);
    }

    mask.subjects = Subjects {
        hand: false,
        item: true,
    };
    retain(&mut app, &mask);
    draw_frame(&mut app, &frame);
    assert_eq!(queued(&app).len(), first.len());
    let world = app.sub_app(RenderApp).world();
    assert!(hand::requested(world, view).is_some());
    let gpu = world.resource::<ActorGpu>();
    let mut capture = hand::Frame::default();
    for span in &gpu.hand_spans {
        let id = world
            .resource::<ActorPipeline>()
            .draw_variant(
                Msaa::Off,
                render_scene::SCENE_COLOR_FORMAT,
                span.material,
                span.raster,
            )
            .unwrap();
        capture.layer(world, gpu, id, span, gpu.bind_groups(span.page).unwrap().1);
    }
    assert_eq!(capture.layers.len(), 2);
    let pipelines = &world.resource::<MaskGpu>().hand_pipelines;
    let cache = world.resource::<PipelineCache>();
    for (hand, item) in [(true, false), (false, true), (true, true)] {
        let subjects = Subjects { hand, item };
        assert!(
            capture.replay(cache, pipelines, subjects).is_some(),
            "{subjects:?} draws in the frame that selects it"
        );
    }
}

/// The hand below a pack layer stays covered exactly as far as the native blend shows it.
#[test]
fn hand_layer_coverage_keeps_what_the_native_blend_shows() {
    use crate::{
        actor_raster,
        gpu_snapshot::{Gpu, RasterState, SNAPSHOT_SIDE},
    };
    let Some(gpu) = Gpu::for_fixture_with_limits(
        "hand layer blending",
        wgpu::Features::empty(),
        wgpu::Limits {
            max_storage_buffers_per_shader_stage: crate::required_vertex_storage_buffers(),
            max_inter_stage_shader_variables: 15,
            ..Default::default()
        },
    ) else {
        return;
    };
    let vertices = actor_raster::cube([16; 3], true, false);
    let mut app = fixture();
    let mut cache = app
        .sub_app_mut(RenderApp)
        .world_mut()
        .resource_mut::<PipelineCache>();
    for (source, destination, brightens) in [
        (BlendFactor::One, BlendFactor::One, true),
        (BlendFactor::SourceAlpha, BlendFactor::One, true),
        (
            BlendFactor::SourceAlpha,
            BlendFactor::OneMinusSourceAlpha,
            false,
        ),
        (BlendFactor::One, BlendFactor::OneMinusSourceAlpha, false),
        (BlendFactor::One, BlendFactor::Zero, false),
        (BlendFactor::DestinationColor, BlendFactor::Zero, false),
        (
            BlendFactor::DestinationColor,
            BlendFactor::SourceColor,
            false,
        ),
    ] {
        let mut material = crate::actor::test_material::TestMaterial {
            blend: true,
            ..Default::default()
        }
        .material(assets::EntityRenderMaterial::Default);
        let color = &mut material
            .render_state
            .as_mut()
            .unwrap()
            .blend
            .as_mut()
            .unwrap()
            .color;
        (color.source, color.destination) = (source, destination);
        let mut native = actor_pipeline_descriptor(actor_bind_group_layout());
        ActorPipelineSpecializer
            .specialize(
                ActorPipelineKey {
                    msaa: Msaa::Off,
                    format: render_scene::SCENE_COLOR_FORMAT,
                    material: material.gpu_word(),
                    raster: material.raster(),
                },
                &mut native,
            )
            .unwrap();
        let native = cache.queue_render_pipeline(native);
        let mut pixel = |selected: Option<bool>, below: f64, shade: u8| {
            let id = selected.map_or(native, |selected| {
                crate::queue_review_support::queued_descriptor(&mut cache, native);
                let pipelines = hand::Pipelines::default();
                pipelines.get(&cache, native, hand::Output::Layer(selected));
                let ids = pipelines.0.lock().unwrap();
                *ids.values().next().unwrap()
            });
            let descriptor = crate::queue_review_support::queued_descriptor(&mut cache, id);
            let fragment = descriptor.fragment.as_ref().unwrap();
            let definitions: Vec<_> = fragment
                .shader_defs
                .iter()
                .filter_map(|definition| match definition {
                    bevy::shader::ShaderDefVal::Bool(name, true) => Some(&**name),
                    _ => None,
                })
                .collect();
            let pixels = actor_raster::raster_material_with_state(
                &gpu,
                &vertices,
                material,
                false,
                [[shade, shade, shade, 160]; 2],
                false,
                false,
                render_model::pack_actor_light(15, 15),
                0,
                0,
                &definitions,
                RasterState {
                    clear_color: wgpu::Color {
                        r: below,
                        g: below,
                        b: below,
                        a: 1.0,
                    },
                    actor_blend: fragment.targets[0].as_ref().unwrap().blend,
                    ..Default::default()
                },
            );
            let middle = (SNAPSHOT_SIDE / 2 * SNAPSHOT_SIDE + SNAPSHOT_SIDE / 2) * 4;
            i32::from(pixels[middle as usize])
        };
        let label = format!("{source:?}, {destination:?}");
        let added = pixel(None, 0.0, 100);
        let shown = 2 * (pixel(None, 0.5, 100) - added);
        let hand = pixel(Some(false), 1.0, 100);
        let item = pixel(Some(true), 0.0, 100);
        let both = pixel(Some(true), 1.0, 100);
        assert!(hand.abs_diff(shown) <= 4, "{label}: {hand} for {shown}");
        assert_eq!(pixel(Some(false), 0.0, 100), 0, "{label}");
        assert!(both >= hand.max(item), "{label}: {both}, {hand}, {item}");
        if brightens {
            assert!(item > 0 && item.abs_diff(added) <= 1, "{label}: {item}");
            assert_eq!(pixel(Some(true), 0.0, 0), 0, "{label}: black adds nothing");
        } else {
            assert!(item >= 159, "{label}: {item}");
        }
    }
}
