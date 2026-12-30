use super::*;
use crate::pipeline_warmup::{PrewarmPipelines, WarmView};
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::Msaa;

#[test]
fn loading_prepares_compositors_without_any_selections() {
    let (mut app, _) = crate::queue_review_support::app();
    app.world_mut().run_system_once(init).unwrap();
    let gpu = app.world().resource::<CompositionGpu>();
    assert!(gpu.blur.is_some());
    for format in crate::scene_target::pipeline_formats(wgpu::Backend::Noop) {
        assert!(gpu.composite.contains_key(&format), "missing {format:?}");
    }
}

#[test]
fn loading_tracks_all_compositor_variants_and_reuses_them_for_other_views() {
    let (mut app, _) = crate::queue_review_support::app();
    let device = app.world().resource::<RenderDevice>().clone();
    app.insert_resource(PipelineCache::new(device, true));
    app.world_mut().run_system_once(init).unwrap();
    app.world_mut()
        .resource_scope(|world, mut gpu: bevy::prelude::Mut<CompositionGpu>| {
            let mut cache = world.resource_mut::<PipelineCache>();
            let view = WarmView {
                msaa: Msaa::Off,
                format: render_scene::SCENE_COLOR_FORMAT,
                shader_pack: false,
                output: None,
            };
            let mut ids = Vec::new();
            gpu.prewarm(&cache, view, &mut ids).unwrap();
            assert!(ids.contains(&gpu.blur.unwrap()));
            assert!(gpu.composite.values().all(|id| ids.contains(id)));
            assert_eq!(ids.len(), gpu.composite.len() + 1);
            assert!(
                ids.iter()
                    .all(|id| cache.get_render_pipeline(*id).is_none())
            );
            cache.process_queue();
            assert!(
                ids.iter()
                    .all(|id| cache.get_render_pipeline(*id).is_some())
            );
            let warmed = cache.pipelines().count();
            let mut next = Vec::new();
            gpu.prewarm(
                &cache,
                WarmView {
                    msaa: Msaa::Sample4,
                    format: render_scene::SCENE_HDR_FORMAT,
                    ..view
                },
                &mut next,
            )
            .unwrap();
            cache.process_queue();
            assert_eq!(next, ids);
            assert_eq!(cache.pipelines().count(), warmed);
        });
}

/// Allocates a sampled scene or coverage texture without uploading fixture data.
fn sampled_view(device: &RenderDevice) -> TextureView {
    device
        .create_texture(&TextureDescriptor {
            label: Some("composition binding fixture"),
            size: Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING,
            texture_binding_view_dimension: None,
            view_formats: &[],
        })
        .create_view(&default())
}

#[test]
fn unchanged_compositor_inputs_reuse_both_bindings_without_allocating() {
    let (app, _) = crate::queue_review_support::app();
    let device = app.world().resource::<RenderDevice>();
    let cache = app.world().resource::<PipelineCache>();
    let sampler = device.create_sampler(&default());
    let sources = [sampled_view(device), sampled_view(device)];
    let masks = [sampled_view(device), sampled_view(device)];
    let mut style = StyleGpu::new(device, None).unwrap();
    style.prepare_bindings(
        device,
        cache,
        &sampler,
        sources.each_ref(),
        masks.each_ref(),
    );
    let warmed = sources
        .each_ref()
        .map(|source| style.binding(source.id()).unwrap().id());
    for _ in 0..4 {
        let (_, allocations) = test_alloc::count(|| {
            style.prepare_bindings(
                device,
                cache,
                &sampler,
                [&sources[1], &sources[0]],
                masks.each_ref(),
            );
            for (source, expected) in sources.iter().zip(warmed) {
                assert_eq!(style.binding(source.id()).unwrap().id(), expected);
            }
        });
        assert_eq!(allocations, 0);
    }
}

