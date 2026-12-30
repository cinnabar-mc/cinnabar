use super::*;
use bevy::prelude::Mut;
use std::collections::HashSet;

/// Synchronous compilation makes each cache transition observable without a GPU or timers.
fn actor_warmup_app() -> App {
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    let cache = PipelineCache::new(world.resource::<RenderDevice>().clone(), true);
    world.insert_resource(cache);
    world.init_resource::<ActorPipeline>();
    world.init_resource::<render_scene::ActorPipelineReadiness>();
    app
}

/// A rejected shader leaves no pipeline to draw and no compile for world entry to await.
#[test]
fn terminal_actor_shader_errors_release_world_entry() {
    use crate::pipeline_warmup::PendingPipelines;
    use bevy::ecs::system::RunSystemOnce;

    let mut app = actor_warmup_app();
    let world = app.world_mut();
    world.resource_mut::<PipelineCache>().set_shader(
        ACTOR_SHADER_HANDLE.id(),
        crate::shader_safety::from_wesl("fn actor_vertex() { let x = ; }", "rejected_actor.wesl"),
    );
    let readiness = world
        .resource::<render_scene::ActorPipelineReadiness>()
        .clone();
    world.run_system_once(prepare_actor_pipelines).unwrap();
    assert!(readiness.pending());

    // The synchronous cache compiles once, then retires terminal errors on its next pass.
    world.resource_mut::<PipelineCache>().process_queue();
    world.resource_mut::<PipelineCache>().process_queue();
    let cache = world.resource::<PipelineCache>();
    assert!(cache.waiting_pipelines().next().is_none());
    let pipeline = world.resource::<ActorPipeline>();
    assert!(!pipeline.motion_ids.is_empty());
    assert!(pipeline.motion_ids.values().all(|&id| matches!(
        cache.get_render_pipeline_state(id),
        bevy::render::render_resource::CachedPipelineState::Err(_)
    )));
    world.run_system_once(prepare_actor_pipelines).unwrap();
    assert!(readiness.is_ready());
    assert!(!readiness.pending());

    world
        .resource_mut::<PipelineCache>()
        .remove_shader(ACTOR_SHADER_HANDLE.id());
    world.run_system_once(prepare_actor_pipelines).unwrap();
    assert!(readiness.pending(), "reloading queues fresh work");
}

/// Bevy retries missing shaders, so their materials must stay in the warmup set.
#[test]
fn unloaded_actor_shaders_hold_world_entry_without_falling_back() {
    use bevy::ecs::system::RunSystemOnce;

    let mut app = actor_warmup_app();
    let world = app.world_mut();
    world.run_system_once(prepare_actor_pipelines).unwrap();
    world.resource_mut::<PipelineCache>().process_queue();
    world.run_system_once(prepare_actor_pipelines).unwrap();
    let readiness = world.resource::<render_scene::ActorPipelineReadiness>();
    assert!(!readiness.is_ready());
    assert_eq!(readiness.material_fallbacks(), 0);
}

#[test]
fn multisampled_views_prepare_performance_actor_materials_before_switching() {
    use bevy::ecs::system::RunSystemOnce;

    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.init_resource::<render_scene::ActorPipelineReadiness>();
    world.run_system_once(prepare_actor_pipelines).unwrap();
    let pipeline = world.resource::<ActorPipeline>();
    for (material, raster) in prewarm_materials() {
        assert!(
            pipeline
                .draw_variant(
                    Msaa::Off,
                    render_scene::SCENE_COLOR_FORMAT,
                    material,
                    raster
                )
                .is_some()
        );
        if super::super::motion::eligible(material, &raster) {
            assert!(
                pipeline
                    .motion_variant(ActorPipelineKey {
                        msaa: Msaa::Off,
                        format: render_scene::SCENE_COLOR_FORMAT,
                        material,
                        raster,
                    })
                    .is_some()
            );
        }
    }
    let warmed = (pipeline.draw_variants.len(), pipeline.motion_ids.len());
    for mut msaa in world.query::<&mut Msaa>().iter_mut(world) {
        *msaa = Msaa::Off;
    }
    world.run_system_once(prepare_actor_pipelines).unwrap();
    let pipeline = world.resource::<ActorPipeline>();
    assert_eq!(
        (pipeline.draw_variants.len(), pipeline.motion_ids.len()),
        warmed
    );
}

