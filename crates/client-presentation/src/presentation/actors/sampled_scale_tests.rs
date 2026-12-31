use super::*;
use bevy::math::{Mat4, Vec3};
use image::ImageEncoder;
use protocol_ids::ActorDataKey;

use protocol::{
    ActorEvent, ActorMetadata, ActorMetadataValue, ActorSpawnEvent, WorldBootstrap, WorldEvent,
};

/// A compiled creeper whose scale crosses an admission boundary within one tick.
fn world(scale: &str, axis: bool, position: [f32; 3]) -> client_world::WorldAuthority {
    world_with_frame_layer(scale, axis, position, false)
}

/// Builds the same actor with an optional depth layer selected only between completed ticks.
fn world_with_frame_layer(
    scale: &str,
    axis: bool,
    position: [f32; 3],
    frame_layer: bool,
) -> client_world::WorldAuthority {
    world_with_geometry_choice(scale, axis, position, frame_layer.then_some("Always"), None)
}

/// Adds an optional controller-selected mesh extending beyond the base visibility bounds.
fn world_with_geometry_choice(
    scale: &str,
    axis: bool,
    position: [f32; 3],
    frame_depth: Option<&str>,
    geometry_choice: Option<&str>,
) -> client_world::WorldAuthority {
    let slot = if axis { "scaleX" } else { "scale" };
    let entity = format!(
        r#"{{"format_version":"1.10.0","minecraft:client_entity":{{"description":{{"identifier":"minecraft:creeper","materials":{{"default":"entity"}},"textures":{{"default":"textures/entity/test"}},"geometry":{{"default":"geometry.test"}},"animations":{{"swell":"animation.test.swell"}},"scripts":{{"{slot}":"{scale}","animate":["swell"]}},"render_controllers":["controller.render.test"]}}}}}}"#
    );
    let mut entity: serde_json::Value = serde_json::from_str(&entity).unwrap();
    if frame_depth.is_some() {
        let description = &mut entity["minecraft:client_entity"]["description"];
        description["materials"]["default"] = "test_depth_marker".into();
        description["render_controllers"] =
            serde_json::json!([{"controller.render.test": "query.frame_alpha > 0.25"}]);
    }
    let geometry = br#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.test","texture_width":64,"texture_height":64,"visible_bounds_width":2,"visible_bounds_height":2,"visible_bounds_offset":[0,1,0]},"bones":[{"name":"body","pivot":[0,0,0],"cubes":[{"origin":[-4,0,-4],"size":[8,8,8],"uv":[0,0]}]}]}]}"#;
    let animation = br#"{"format_version":"1.8.0","animations":{"animation.test.swell":{"loop":true,"bones":{"body":{"scale":["1 + query.swell_amount",1,1]}}}}}"#;
    let controller = br#"{"format_version":"1.8.0","render_controllers":{"controller.render.test":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"]}}}"#;
    let mut geometry: serde_json::Value = serde_json::from_slice(geometry).unwrap();
    let mut controller: serde_json::Value = serde_json::from_slice(controller).unwrap();
    if let Some(choice) = geometry_choice {
        entity["minecraft:client_entity"]["description"]["geometry"]["wide"] =
            "geometry.wide".into();
        let mut wide = geometry["minecraft:geometry"][0].clone();
        wide["description"]["identifier"] = "geometry.wide".into();
        wide["description"]["visible_bounds_width"] = 20.into();
        wide["bones"][0]["cubes"][0]["origin"] = serde_json::json!([-80, 0, -4]);
        wide["bones"][0]["cubes"][0]["size"] = serde_json::json!([160, 8, 8]);
        geometry["minecraft:geometry"]
            .as_array_mut()
            .unwrap()
            .push(wide);
        controller["render_controllers"]["controller.render.test"]["geometry"] = choice.into();
    }
    let mut texture = Vec::new();
    image::codecs::png::PngEncoder::new(&mut texture)
        .write_image(&[255; 4], 1, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    let mut resources = vec![
        (
            "entity/creeper.json".into(),
            serde_json::to_vec(&entity).unwrap(),
        ),
        (
            "models/entity/test.geo.json".into(),
            serde_json::to_vec(&geometry).unwrap(),
        ),
        ("animations/test.animation.json".into(), animation.to_vec()),
        (
            "render_controllers/test.json".into(),
            serde_json::to_vec(&controller).unwrap(),
        ),
        ("textures/entity/test.png".into(), texture),
    ];
    if let Some(depth) = frame_depth {
        resources.push((
            "materials/depth.material".into(),
            serde_json::to_vec(&serde_json::json!({
                "materials": {
                    "version": "1.0.0",
                    "test_depth_marker:entity": {"depthFunc": depth}
                }
            }))
            .unwrap(),
        ));
    }
    let compiled = pack_entity_compiler::compile_entity_pack(resources)
        .unwrap()
        .unwrap();
    let mut world = client_world::WorldAuthority::new(
        WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 999,
            local_player_unique_id: 999,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        Some(Arc::new(
            assets::RuntimeEntityAssets::from_compiled(compiled.assets).unwrap(),
        )),
        [0.0; 3],
        None,
    );
    world
        .apply_ordered_event(
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: 1,
                runtime_id: 1,
                kind: ActorKind::Entity {
                    identifier: "minecraft:creeper".into(),
                },
                position,
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: Arc::from([ActorMetadata {
                    key: 0,
                    value: ActorMetadataValue::Flags(1 << 10),
                }]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
            Some(1),
        )
        .unwrap();
    world.advance_actor_interpolation_ticks(3);
    world
}

#[test]
fn sampled_scales_admit_a_zero_tick_scale_and_expanding_frustum_bounds() {
    assert_sampled_admission(false);
}

#[test]
fn sampled_scales_can_admit_a_frame_after_the_animation_tick_was_culled() {
    assert_sampled_admission(true);
}

/// Admission, occlusion and drawing share the same scale and material on a held frame.
#[test]
fn paced_scale_and_frame_selected_depth_change_together_on_the_next_slot() {
    for axis in [false, true] {
        let world = world_with_frame_layer("1 + query.swell_amount", axis, [0.0, 0.0, -5.0], true);
        let rig = world.actor_rig(1).unwrap();
        let draw = |index, alpha| {
            let mut frame = world.actor_render_frame(alpha);
            frame.set_animation_lod(actor_animation::AnimationLod::at_fps(index, 1, 1_500));
            assert!(frame.samples_during_admission(1));
            let sampled = frame.sample_rig_scale(rig);
            let bypass = frame.has_occlusion_bypass_material(1);
            let layers = frame.layers_with_skin(1).unwrap();
            assert_eq!(frame.animation_work().crowd(), 1);
            assert_eq!(frame.animation_work().held, usize::from(index == 2));
            if index == 2 {
                assert_eq!(
                    frame.remaining_ops(),
                    actor_animation::MAX_MOLANG_OPS_PER_RENDER_FRAME
                );
            }
            ((sampled.scale, sampled.axis_scale), bypass, layers)
        };
        let (scale, bypass, layers) = draw(1, 0.75);
        assert!(bypass);
        assert_ne!(scale, (rig.scale, rig.axis_scale));
        let (held, bypass, repeated) = draw(2, 0.1);
        assert!(bypass);
        assert_eq!(scale, held);
        assert!(std::ptr::eq(&*layers, &*repeated));
        let (due, bypass, updated) = draw(3, 0.1);
        assert!(!bypass);
        assert!(updated.render.is_empty());
        assert_eq!(due, (rig.scale, rig.axis_scale));
        assert_eq!(
            updated.visibility,
            world.actor_render_frame(0.1).visibility(1).unwrap()
        );
    }
}

#[test]
fn scale_independent_distance_gate_retains_edges_and_rejects_far_actors() {
    let radius = render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS;
    let view = ActorCullView {
        camera_position: Vec3::Y,
        clip_from_world: Mat4::IDENTITY,
        max_distance: 100.0,
    };
    for (feet, maximum, expected) in [
        ([radius, 0.0, 0.0], radius + 10.0, true),
        ([radius + 1.0, 0.0, 0.0], radius + 10.0, false),
        ([0.0, 0.0, -10.0], 10.0, true),
        ([0.0, 0.0, -11.0], 10.0, false),
        ([7.5, 0.0, -5.0], 100.0, true),
    ] {
        let world = world("1000 + query.swell_amount", false, feet);
        let actor = world.actor(1).unwrap();
        let sampled = std::cell::Cell::new(false);
        let candidate = sample_candidate_scale(
            world.actor_rig(1).unwrap(),
            actor,
            0.5,
            Some(ActorCullView {
                max_distance: maximum,
                ..view
            }),
            |rig| {
                sampled.set(true);
                rig
            },
        );
        assert_eq!(
            sampled.get(),
            expected,
            "far actors must consume no scale-sampling work"
        );
        assert_eq!(candidate.is_some(), expected);
        assert_eq!(
            actor_is_render_candidate(
                actor,
                0.5,
                Some(ActorCullView {
                    max_distance: maximum,
                    ..view
                })
            ),
            expected,
            "distance admission is independent of even a large authored scale: {feet:?}"
        );
        assert!(actor_is_render_candidate(actor, 0.5, None));
    }
}

#[test]
fn through_terrain_depth_comparisons_keep_distance_and_frustum_culling() {
    use render_api::render_state::CompareFunction;
    let camera = Vec3::new(0.0, 1.0, 0.0);
    let view = ActorCullView {
        camera_position: camera,
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            90_f32.to_radians(),
            1.0,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ) * glam::camera::rh::view::look_to_mat4(camera, -Vec3::Z, Vec3::Y),
        max_distance: 100.0,
    };
    for (feet, maximum, visible) in [
        ([0.0, 0.0, -5.0], 100.0, true),
        ([30.0, 0.0, -5.0], 100.0, false),
        ([0.0, 0.0, -5.0], 4.0, false),
    ] {
        let world = world("1", false, feet);
        let actor = world.actor(1).unwrap();
        let rig = world.actor_rig(1).unwrap();
        let view = Some(ActorCullView {
            max_distance: maximum,
            ..view
        });
        assert!(!rig_may_be_visible(&rig, actor, 0.5, view, None, |_, _| {
            true
        }));
        let mut layers = rig.render.to_vec();
        assert!(!layers.is_empty(), "the fixture selects a material layer");
        for compare in [
            None,
            Some(CompareFunction::Always),
            Some(CompareFunction::Greater),
            Some(CompareFunction::GreaterEqual),
            Some(CompareFunction::NotEqual),
        ] {
            layers[0].render_state = Some(render_api::render_state::RenderState {
                depth: render_api::render_state::DepthState {
                    compare,
                    ..Default::default()
                },
                ..Default::default()
            });
            let through_terrain = ActorRigSnapshot {
                render: &layers,
                ..rig
            };
            assert_eq!(
                rig_may_be_visible(&through_terrain, actor, 0.5, view, None, |_, _| true),
                visible,
                "depth {compare:?}: {feet:?}, distance {maximum}"
            );
        }
    }
}

#[test]
fn frame_selected_depth_comparisons_control_terrain_occlusion() {
    let camera = Vec3::new(0.0, 1.0, 0.0);
    let view = Some(ActorCullView {
        camera_position: camera,
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            90_f32.to_radians(),
            1.0,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ) * glam::camera::rh::view::look_to_mat4(camera, -Vec3::Z, Vec3::Y),
        max_distance: 100.0,
    });
    let through_wall = |layers: &[actor_animation::RenderTextureLayer]| {
        layers.iter().any(|layer| {
            layer
                .render_state
                .is_some_and(|raster| raster.may_pass_behind_terrain())
        })
    };
    for (depth, survives) in [
        ("Always", true),
        ("Greater", true),
        ("GreaterEqual", true),
        ("NotEqual", true),
        ("LessEqual", false),
    ] {
        let world = world_with_geometry_choice("1", false, [0.0, 0.0, -5.0], Some(depth), None);
        let actor = world.actor(1).unwrap();
        let rig = world.actor_rig(1).unwrap();
        assert!(
            rig.render.is_empty(),
            "the layer is inactive at the completed tick"
        );
        let mut probe = world.actor_render_frame(0.5);
        assert_eq!(through_wall(&probe.layers(1).unwrap()), survives, "{depth}");
        let mut frame = world.actor_render_frame(0.5);
        assert_eq!(
            rig_may_be_visible(&rig, actor, 0.5, view, Some(&mut frame), |_, _| true),
            survives,
            "{depth}"
        );
        assert_eq!(
            through_wall(&frame.layers(1).unwrap()),
            survives,
            "the draw uses the admitted frame's layers: {depth}"
        );
    }
}