#[test]
fn compositor_bindings_replace_only_changed_resources_and_stay_bounded() {
    let (app, _) = crate::queue_review_support::app();
    let device = app.world().resource::<RenderDevice>();
    let cache = app.world().resource::<PipelineCache>();
    let sampler = device.create_sampler(&default());
    let mut sources = [sampled_view(device), sampled_view(device)];
    let mut masks = [sampled_view(device), sampled_view(device)];
    let mut style = StyleGpu::new(device, None).unwrap();
    style.prepare_bindings(
        device,
        cache,
        &sampler,
        sources.each_ref(),
        masks.each_ref(),
    );
    let previous = sources
        .each_ref()
        .map(|source| style.binding(source.id()).unwrap().id());
    let removed = sources[0].id();
    sources[0] = sampled_view(device);
    style.prepare_bindings(
        device,
        cache,
        &sampler,
        sources.each_ref(),
        masks.each_ref(),
    );
    assert!(style.binding(removed).is_none());
    assert_ne!(style.binding(sources[0].id()).unwrap().id(), previous[0]);
    assert_eq!(style.binding(sources[1].id()).unwrap().id(), previous[1]);
    for index in [0, 1, 0, 1] {
        let previous = sources
            .each_ref()
            .map(|source| style.binding(source.id()).unwrap().id());
        masks[index] = sampled_view(device);
        style.prepare_bindings(
            device,
            cache,
            &sampler,
            sources.each_ref(),
            masks.each_ref(),
        );
        assert_eq!(style.bindings.len(), sources.len());
        for (source, old) in sources.iter().zip(previous) {
            assert_ne!(style.binding(source.id()).unwrap().id(), old);
        }
    }
    let mut other_style = StyleGpu::new(device, None).unwrap();
    other_style.prepare_bindings(
        device,
        cache,
        &sampler,
        sources.each_ref(),
        masks.each_ref(),
    );
    for source in &sources {
        assert_ne!(
            style.binding(source.id()).unwrap().id(),
            other_style.binding(source.id()).unwrap().id()
        );
    }
    let replacement_sampler = device.create_sampler(&default());
    let previous = sources
        .each_ref()
        .map(|source| style.binding(source.id()).unwrap().id());
    style.prepare_bindings(
        device,
        cache,
        &replacement_sampler,
        sources.each_ref(),
        masks.each_ref(),
    );
    for (source, old) in sources.iter().zip(previous) {
        assert_ne!(style.binding(source.id()).unwrap().id(), old);
    }
    assert_eq!(style.bindings.len(), sources.len());
}

#[test]
fn style_uniform_storage_shares_the_bundle_ledger() {
    let (app, _) = crate::queue_review_support::app();
    let device = app.world().resource::<RenderDevice>();
    let bytes = mod_render::shader::FRAME_UNIFORM_BYTES as u64;
    let ledger = mod_render::GpuLedger::new(bytes);
    let occupied = ledger.allocate(1, || Some(())).unwrap();
    assert!(StyleGpu::new(device, Some(&ledger)).is_none());
    assert_eq!(ledger.used(), 1);
    drop(occupied);
    let style = StyleGpu::new(device, Some(&ledger)).unwrap();
    assert_eq!(ledger.used(), style.uniform.size());
    drop(style);
    assert_eq!(ledger.used(), 0);
}

/// Composition preparation runs until earlier style state is retired, then stops and leaves
/// nothing behind; the node runs only while the scene has masks.
#[test]
fn composition_idles_once_earlier_styles_are_retired() {
    let (mut app, _) = crate::queue_review_support::app();
    app.world_mut().run_system_once(init).unwrap();
    app.init_resource::<MaskGpu>();
    app.insert_resource(ModRenderScene::default());
    let has_work = |app: &mut bevy::app::App| {
        app.world_mut()
            .run_system_once(has_composition_work)
            .unwrap()
    };
    assert!(!has_work(&mut app));
    assert!(!app.world_mut().run_system_once(has_masks).unwrap());
    let style = StyleGpu::new(app.world().resource::<RenderDevice>(), None).unwrap();
    app.world_mut()
        .resource_mut::<CompositionGpu>()
        .styles
        .insert(
            (
                Entity::PLACEHOLDER,
                DrawingHandle {
                    owner: 1,
                    generation: 1,
                    slot: 1,
                },
            ),
            style,
        );
    assert!(
        has_work(&mut app),
        "the earlier style still has to be retired"
    );
    app.world_mut().run_system_once(prepare).unwrap();
    assert!(app.world().resource::<CompositionGpu>().styles.is_empty());
    assert!(!has_work(&mut app));
    app.world_mut().run_system_once(prepare).unwrap();
    let gpu = app.world().resource::<CompositionGpu>();
    assert!(gpu.styles.is_empty() && gpu.pyramids.is_empty());
}