/// A draw whose pipeline was never requested is skipped, which would leave water in the hull.
#[test]
fn the_boat_water_hole_prepares_the_pipeline_its_closing_draw_uses() {
    let hole = assets::facts::pack::rules()
        .material_state("water_hole")
        .unwrap()
        .definition()
        .render_state();
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
        let cache = world.resource::<PipelineCache>();
        pipeline
            .prewarm(cache, Msaa::Off, render_scene::SCENE_COLOR_FORMAT)
            .unwrap();
        let word = assets::EntityRenderMaterial::Default.word(Some(Default::default()))
            | crate::actor::material::CLOSING_MASK;
        assert!(
            pipeline
                .draw_variant(Msaa::Off, render_scene::SCENE_COLOR_FORMAT, word, hole)
                .is_some()
        );
    });
}

#[test]
fn readiness_polls_each_raster_contract_once_and_observes_reload() {
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
        let cache = world.resource::<PipelineCache>();
        let view = (Msaa::Off, render_scene::SCENE_COLOR_FORMAT);
        assert!(!pipeline.ready_with(view, |_| panic!("unrequested view has no pipelines")));
        pipeline.prewarm(cache, view.0, view.1).unwrap();
        let expected: HashSet<_> = prewarm_materials()
            .flat_map(|(material, raster)| {
                let color = pipeline.draw_variant(view.0, view.1, material, raster);
                let motion = super::super::motion::eligible(material, &raster)
                    .then(|| {
                        pipeline.motion_variant(ActorPipelineKey {
                            msaa: view.0,
                            format: view.1,
                            material,
                            raster,
                        })
                    })
                    .flatten();
                [color, motion].into_iter().flatten()
            })
            .collect();
        let mut probes = HashSet::new();
        let allocated = test_alloc::thread_allocations();
        let mut count = 0;
        assert!(pipeline.ready_with(view, |_| {
            count += 1;
            true
        }));
        assert_eq!(test_alloc::thread_allocations(), allocated);
        assert_eq!(count, expected.len());
        assert!(pipeline.ready_with(view, |id| {
            assert!(probes.insert(id));
            true
        }));
        assert_eq!(probes, expected);
        for missing in expected {
            assert!(!pipeline.ready_with(view, |id| id != missing));
            assert!(pipeline.ready_with(view, |_| true));
        }
        assert!(!pipeline.ready_with((Msaa::Sample4, render_scene::SCENE_COLOR_FORMAT), |_| true));
    });
}

#[test]
fn authored_rasters_skip_motion_pipelines_without_device_support() {
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
        let cache = world.resource::<PipelineCache>();
        pipeline.motion_supported = false;
        let view = (Msaa::Off, render_scene::SCENE_COLOR_FORMAT);
        let (material, raster) = prewarm_materials()
            .find(|(material, raster)| super::super::motion::eligible(*material, raster))
            .expect("a built-in raster is motion eligible");
        pipeline
            .prewarm_rasters(cache, view, [(material, raster)])
            .unwrap();
        let key = ActorPipelineKey {
            msaa: view.0,
            format: view.1,
            material,
            raster,
        };
        assert!(pipeline.motion_variant(key).is_none());
        let color = pipeline
            .draw_variant(view.0, view.1, material, raster)
            .unwrap();
        // Session rasters wait on their colour pipeline alone.
        assert_eq!(pipeline.session_prewarmed[&view], [color]);
    });
}

#[test]
fn prewarming_compiles_one_pipeline_per_native_contract() {
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
        let cache = world.resource::<PipelineCache>();
        for msaa in [Msaa::Off, Msaa::Sample4] {
            let view = (msaa, render_scene::SCENE_COLOR_FORMAT);
            pipeline.prewarm(cache, view.0, view.1).unwrap();
            let keys: Vec<_> = prewarm_materials()
                .map(|(material, raster)| ActorPipelineKey {
                    msaa,
                    format: render_scene::SCENE_COLOR_FORMAT,
                    material,
                    raster,
                })
                .collect();
            let draws: HashSet<_> = keys.iter().map(|key| key.contract()).collect();
            let motion: HashSet<_> = keys
                .iter()
                .filter(|key| super::super::motion::eligible(key.material, &key.raster))
                .map(|key| key.contract())
                .collect();
            let requested = pipeline.prewarmed[&view].len();
            assert!(
                requested <= draws.len() + motion.len(),
                "{requested} pipelines for {} native draw contracts",
                draws.len()
            );
            assert!(draws.len() < keys.len());
            let allocated = test_alloc::thread_allocations();
            pipeline.prewarm(cache, view.0, view.1).unwrap();
            assert_eq!(
                test_alloc::thread_allocations(),
                allocated,
                "a prewarmed view requests nothing again"
            );
        }
    });
}