/// Exercises scale sampling, both culling stages and body construction on compiled scripts.
fn assert_sampled_admission(cull_completed_tick: bool) {
    let camera = Vec3::new(0.0, 1.0, 0.0);
    let view = ActorCullView {
        camera_position: camera,
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            90_f32.to_radians(),
            1.0,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ) * glam::camera::rh::view::look_to_mat4(camera, -Vec3::Z, Vec3::Y),
        max_distance: 100.0,
    };
    let (artwork, locations) =
        ActorArtworkPages::default().with_equipment_rasters(&[render_model::EquipmentRaster {
            width: 1,
            height: 1,
            rgba8: Arc::from([255; 4]),
        }]);
    let location = locations[0].unwrap();
    for (expression, axis, feet) in [
        ("query.swell_amount > 0.08 ? 2 : 0", false, [0.0, 0.0, -5.0]),
        ("query.swell_amount > 0.08 ? 4 : 1", false, [7.5, 0.0, -5.0]),
        ("query.swell_amount > 0.08 ? 4 : 1", true, [7.5, 0.0, -5.0]),
    ] {
        let mut world = world(expression, axis, feet);
        if cull_completed_tick {
            let view = actor_animation::ActorAnimationView {
                planes: [[0.0, 0.0, 0.0, -1.0]; 6],
                camera: [0.0; 3],
                player_distance: 100.0,
                entity_radius: 100.0,
            };
            world.set_actor_animation_view(Some(view));
            world.advance_actor_interpolation_ticks(1);
            world.set_actor_animation_view(Some(actor_animation::ActorAnimationView {
                planes: [[0.0, 0.0, 0.0, 1.0]; 6],
                ..view
            }));
        }
        let actor = world.actor(1).unwrap();
        let tick = world.actor_rig(1).unwrap();
        assert!(
            !tick.render.is_empty(),
            "fixture must select a drawable texture layer"
        );
        if feet[0] > 0.0 {
            assert!(!rig_may_be_visible(
                &tick,
                actor,
                0.5,
                Some(view),
                None,
                |_, _| false
            ));
        }
        let mut frame = world.actor_render_frame(0.5);
        let sampled = frame.sample_rig_scale(tick);
        assert!(
            rig_may_be_visible(&sampled, actor, 0.5, Some(view), None, |_, _| false),
            "sampled expanding bounds must survive early culling: {sampled:?}"
        );
        let mut presentation = entity_rig_presentation_cached(&sampled, actor, &artwork, 0.5, None)
            .expect("positive sampled scale must survive admission with zero tick scale");
        presentation.artwork = Some(location);
        presentation.submission.route = ActorRigRoute::Compiled;
        let batch =
            select_actor_presentations_for_view(999, false, None, [presentation], Some(view));
        assert_eq!(
            batch.submissions.len(),
            1,
            "sampled placement must survive final culling"
        );
        let layers = frame.layers(1).unwrap();
        let scale = layers[0].sampled_scale.unwrap();
        assert_eq!(sampled.scale, scale[0]);
        assert_eq!(sampled.axis_scale, [scale[1], scale[2], scale[3]]);
        assert_eq!(world.actor_rig(1).unwrap().scale, tick.scale);
    }
}