#[test]
fn glint_worn_and_dyed_native_draws_find_prewarmed_pipelines() {
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
        let cache = world.resource::<PipelineCache>();
        let rules = assets::facts::pack::rules();
        let (_, native) = rules
            .generated_material_states()
            .find(|(_, native)| native.alpha_test && !native.blend)
            .expect("the native table has an alpha-tested material");
        let authored = render_model::ActorMaterial {
            state: Some(assets::EntityRenderMaterialState {
                alpha_test: true,
                ..Default::default()
            }),
            render_state: Some(native.definition().render_state()),
            ..Default::default()
        };
        let legacy = render_model::ActorGlint {
            profile: render_api::CombatVisuals::Legacy112,
            ..Default::default()
        };
        let draws = [
            // An enchanted held or worn layer keeps its material under the glint kind.
            render_model::ActorMaterial {
                kind: assets::EntityRenderMaterial::Glint,
                ..authored
            },
            // A dyed leather layer under the 1.12 profile, plain and enchanted.
            render_model::ActorMaterial {
                color_mask: true,
                glint: legacy,
                ..authored
            }
            .legacy_worn(false),
            render_model::ActorMaterial {
                color_mask: true,
                glint: legacy,
                ..authored
            }
            .legacy_worn(true),
            // A worn layer that names no material.
            render_model::ActorMaterial {
                glint: legacy,
                ..Default::default()
            },
        ];
        for msaa in [Msaa::Off, Msaa::Sample4] {
            pipeline
                .prewarm(cache, msaa, render_scene::SCENE_COLOR_FORMAT)
                .unwrap();
            for draw in draws {
                assert!(
                    pipeline
                        .draw_variant(
                            msaa,
                            render_scene::SCENE_COLOR_FORMAT,
                            draw.gpu_word(),
                            draw.raster()
                        )
                        .is_some(),
                    "{msaa:?} {draw:?}"
                );
            }
        }
    });
}

#[test]
fn a_sessions_dyed_alpha_tested_layer_is_prewarmed_under_msaa() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.init_resource::<render_scene::ActorPipelineReadiness>();
    // An authored raster outside the native table, published the way the session publishes it.
    let raster = render_api::render_state::RenderState {
        cull: render_api::render_state::CullMode::Front,
        ..assets::entity::material::UNAUTHORED_RENDER_STATE
    };
    let authored = render_model::ActorMaterial {
        state: Some(assets::EntityRenderMaterialState {
            alpha_test: true,
            ..Default::default()
        }),
        render_state: Some(raster),
        ..Default::default()
    };
    world.insert_resource(render_scene::ActorRenderFrame {
        authored_rasters: authored.presentation_rasters().collect(),
        ..Default::default()
    });
    for mut msaa in world.query::<&mut Msaa>().iter_mut(world) {
        *msaa = Msaa::Sample4;
    }
    world.run_system_once(prepare_actor_pipelines).unwrap();
    let dyed = render_model::ActorMaterial {
        color_mask: true,
        glint: render_model::ActorGlint {
            profile: render_api::CombatVisuals::Legacy112,
            ..Default::default()
        },
        ..authored
    };
    let format = world
        .query::<&bevy::render::view::ExtractedView>()
        .single(world)
        .unwrap()
        .target_format;
    let pipeline = world.resource::<ActorPipeline>();
    assert!(
        pipeline
            .draw_variant(Msaa::Sample4, format, dyed.gpu_word(), raster)
            .is_some()
    );
}