/// Render occlusion never owns the clock that advances retained actor state.
#[test]
fn terrain_hidden_actors_keep_advancing_completed_ticks() {
    let mut world = world("1", false, [0.0, 0.0, -10.0]);
    let view = ActorCullView {
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            1.0, 1.0, 0.1,
        ),
        camera_position: Vec3::ZERO,
        max_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
    };
    let before = world.actor_rig(1).unwrap().completed_tick;
    for tick in 1..=4 {
        world.advance_actor_interpolation_ticks(1);
        let rig = world.actor_rig(1).unwrap();
        let actor = world.actor(1).unwrap();
        assert!(!rig_may_be_visible(
            &rig,
            actor,
            0.5,
            Some(view),
            None,
            |_, _| true
        ));
        assert_eq!(rig.completed_tick, before + tick);
    }
    let rig = world.actor_rig(1).unwrap();
    assert!(rig_may_be_visible(
        &rig,
        world.actor(1).unwrap(),
        0.5,
        Some(view),
        None,
        |_, _| false
    ));
}

#[test]
fn single_layer_replacements_survive_walls_covering_only_the_base_mesh() {
    let feet = [0.0, 0.0, -10.0];
    let camera = Vec3::Y;
    let view = Some(ActorCullView {
        camera_position: camera,
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            1.0, 1.0, 0.1,
        ) * glam::camera::rh::view::look_to_mat4(camera, -Vec3::Z, Vec3::Y),
        max_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
    });
    let hidden = |low, high| {
        meshing::occlusion::OcclusionBudget::default().hides_box(
            camera.to_array(),
            low,
            high,
            |cell, _| cell[2] == -5 && (-2..=1).contains(&cell[0]),
        )
    };
    for choice in [
        "Geometry.wide",
        "query.frame_alpha > 0.25 ? Geometry.wide : Geometry.default",
    ] {
        let world = world_with_geometry_choice("1", false, feet, None, Some(choice));
        let rig = world.actor_rig(1).unwrap();
        assert_eq!(rig.render.len(), 1);
        let (low, high) = rig.culling_bounds().at(feet, 1.0);
        assert!(hidden(low, high), "the wall covers the base mesh");
        if choice.starts_with("query.") {
            assert!(rig.render[0].geometry.is_none());
        }
        let mut frame = world.actor_render_frame(0.5);
        assert!(frame.may_replace_body_geometry(1));
        let mut sampled = world.actor_render_frame(0.5);
        let layers = sampled.layers(1).unwrap();
        assert_eq!(layers.len(), 1);
        let geometry = layers[0].geometry.unwrap();
        let (assets, _) = rig.geometry_source().unwrap();
        let (low, high) = assets
            .geometry_visible_bounds(geometry as usize)
            .unwrap()
            .at(feet, 1.0);
        assert!(!hidden(low, high), "the replacement extends past the wall");
        assert!(rig_may_be_visible(
            &rig,
            world.actor(1).unwrap(),
            0.5,
            view,
            Some(&mut frame),
            hidden,
        ));
    }
    let world = world("1", false, feet);
    let rig = world.actor_rig(1).unwrap();
    let mut frame = world.actor_render_frame(0.5);
    assert!(!frame.may_replace_body_geometry(1));
    assert!(!rig_may_be_visible(
        &rig,
        world.actor(1).unwrap(),
        0.5,
        view,
        Some(&mut frame),
        hidden,
    ));
}