#[test]
fn unchanged_pack_reloads_request_nothing_and_pack_changes_retire_old_session_pipelines() {
    use bevy::ecs::system::RunSystemOnce;

    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.init_resource::<render_scene::ActorPipelineReadiness>();
    let authored = |blend_src| {
        let mut raster = assets::entity::material::UNAUTHORED_RENDER_STATE;
        raster.blend = Some(render_api::render_state::BlendState {
            color: render_api::render_state::BlendComponent {
                source: blend_src,
                destination: render_api::render_state::BlendFactor::One,
                operation: render_api::render_state::BlendOperation::Add,
            },
            alpha: render_api::render_state::BlendComponent {
                source: blend_src,
                destination: render_api::render_state::BlendFactor::One,
                operation: render_api::render_state::BlendOperation::Add,
            },
        });
        (assets::EntityRenderMaterialState::AUTHORED, raster)
    };
    let publish = |world: &mut World,
                   rasters: Vec<(u32, render_api::render_state::RenderState)>| {
        world.insert_resource(render_scene::ActorRenderFrame {
            authored_rasters: std::sync::Arc::from(rasters),
            ..Default::default()
        });
        world.run_system_once(prepare_actor_pipelines).unwrap();
    };
    let first = vec![authored(
        render_api::render_state::BlendFactor::DestinationColor,
    )];
    publish(world, first.clone());
    let requested = |world: &World| {
        let pipeline = world.resource::<ActorPipeline>();
        (
            pipeline.draw_variants.len(),
            pipeline.motion_ids.len(),
            world.resource::<PipelineCache>().pipelines().count(),
        )
    };
    let session = |world: &World| {
        world
            .resource::<ActorPipeline>()
            .session_prewarmed
            .values()
            .flatten()
            .copied()
            .collect::<HashSet<_>>()
    };
    let loaded = requested(world);
    let first_session = session(world);
    assert!(!first_session.is_empty());
    // A reload publishes equal contents in a new allocation.
    publish(world, first.clone());
    assert_eq!(
        requested(world),
        loaded,
        "an unchanged reload creates no pipelines"
    );
    assert_eq!(session(world), first_session);
    publish(
        world,
        vec![authored(
            render_api::render_state::BlendFactor::OneMinusDestinationColor,
        )],
    );
    let second_session = session(world);
    assert!(!second_session.is_empty());
    assert!(
        first_session.is_disjoint(&second_session),
        "the previous pack's pipelines no longer gate readiness"
    );
    // Returning to the first pack reuses its cached pipelines.
    let changed = requested(world);
    publish(world, first);
    assert_eq!(requested(world), changed);
    assert_eq!(session(world), first_session);
}

#[test]
fn one_changed_material_requests_exactly_its_own_pipeline() {
    use bevy::ecs::system::RunSystemOnce;
    use render_api::render_state::{BlendComponent, BlendFactor, BlendOperation, BlendState};

    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.init_resource::<render_scene::ActorPipelineReadiness>();
    let blended = |source| {
        let component = BlendComponent {
            source,
            destination: BlendFactor::OneMinusSourceAlpha,
            operation: BlendOperation::Add,
        };
        let mut raster = assets::entity::material::UNAUTHORED_RENDER_STATE;
        raster.blend = Some(BlendState {
            color: component,
            alpha: component,
        });
        (assets::EntityRenderMaterialState::AUTHORED, raster)
    };
    let publish = |world: &mut World,
                   rasters: Vec<(u32, render_api::render_state::RenderState)>| {
        world.insert_resource(render_scene::ActorRenderFrame {
            authored_rasters: std::sync::Arc::from(rasters),
            ..Default::default()
        });
        world.run_system_once(prepare_actor_pipelines).unwrap();
        let pipeline = world.resource::<ActorPipeline>();
        (
            pipeline.draw_variants.len(),
            world.resource::<PipelineCache>().pipelines().count(),
        )
    };
    let kept = blended(BlendFactor::DestinationAlpha);
    // The cost of one new contract, across every sample mode the view prepares.
    let alone = publish(world, vec![kept]);
    let added = publish(
        world,
        vec![kept, blended(BlendFactor::OneMinusDestinationAlpha)],
    );
    let one = (added.0 - alone.0, added.1 - alone.1);
    assert!(one.0 > 0);
    let changed = publish(world, vec![kept, blended(BlendFactor::DestinationColor)]);
    assert_eq!(
        (changed.0 - added.0, changed.1 - added.1),
        one,
        "changing one material requests only that material's pipelines, once"
    );
    let again = publish(world, vec![kept, blended(BlendFactor::DestinationColor)]);
    assert_eq!(again, changed, "republishing it requests nothing");
}