/// A camera looking forward through a player's body at the supplied eye position.
fn overlap_view(camera: Vec3) -> ActorCullView {
    ActorCullView {
        camera_position: camera,
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            90_f32.to_radians(),
            1.0,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ) * glam::camera::rh::view::look_to_mat4(camera, -Vec3::Z, Vec3::Y),
        max_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
    }
}

#[test]
fn replacement_geometry_can_cross_the_frustum_while_its_base_box_is_outside() {
    let feet = [8.0, 0.0, -5.0];
    let cull_view = overlap_view(Vec3::Y);
    let view = Some(cull_view);
    for choice in [
        "Geometry.wide",
        "query.frame_alpha > 0.25 ? Geometry.wide : Geometry.default",
    ] {
        let world = world_with_geometry_choice("1", false, feet, None, Some(choice));
        let rig = world.actor_rig(1).unwrap();
        assert!(!actor_bounds_are_visible(
            feet,
            1.0,
            rig.culling_bounds(),
            view
        ));
        let mut sampled = world.actor_render_frame(0.5);
        let geometry = sampled.layers(1).unwrap()[0].geometry.unwrap();
        let (assets, _) = rig.geometry_source().unwrap();
        assert!(actor_bounds_are_visible(
            feet,
            1.0,
            assets.geometry_visible_bounds(geometry as usize).unwrap(),
            view,
        ));
        let mut frame = world.actor_render_frame(0.5);
        assert!(rig_may_be_visible(
            &rig,
            world.actor(1).unwrap(),
            0.5,
            view,
            Some(&mut frame),
            |low, high| {
                let selected = assets
                    .geometry_visible_bounds(geometry as usize)
                    .unwrap()
                    .at(feet, 1.0);
                assert!((0..3).all(|i| low[i] <= selected.0[i] && high[i] >= selected.1[i]));
                false
            },
        ));
        let mut presentation = entity_rig_presentation(
            &rig,
            world.actor(1).unwrap(),
            &ActorArtworkPages::default(),
            0.5,
        )
        .unwrap();
        let (_, locations) =
            ActorArtworkPages::default().with_equipment_rasters(&[render_model::EquipmentRaster {
                width: 1,
                height: 1,
                rgba8: Arc::from([255; 4]),
            }]);
        presentation.artwork = locations[0];
        presentation.submission.route = ActorRigRoute::Compiled;
        assert!(!actor_rig_submission_is_visible(
            &presentation.submission,
            view
        ));
        let base_bounds = presentation.submission.culling_bounds;
        assert!(admit_frame_bounds(
            &mut presentation,
            &rig,
            world.actor(1).unwrap(),
            view,
            Some(&mut frame)
        ));
        assert!(actor_rig_submission_is_visible(
            &presentation.submission,
            view
        ));
        let selected =
            select_actor_presentations_for_view(999, false, None, [presentation.clone()], view);
        assert_eq!(
            selected.submissions.len(),
            1,
            "resolved replacement bounds survive bounded selection"
        );
        presentation.submission.culling_bounds = base_bounds;
        assert!(
            select_actor_presentations_for_view(999, false, None, [presentation], view)
                .submissions
                .is_empty()
        );
        let short_view = Some(ActorCullView {
            max_distance: 1.0,
            ..cull_view
        });
        assert!(!rig_may_be_visible(
            &rig,
            world.actor(1).unwrap(),
            0.5,
            short_view,
            Some(&mut frame),
            |_, _| panic!("distance admission must precede replacement handling"),
        ));
    }
    let distant =
        world_with_geometry_choice("1", false, [73.0, 0.0, -5.0], None, Some("Geometry.wide"));
    let rig = distant.actor_rig(1).unwrap();
    let mut frame = distant.actor_render_frame(0.5);
    assert!(frame.may_replace_body_geometry(1));
    assert!(!rig_may_be_visible(
        &rig,
        distant.actor(1).unwrap(),
        0.5,
        view,
        Some(&mut frame),
        |_, _| panic!("candidate cube admission must precede replacement handling")
    ));
    let world = world("1", false, feet);
    let rig = world.actor_rig(1).unwrap();
    let mut frame = world.actor_render_frame(0.5);
    assert!(!rig_may_be_visible(
        &rig,
        world.actor(1).unwrap(),
        0.5,
        view,
        Some(&mut frame),
        |_, _| false,
    ));
}

#[test]
fn camera_inside_remote_player_keeps_scale_and_layer_preparation() {
    let world = world("1", false, [0.0; 3]);
    let rig = world.actor_rig(1).unwrap();
    let mut actor = world.actor(1).unwrap().clone();
    actor.kind = ActorKind::Player {
        uuid: [1; 16],
        username: "overlap fixture".into(),
    };
    let view = Some(overlap_view(Vec3::new(0.0, 1.5, 0.0)));
    let sampled = std::cell::Cell::new(false);
    assert!(
        sample_candidate_scale(rig, &actor, 0.5, view, |rig| {
            sampled.set(true);
            rig
        })
        .is_some()
    );
    assert!(sampled.get());
    let mut layers = rig.render.to_vec();
    layers[0].render_state = Some(render_api::render_state::RenderState {
        depth: render_api::render_state::DepthState {
            compare: Some(render_api::render_state::CompareFunction::Always),
            ..Default::default()
        },
        ..Default::default()
    });
    let layered = ActorRigSnapshot {
        render: &layers,
        ..rig
    };
    assert!(rig_may_be_visible(
        &layered,
        &actor,
        0.5,
        view,
        None,
        |_, _| true,
    ));
}

#[test]
fn camera_overlap_keeps_sampling_through_interpolated_motion() {
    let world = world("1", false, [0.0; 3]);
    let rig = world.actor_rig(1).unwrap();
    let mut actor = super::glide_tests::player([0.0; 3], 0);
    actor.previous_pose.position = [-2.0, 0.0, 0.0];
    actor.position = [2.0, 0.0, 0.0];
    let view = Some(overlap_view(Vec3::new(0.0, 1.5, 0.0)));
    for partial_tick in [0.0, 0.5, 1.0] {
        let sampled = std::cell::Cell::new(false);
        let candidate = sample_candidate_scale(rig, &actor, partial_tick, view, |rig| {
            sampled.set(true);
            rig
        });
        assert!(candidate.is_some());
        assert!(sampled.get());
    }
}