#[test]
fn back_to_back_packs_leave_only_the_latest_session_gating_readiness() {
    use bevy::ecs::system::RunSystemOnce;
    use render_api::render_state::{BlendComponent, BlendFactor, BlendOperation, BlendState};

    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.init_resource::<render_scene::ActorPipelineReadiness>();
    let session = |world: &mut World, source| {
        let component = BlendComponent {
            source,
            destination: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let mut raster = assets::entity::material::UNAUTHORED_RENDER_STATE;
        raster.blend = Some(BlendState {
            color: component,
            alpha: component,
        });
        world.insert_resource(render_scene::ActorRenderFrame {
            authored_rasters: std::sync::Arc::from([(
                assets::EntityRenderMaterialState::AUTHORED,
                raster,
            )]),
            ..Default::default()
        });
        world.run_system_once(prepare_actor_pipelines).unwrap();
        world
            .resource::<ActorPipeline>()
            .session_prewarmed
            .values()
            .flatten()
            .copied()
            .collect::<HashSet<_>>()
    };
    let generations = [
        BlendFactor::DestinationColor,
        BlendFactor::OneMinusDestinationColor,
        BlendFactor::DestinationAlpha,
        BlendFactor::OneMinusDestinationAlpha,
    ]
    .map(|source| session(world, source));
    let latest = generations.last().unwrap();
    for earlier in &generations[..generations.len() - 1] {
        assert!(
            earlier.is_disjoint(latest),
            "an earlier pack still gates readiness"
        );
    }
    let pipeline = world.resource::<ActorPipeline>();
    assert_eq!(
        pipeline.session_prewarmed.values().flatten().count(),
        latest.len(),
        "nothing accumulates across generations"
    );
}

#[test]
fn repeated_instance_requests_distinguish_raster_tables_and_view_targets() {
    let mut app = actor_warmup_app();
    let world = app.world_mut();
    let instance = ActorGpuInstance {
        material: assets::EntityRenderMaterialState::AUTHORED,
        ..Default::default()
    };
    let other = ActorGpuInstance {
        raster: 1,
        ..instance
    };
    let first = assets::entity::material::UNAUTHORED_RENDER_STATE;
    let second = render_api::render_state::RenderState {
        cull: render_api::render_state::CullMode::Front,
        ..first
    };
    let mut rig = render_model::ActorRigRenderFrame {
        instances: std::sync::Arc::from([instance, other, instance, other]),
        rasters: std::sync::Arc::from([first, second]),
        ..Default::default()
    };
    world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
        let cache = world.resource::<PipelineCache>();
        for view in [
            (Msaa::Off, render_scene::SCENE_COLOR_FORMAT),
            (Msaa::Sample4, render_scene::SCENE_COLOR_FORMAT),
            (Msaa::Sample4, render_scene::SCENE_HDR_FORMAT),
        ] {
            pipeline.prewarm_frame(cache, view, &rig).unwrap();
            for raster in [first, second] {
                assert!(
                    pipeline
                        .draw_variant(view.0, view.1, instance.material, raster)
                        .is_some()
                );
            }
            let changed = render_api::render_state::RenderState {
                write_color: !first.write_color,
                ..first
            };
            std::sync::Arc::make_mut(&mut rig.rasters)[0] = changed;
            pipeline.prewarm_frame(cache, view, &rig).unwrap();
            assert!(
                pipeline
                    .frame_requests
                    .contains(&(view, instance.material, changed))
            );
            std::sync::Arc::make_mut(&mut rig.rasters)[0] = first;
        }
    });
}

#[test]
fn authored_session_rasters_keep_native_pipelines_when_msaa_changes() {
    use bevy::ecs::system::RunSystemOnce;

    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.init_resource::<render_scene::ActorPipelineReadiness>();
    let authored = render_model::ActorMaterial {
        state: Some(assets::EntityRenderMaterialState::default()),
        render_state: Some(render_api::render_state::RenderState::default()),
        ..Default::default()
    };
    world.insert_resource(render_scene::ActorRenderFrame {
        authored_rasters: authored.presentation_rasters().collect(),
        ..Default::default()
    });
    for msaa in [Msaa::Off, Msaa::Sample4] {
        for mut samples in world.query::<&mut Msaa>().iter_mut(world) {
            *samples = msaa;
        }
        world.run_system_once(prepare_actor_pipelines).unwrap();
        let format = world
            .query::<&bevy::render::view::ExtractedView>()
            .single(world)
            .unwrap()
            .target_format;
        let pipeline = world.resource::<ActorPipeline>();
        assert!(
            pipeline
                .draw_variant(msaa, format, authored.gpu_word(), authored.raster())
                .is_some()
        );
        for (material, raster) in prewarm_materials() {
            assert!(
                pipeline
                    .draw_variant(msaa, format, material, raster)
                    .is_some(),
                "native draw at {msaa:?}: {material}, {raster:?}"
            );
            if pipeline.motion_supported && super::super::motion::eligible(material, &raster) {
                assert!(
                    pipeline
                        .motion_variant(ActorPipelineKey {
                            msaa,
                            format,
                            material,
                            raster,
                        })
                        .is_some()
                );
            }
        }
        assert!(pipeline.ready_with((msaa, format), |_| true));
        world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
            assert!(
                pipeline
                    .prewarm(world.resource::<PipelineCache>(), msaa, format)
                    .is_some()
            );
        });
    }
}