#[test]
fn player_collision_bounds_do_not_hide_render_candidates() {
    let mut actor = super::glide_tests::player([0.0; 3], 0);
    for scale in [1.0, 2.0] {
        actor.metadata.insert(
            ActorDataKey::Scale.wire_value(),
            ActorMetadataValue::Float(scale),
        );
        actor.metadata.insert(
            ActorDataKey::Width.wire_value(),
            ActorMetadataValue::Float(0.4),
        );
        actor.metadata.insert(
            ActorDataKey::Height.wire_value(),
            ActorMetadataValue::Float(1.2),
        );
        let (low, high) = actor.bounding_box().unwrap();
        let center = Vec3::from_array(std::array::from_fn(|axis| (low[axis] + high[axis]) * 0.5));
        assert!(actor_is_render_candidate(
            &actor,
            0.5,
            Some(overlap_view(center)),
        ));
        for axis in 0..3 {
            for edge in [low[axis], high[axis]] {
                let mut camera = center;
                camera[axis] = edge;
                assert!(actor_is_render_candidate(
                    &actor,
                    0.5,
                    Some(overlap_view(camera)),
                ));
                camera[axis] += if edge == low[axis] { -0.01 } else { 0.01 };
                assert!(actor_is_render_candidate(
                    &actor,
                    0.5,
                    Some(overlap_view(camera)),
                ));
            }
        }
    }
}

#[test]
fn collision_bounds_keep_their_size_through_render_admission_and_placement() {
    let world = world("1", false, [0.0, 0.0, -5.0]);
    let mut actor = world.actor(1).unwrap().clone();
    for (key, value) in [
        (ActorDataKey::Scale, 4.0),
        (ActorDataKey::Width, 0.6),
        (ActorDataKey::Height, 1.8),
    ] {
        actor
            .metadata
            .insert(key.wire_value(), ActorMetadataValue::Float(value));
    }
    let (artwork, locations) =
        ActorArtworkPages::default().with_equipment_rasters(&[render_model::EquipmentRaster {
            width: 1,
            height: 1,
            rgba8: Arc::from([255; 4]),
        }]);
    let mut poses = PoseConversions::default();
    for (scale, axis_scale, height) in [
        (1.0, [1.0; 3], 8.0),
        (0.5, [1.0; 3], 7.2),
        (1.0, [3.0, 1.0, 1.0], 24.0),
        (0.125, [1.0; 3], 7.2),
    ] {
        let rig = ActorRigSnapshot {
            scale,
            axis_scale,
            ..world.actor_rig(1).unwrap()
        };
        let view = Some(ActorCullView {
            camera_position: Vec3::new(0.0, height + 2.0, 0.0),
            clip_from_world: Mat4::from_translation(Vec3::new(0.0, -(height + 2.0), 0.0))
                * Mat4::from_scale(Vec3::new(0.01, 1.0, -0.01)),
            max_distance: 100.0,
        });
        assert!(!rig_may_be_visible(
            &rig,
            &actor,
            0.5,
            view,
            None,
            |_, _| false
        ));
        let mut presentation =
            entity_rig_presentation_cached(&rig, &actor, &artwork, 0.5, Some(&mut poses)).unwrap();
        let submission = &presentation.submission;
        let (_, high) = submission.culling_bounds.at(
            submission.world_from_actor.map(|row| row[3]),
            submission.culling_scale(),
        );
        assert!((high[1] - height).abs() < 1e-4);
        assert!(!actor_rig_submission_is_visible(submission, view));
        assert!(!admit_frame_bounds(
            &mut presentation,
            &rig,
            &actor,
            view,
            None,
        ));
        let mut layers = rig.render.to_vec();
        layers[0].geometry = Some(rig.geometry_source().unwrap().1.try_into().unwrap());
        let selected = ActorRigSnapshot {
            render: &layers,
            ..rig
        };
        presentation.artwork = locations[0];
        assert!(!admit_frame_bounds(
            &mut presentation,
            &selected,
            &actor,
            view,
            None,
        ));
    }
}

#[test]
fn camera_overlap_leaves_mobs_and_missing_or_invalid_camera_data_admitted() {
    let world = world("1", false, [0.0; 3]);
    let view = overlap_view(Vec3::new(0.0, 1.5, 0.0));
    assert!(actor_is_render_candidate(
        world.actor(1).unwrap(),
        0.5,
        Some(view),
    ));
    let player = super::glide_tests::player([0.0; 3], 0);
    assert!(actor_is_render_candidate(&player, 0.5, None));
    assert!(actor_is_render_candidate(
        &player,
        0.5,
        Some(ActorCullView {
            camera_position: Vec3::splat(f32::NAN),
            ..view
        }),
    ));
}
