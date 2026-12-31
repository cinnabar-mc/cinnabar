use super::*;
use particles::{EmptyWorld, ParticleView};
use protocol::{
    ActorEvent, ActorKind, ActorMetadata, ActorMetadataUpdateEvent, ActorMetadataValue,
    ActorMoveEvent, ActorPositionOrigin, ActorSpawnEvent, WorldEvent,
};
use protocol_ids::ActorDataKey;
use std::sync::Arc;

const ENTITY: &str = r#"{"format_version":"1.10.0","minecraft:client_entity":{"description":{
 "identifier":"test:particle_actor","materials":{"default":"entity_alphatest"},
 "textures":{"default":"textures/entity/particle_actor"},"geometry":{"default":"geometry.particle_actor"},
 "animations":{"idle":"animation.test.idle","particle":"controller.animation.test.particle"},
 "particle_effects":{"idle":"test:orange"},"scripts":{"animate":["particle"]},
 "render_controllers":["controller.render.test.particle"]}}}"#;
const CONTROLLER: &str = r#"{"format_version":"1.10.0","animation_controllers":{
 "controller.animation.test.particle":{"states":{
 "default":{"animations":["idle"],"particle_effects":[{"effect":"idle"}],"transitions":[{"off":"query.variant != 0"}]},
 "off":{"transitions":[{"default":"query.variant == 0"}]}}}}}"#;
const EFFECT: &str = r##"{"particle_effect":{"description":{"identifier":"test:orange",
 "basic_render_parameters":{"material":"particles_alpha","texture":"textures/particle/test"}},
 "components":{"minecraft:emitter_rate_steady":{"spawn_rate":10,"max_particles":30},
 "minecraft:emitter_lifetime_expression":{"activation_expression":1},
 "minecraft:particle_lifetime_expression":{"max_lifetime":2},
 "minecraft:particle_appearance_billboard":{"size":[0.1,0.1]},
 "minecraft:particle_appearance_tinting":{"color":"#FFFF9200"}}}}"##;

/// Creates the authored actor and its default controller fixture.
fn stream() -> WorldStream {
    stream_with_controller(CONTROLLER)
}

/// Compiles an authored actor with an alternate controller and a fixed root locator.
fn stream_with_controller(controller: &str) -> WorldStream {
    stream_with_animation(controller, "0")
}

/// Builds the actor fixture with a root rotation expression sampled between ticks.
fn stream_with_animation(controller: &str, rotation: &str) -> WorldStream {
    stream_with_definition(ENTITY, controller, rotation)
}

/// Compiles an actor definition with its controllers and frame-dependent root rotation.
fn stream_with_definition(entity: &str, controller: &str, rotation: &str) -> WorldStream {
    let animation = format!(
        r#"{{"format_version":"1.8.0","animations":{{"animation.test.idle":{{"loop":true,"bones":{{"root":{{"rotation":[0,0,"{rotation}"]}}}}}}}}}}"#
    );
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let compiled = pack_entity_compiler::compile_actor_pack(vec![
        ("entity/test.json".into(), entity.as_bytes().to_vec()),
        ("animation_controllers/test.json".into(), controller.as_bytes().to_vec()),
        ("animations/test.json".into(), animation.into_bytes()),
        ("models/entity/test.json".into(), br#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.particle_actor","texture_width":16,"texture_height":16},"bones":[{"name":"root","pivot":[0,0,0],"locators":{"tip":[16,16,0]},"cubes":[{"origin":[-4,0,-4],"size":[8,16,8],"uv":[0,0]}]}]}]}"#.to_vec()),
        ("render_controllers/test.json".into(), br#"{"format_version":"1.8.0","render_controllers":{"controller.render.test.particle":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"],"overlay_color":{"a":"query.frame_alpha"}}}}"#.to_vec()),
        ("textures/entity/particle_actor.png".into(), png),
    ]).unwrap().unwrap();
    let candidates = compiled
        .bindings
        .iter()
        .map(|binding| binding.geometry_candidate)
        .collect();
    let assets = Arc::new(assets::RuntimeEntityAssets::from_compiled(compiled.entities).unwrap());
    let mut stream = WorldStream::new_with_asset_sets(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        Arc::clone(&assets),
        [0.0; 3],
        None,
    );
    stream.set_pack_entities(Some((assets, candidates)));
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: -42,
                runtime_id: 42,
                kind: ActorKind::Entity {
                    identifier: "test:particle_actor".into(),
                },
                position: [0.0; 3],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: Arc::from([ActorMetadata {
                    key: 2,
                    value: ActorMetadataValue::Int(0),
                }]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
    stream.advance_actor_interpolation_ticks(1);
    stream
}

/// Publishes a variant update and completes its animation evaluation.
fn variant(stream: &mut WorldStream, sequence: u64, value: i32) {
    stream
        .submit(
            sequence,
            WorldEvent::Actor(ActorEvent::Metadata(ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 42,
                tick: sequence,
                metadata: Arc::from([ActorMetadata {
                    key: 2,
                    value: ActorMetadataValue::Int(value),
                }]),
                properties: Arc::from([]),
            })),
        )
        .unwrap();
    stream.advance_actor_interpolation_ticks(1);
}

#[test]
fn idle_controller_pass_wakes_on_metadata_and_animation_step() {
    let mut stream = stream();
    let mut system = particle_system(CONTROLLER);
    let mut queue = Vec::new();
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.0),
        &mut system,
        &mut queue,
    );
    route_actor_particles(&mut system, &mut queue);
    // The first pass retains a locator retry until the spawn result has been observed.
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.0),
        &mut system,
        &mut queue,
    );
    assert!(!begin_controllers(&stream, &mut system));
    variant(&mut stream, 2, 1);
    assert!(begin_controllers(&stream, &mut system));
    queue_changed_controllers(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    assert!(matches!(queue.as_slice(), [ActorParticleCommand::Stop(_)]));
    assert!(!begin_controllers(&stream, &mut system));
}

#[test]
fn authored_controller_particles_reach_draws_once_and_stop_on_state_exit() {
    let mut stream = stream();
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(EFFECT.as_bytes()));
    system
        .actor_bindings
        .insert_entity(&serde_json::from_str(ENTITY).unwrap());
    system
        .actor_bindings
        .insert_controllers(&serde_json::from_str(CONTROLLER).unwrap());
    let mut queue = Vec::new();
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.0),
        &mut system,
        &mut queue,
    );
    route_actor_particles(&mut system, &mut queue);
    assert_eq!(system.emitter_count(), 1);
    system.tick(0.2, &EmptyWorld);
    let view = ParticleView {
        position: [0.0, 0.0, 4.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    let draws = system.build_draw(&view, &EmptyWorld);
    assert!(!draws.opaque.is_empty());
    assert_eq!(draws.opaque[0].color, [1.0, 146.0 / 255.0, 0.0, 1.0]);
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.0),
        &mut system,
        &mut queue,
    );
    assert!(queue.is_empty(), "holding a state starts no extra emitter");
    variant(&mut stream, 2, 1);
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.0),
        &mut system,
        &mut queue,
    );
    assert!(matches!(queue.as_slice(), [ActorParticleCommand::Stop(_)]));
    route_actor_particles(&mut system, &mut queue);
    let count = system.live_particles();
    system.tick(0.2, &EmptyWorld);
    assert_eq!(
        system.live_particles(),
        count,
        "state exit stops new emission"
    );
    variant(&mut stream, 3, 0);
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.0),
        &mut system,
        &mut queue,
    );
    assert!(matches!(
        queue.as_slice(),
        [ActorParticleCommand::Start(_, _)]
    ));
    route_actor_particles(&mut system, &mut queue);
    assert_eq!(
        system.emitter_count(),
        2,
        "reentry starts a new emitter while prior particles expire"
    );
}

#[test]
fn controller_annotations_spawn_at_the_sampled_locator_and_initialize_billboard_size() {
    let controller = CONTROLLER.replace(
        r#"{"effect":"idle"}"#,
        r#"{"effect":"idle","locator":"tip","pre_effect_script":"v.size = query.variant + 2;"}"#,
    );
    let controller = controller.replace("query.variant != 0", "query.variant < 0");
    let mut stream = stream_with_controller(&controller);
    variant(&mut stream, 2, 4);
    let mut system = ParticleSystem::default();
    let effect = EFFECT.replace("[0.1,0.1]", r#"["v.size",0.1]"#);
    assert!(system.register_effect(effect.as_bytes()));
    system
        .actor_bindings
        .insert_entity(&serde_json::from_str(ENTITY).unwrap());
    system
        .actor_bindings
        .insert_controllers(&serde_json::from_str(&controller).unwrap());
    let mut queue = Vec::new();
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    let [ActorParticleCommand::Start(_, request)] = queue.as_slice() else {
        panic!("annotated controller effect must be admitted");
    };
    assert_eq!(request.position, [1.0, 1.0, 0.0]);
    assert!(request.initialization.is_some());
    assert!(request.actor_attachment.is_some());
    route_actor_particles(&mut system, &mut queue);
    system.tick(0.2, &EmptyWorld);
    let view = ParticleView {
        position: [0.0, 0.0, 4.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    let draws = system.build_draw(&view, &EmptyWorld);
    assert!(!draws.opaque.is_empty());
    assert_eq!(&draws.opaque[0].center_light[..3], &[1.0, 1.0, 0.0]);
    let width = draws.opaque[0].axis_x[..3]
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    assert!(
        (width - 6.0).abs() < 1e-5,
        "bound initialization must read the actor variant"
    );
}

#[test]
fn unbound_controller_initialization_uses_the_locator_without_actor_query_context() {
    let controller = CONTROLLER.replace(
        r#"{"effect":"idle"}"#,
        r#"{"effect":"idle","locator":"tip","bind_to_actor":false,"pre_effect_script":"v.size = query.variant + 2;"}"#,
    ).replace("query.variant != 0", "query.variant < 0");
    let mut stream = stream_with_controller(&controller);
    variant(&mut stream, 2, 4);
    let mut system = ParticleSystem::default();
    let effect = EFFECT.replace("[0.1,0.1]", r#"["v.size",0.1]"#);
    assert!(system.register_effect(effect.as_bytes()));
    system
        .actor_bindings
        .insert_entity(&serde_json::from_str(ENTITY).unwrap());
    system
        .actor_bindings
        .insert_controllers(&serde_json::from_str(&controller).unwrap());
    let mut queue = Vec::new();
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    let [ActorParticleCommand::Start(_, request)] = queue.as_slice() else {
        panic!("unbound annotated effect must be admitted");
    };
    assert_eq!(request.position, [1.0, 1.0, 0.0]);
    assert!(request.basis.is_none());
    assert!(request.actor_attachment.is_none());
    assert!(request.queries.actor.is_none());
    route_actor_particles(&mut system, &mut queue);
    system.tick(0.2, &EmptyWorld);
    let view = ParticleView {
        position: [0.0, 0.0, 4.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    let draws = system.build_draw(&view, &EmptyWorld);
    assert!(!draws.opaque.is_empty());
    let width = draws.opaque[0].axis_x[..3]
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    assert!(
        (width - 2.0).abs() < 1e-5,
        "unbound initialization must have no actor variant"
    );
}

/// Publishes metadata scale while retaining the actor and its controller state.
fn scale(stream: &mut WorldStream, sequence: u64, value: f32) {
    stream
        .submit(
            sequence,
            WorldEvent::Actor(ActorEvent::Metadata(ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 42,
                tick: sequence,
                metadata: Arc::from([ActorMetadata {
                    key: ActorDataKey::Scale.wire_value(),
                    value: ActorMetadataValue::Float(value),
                }]),
                properties: Arc::from([]),
            })),
        )
        .unwrap();
    stream.advance_actor_interpolation_ticks(1);
}

/// Registers a steady effect and its controller references.
fn particle_system(controller: &str) -> ParticleSystem {
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(EFFECT.as_bytes()));
    system
        .actor_bindings
        .insert_entity(&serde_json::from_str(ENTITY).unwrap());
    system
        .actor_bindings
        .insert_controllers(&serde_json::from_str(controller).unwrap());
    system
}

#[test]
fn zero_scale_entry_retries_placement_without_reentering_the_controller() {
    let mut stream = stream();
    scale(&mut stream, 2, 0.0);
    let mut system = particle_system(CONTROLLER);
    let mut queue = Vec::new();
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    assert!(queue.is_empty());
    scale(&mut stream, 3, 1.0);
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    assert!(matches!(
        queue.as_slice(),
        [ActorParticleCommand::Start(_, _)]
    ));
    route_actor_particles(&mut system, &mut queue);
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    assert!(
        queue.is_empty(),
        "restoring scale starts the occurrence only once"
    );
}

#[test]
fn bound_emission_survives_zero_scale_and_follows_the_restored_locator() {
    let controller = CONTROLLER.replace(
        r#"{"effect":"idle"}"#,
        r#"{"effect":"idle","locator":"tip"}"#,
    );
    let mut stream = stream_with_controller(&controller);
    let mut system = particle_system(&controller);
    let mut queue = Vec::new();
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    route_actor_particles(&mut system, &mut queue);
    system.tick(0.2, &EmptyWorld);
    scale(&mut stream, 2, 0.0);
    follow_actor_particles(&mut system, &mut ActorParticleFrame::new(&stream, 0.5));
    scale(&mut stream, 3, 2.0);
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    assert!(
        queue.is_empty(),
        "scale changes retain the original occurrence"
    );
    follow_actor_particles(&mut system, &mut ActorParticleFrame::new(&stream, 0.5));
    let count = system.live_particles();
    system.tick(0.2, &EmptyWorld);
    assert!(
        system.live_particles() > count,
        "restored attachments continue emitting"
    );
    let view = ParticleView {
        position: [0.0, 0.0, 4.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    assert!(
        system
            .build_draw(&view, &EmptyWorld)
            .opaque
            .iter()
            .any(|draw| draw.center_light[..3] == [2.0, 2.0, 0.0])
    );
}

#[test]
fn controllers_without_particle_work_do_not_allocate_sampled_poses() {
    let stream = stream_with_animation(CONTROLLER, "query.frame_alpha * 90");
    let sampled = stream
        .authority()
        .actor_render_frame(0.5)
        .layers(42)
        .unwrap();
    assert_eq!(
        sampled[0].overlay[3], 0.5,
        "the fixture evaluates a frame query"
    );
    let mut system = ParticleSystem::default();
    let mut queue = Vec::new();
    let ((), allocations) = test_alloc::count(|| {
        queue_actor_particles(
            &mut ActorParticleFrame::new(&stream, 0.5),
            &mut system,
            &mut queue,
        );
    });
    assert!(queue.is_empty());
    assert_eq!(
        allocations, 0,
        "controllers without effects must skip pose sampling"
    );
    system = particle_system(CONTROLLER);
    queue_actor_particles(
        &mut ActorParticleFrame::new(&stream, 0.5),
        &mut system,
        &mut queue,
    );
    route_actor_particles(&mut system, &mut queue);
    let ((), allocations) = test_alloc::count(|| {
        queue_actor_particles(
            &mut ActorParticleFrame::new(&stream, 0.5),
            &mut system,
            &mut queue,
        );
    });
    assert!(queue.is_empty());
    assert_eq!(allocations, 0, "admitted effects must skip pose sampling");
}

#[test]
fn multiple_controllers_and_attachments_reuse_one_actor_pose_sample() {
    let mut entity: serde_json::Value = serde_json::from_str(ENTITY).unwrap();
    let description = &mut entity["minecraft:client_entity"]["description"];
    description["animations"]["second"] = "controller.animation.test.second".into();
    description["scripts"]["animate"] = serde_json::json!(["particle", "second"]);
    let mut controllers: serde_json::Value = serde_json::from_str(CONTROLLER).unwrap();
    controllers["animation_controllers"]["controller.animation.test.second"] =
        controllers["animation_controllers"]["controller.animation.test.particle"].clone();
    let controllers = serde_json::to_string(&controllers).unwrap();
    let stream =
        stream_with_definition(&entity.to_string(), &controllers, "query.frame_alpha * 90");
    let mut system = particle_system(&controllers);
    let mut queue = Vec::new();
    let mut frame = ActorParticleFrame::new(&stream, 0.5);
    queue_actor_particles(&mut frame, &mut system, &mut queue);
    assert_eq!(
        queue.len(),
        2,
        "both controllers start their own occurrence"
    );
    route_actor_particles(&mut system, &mut queue);
    let ((), allocations) = test_alloc::count(|| {
        follow_actor_particles(&mut system, &mut frame);
    });
    assert_eq!(
        allocations, 0,
        "following must reuse the spawning pose sample"
    );
    system.tick(0.2, &EmptyWorld);
    assert!(system.live_particles() >= 2);
    let mut frame = ActorParticleFrame::new(&stream, 0.75);
    queue_actor_particles(&mut frame, &mut system, &mut queue);
    assert!(queue.is_empty());
    assert!(
        frame.samples.is_empty(),
        "admitted occurrences require no sampling"
    );
    follow_actor_particles(&mut system, &mut frame);
    assert_eq!(
        frame.samples.len(),
        1,
        "attachments share their actor's sample"
    );
}

#[test]
fn bound_spell_particles_use_actor_color_at_spawn_and_after_metadata_updates() {
    let mut stream = stream();
    let effect = EFFECT.replace(
        r##""#FFFF9200""##,
        r#"["query.spellcolor.r", "query.spellcolor.g", "query.spellcolor.b", "query.spellcolor.a"]"#,
    );
    let mut system = particle_system(CONTROLLER);
    assert!(system.register_effect(effect.as_bytes()));
    let mut queue = Vec::new();
    let view = ParticleView {
        position: [0.0, 0.0, 4.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 1.0,
    };
    for (sequence, color, expected) in [
        (2, 0x3399cc, [0.2, 0.6, 0.8, 1.0]),
        (3, 0xcc6633, [0.8, 0.4, 0.2, 1.0]),
    ] {
        stream
            .submit(
                sequence,
                WorldEvent::Actor(ActorEvent::Metadata(ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id: 42,
                    tick: sequence,
                    metadata: Arc::from([ActorMetadata {
                        key: ActorDataKey::DataSpellCastingColor.wire_value(),
                        value: ActorMetadataValue::Int(color),
                    }]),
                    properties: Arc::from([]),
                })),
            )
            .unwrap();
        stream.advance_actor_interpolation_ticks(1);
        let mut frame = ActorParticleFrame::new(&stream, 0.5);
        queue_actor_particles(&mut frame, &mut system, &mut queue);
        if sequence == 2 {
            let [ActorParticleCommand::Start(_, request)] = queue.as_slice() else {
                panic!("bound spell effect must start");
            };
            assert_eq!(request.queries.spell_color, expected);
            route_actor_particles(&mut system, &mut queue);
        } else {
            assert!(queue.is_empty(), "metadata refresh retains the emitter");
            follow_actor_particles(&mut system, &mut frame);
        }
        assert_eq!(system.emitter_count(), 1);
        system.tick(0.2, &EmptyWorld);
        let draws = system.build_draw(&view, &EmptyWorld);
        assert!(!draws.opaque.is_empty());
        assert!(draws.opaque.iter().all(|draw| draw.color == expected));
    }
}

/// Puts the actor at `origin` and lets it take the first tick of a step away from there.
fn step_from(stream: &mut WorldStream, origin: [f32; 3]) {
    let target = [origin[0] + 0.75, origin[1], origin[2] - 0.75];
    for (sequence, position, teleported) in [(2, origin, true), (3, target, false)] {
        stream
            .submit(
                sequence,
                WorldEvent::Actor(ActorEvent::Move(ActorMoveEvent {
                    dimension: 0,
                    runtime_id: 42,
                    position: position.map(Some),
                    position_origin: ActorPositionOrigin::Feet,
                    pitch: None,
                    yaw: None,
                    head_yaw: None,
                    on_ground: None,
                    teleported,
                    force_local_move: false,
                    player_mode: None,
                    source_tick: None,
                    interpolation: Default::default(),
                })),
            )
            .unwrap();
        stream.advance_actor_interpolation_ticks(1);
    }
}

#[test]
fn controller_effects_are_drawn_alike_near_and_far_from_the_origin() {
    for (kind, effect) in [
        ("on the actor", r#"{"effect":"idle"}"#),
        ("on a locator", r#"{"effect":"idle","locator":"tip"}"#),
        (
            "left behind by a locator",
            r#"{"effect":"idle","locator":"tip","bind_to_actor":false}"#,
        ),
    ] {
        let controller = CONTROLLER.replace(r#"{"effect":"idle"}"#, effect);
        // 32-bit positions are 1/128 block apart at the second place.
        let [near, far] = [[0.0, 64.0, 0.0], [100_000.0, 64.0, -100_000.0]].map(|origin| {
            let mut stream = stream_with_animation(&controller, "10");
            step_from(&mut stream, origin);
            let mut system = particle_system(&controller);
            system.set_camera(origin);
            let mut frame = ActorParticleFrame::new(&stream, 0.3);
            let mut queue = Vec::new();
            queue_actor_particles(&mut frame, &mut system, &mut queue);
            route_actor_particles(&mut system, &mut queue);
            follow_actor_particles(&mut system, &mut frame);
            system.tick(0.2, &EmptyWorld);
            let [x, y, z] = origin.map(f64::from);
            let view = ParticleView {
                position: [x, y, z + 4.0],
                right: [1.0, 0.0, 0.0],
                up: [0.0, 1.0, 0.0],
                forward: [0.0, 0.0, -1.0],
                half_diagonal: 1.0,
            };
            let drawn = system.build_draw(&view, &EmptyWorld).opaque[0];
            [0, 1, 2].map(|axis| {
                f64::from(drawn.center_light[axis]) + f64::from(drawn.center_remainder()[axis])
                    - f64::from(origin[axis])
            })
        });
        assert!(near[0] > 0.0, "{kind} moves with the actor: {near:?}");
        let alike = (0..3).all(|axis| (near[axis] - far[axis]).abs() < 1.0e-5);
        assert!(alike, "{kind}: {near:?} {far:?}");
    }
}

/// Samples the same tip on the body and hand, optionally drawing a second layer over the hand.
fn hand_layer_tip(
    view: ParticleView,
    projection: &bevy::camera::Projection,
    hand_fov: f32,
    overlay: Option<[[f32; 4]; 3]>,
) -> ([f32; 3], [f32; 3]) {
    let stream = stream();
    let mut frame = ActorParticleFrame::new(&stream, 0.5);
    let actor = stream.authority().actor(42).unwrap();
    let sample = frame.sample(42);
    let rig = sample.rig.as_ref().unwrap();
    let base = render_model::EntityRigId(rig.rig.0);
    let (_, geometry) = rig.geometry_source().unwrap();
    let geometry = render_model::layer_geometry_rig_id(base, geometry as u32);
    let rows = |x| [[1., 0., 0., x], [0., 1., 0., 0.], [0., 0., 1., 0.]];
    let mut published = render_model::ActorRigRenderFrame {
        instances: Arc::from([render_model::ActorGpuInstance {
            world_from_actor: [[1., 0., 0., 0.], [0., 1., 0., -0.5], [0., 0., 1., -2.]],
            partial_tick: 0.25,
            ..Default::default()
        }]),
        previous_bones: Arc::from([rows(1.)]),
        current_bones: Arc::from([rows(2.)]),
        manifest: Arc::from([render_model::ActorDrawManifestEntry {
            identity: render_model::ActorRenderIdentity {
                session_id: 1,
                dimension: 0,
                runtime_id: render_model::hand::HAND_LAYER_RUNTIME_ID,
                spawn_revision: std::num::NonZeroU64::MIN,
                ingress_sequence: 1,
                source_tick: None,
                movement_revision: 1,
                pose_generation: render_api::PoseGeneration::new(1),
                layer: render_model::ACTOR_LAYER_BODY,
            },
            rig: geometry,
            completed_tick: 1,
            reset_generation: 1,
            route: render_model::ActorRigRoute::Compiled,
            instance_index: 0,
            previous_bone_base: 0,
            current_bone_base: 0,
            bone_count: 1,
        }]),
        ..Default::default()
    };
    if let Some(pose) = overlay {
        let lower = &published.manifest[0];
        let mut upper = lower.clone();
        upper.identity.layer += 1;
        upper.instance_index = 1;
        upper.previous_bone_base = 1;
        upper.current_bone_base = 1;
        published.manifest = Arc::from([lower.clone(), upper]);
        published.instances = Arc::from([published.instances[0]; 2]);
        published.previous_bones = Arc::from([rows(1.), pose]);
        published.current_bones = Arc::from([rows(2.), pose]);
    }
    let mut hand_frame = ActorParticleFrame::new(&stream, 0.5);
    hand_frame.set_hand(&published, view, projection, hand_fov);
    let hand = hand_frame.hand_for(stream.local_player_runtime_id());
    let placed = |hand| {
        sample
            .placement(actor, Some("tip"), 0.5, hand)
            .unwrap()
            .0
            .position
    };
    (placed(None), placed(hand))
}

#[test]
fn hand_layer_locator_tracks_the_drawn_pose_and_projection() {
    let view = ParticleView {
        position: [10., 20., 30.],
        right: [0., 0., 1.],
        up: [0., 1., 0.],
        forward: [1., 0., 0.],
        half_diagonal: 1.,
    };
    let projection = bevy::camera::Projection::Perspective(bevy::camera::PerspectiveProjection {
        fov: 2. * 2_f32.atan(),
        near: render_api::CAMERA_NEAR_PLANE_BLOCKS,
        near_clip_plane: bevy::math::Vec4::new(0., 0., -1., -render_api::CAMERA_NEAR_PLANE_BLOCKS),
        ..Default::default()
    });
    let (body, hand) = hand_layer_tip(view, &projection, std::f32::consts::FRAC_PI_2, None);
    assert_eq!(body, [1., 1., 0.]);
    // Camera-local tip (0.25, 0.5, -2) with world projection twice as wide.
    assert_eq!(hand, [12., 21., 30.5]);
}

#[test]
fn hand_layer_locator_uses_the_topmost_visible_bone() {
    let projection = bevy::camera::Projection::default();
    let view = render_scene::particle_view(
        &bevy::prelude::GlobalTransform::IDENTITY,
        Default::default(),
        &projection,
    );
    let tip = |overlay| hand_layer_tip(view, &projection, std::f32::consts::FRAC_PI_2, overlay).1;
    let lower = tip(None);
    let visible = [[1., 0., 0., 1.5], [0., 1., 0., 0.], [0., 0., 1., 0.]];
    assert!(tip(Some(visible))[0] > lower[0]);
    assert_eq!(tip(Some([[0.; 4]; 3])), lower);
}

#[test]
fn visible_hand_keeps_particle_locators_on_screen_in_a_portal() {
    use bevy::{
        camera::CameraProjection,
        prelude::*,
        window::{CursorOptions, PrimaryWindow},
    };
    use client_presentation::camera::{
        FlyCamera, PortalProgress, first_person_hand_fov, perspective_ref,
    };

    let mut app = App::new();
    app.insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
        1,
    )))
    .init_resource::<Time>()
    .add_plugins(crate::camera::FlyCameraPlugin::default());
    app.world_mut()
        .spawn((Window::default(), CursorOptions::default(), PrimaryWindow));
    app.world_mut()
        .resource_mut::<PortalProgress>()
        .advance(true, 1.0);
    app.update();
    let projection = app
        .world_mut()
        .query_filtered::<&Projection, With<FlyCamera>>()
        .single(app.world())
        .unwrap();
    assert!(matches!(projection, Projection::Custom(_)));
    let hand_fov = first_person_hand_fov(projection).unwrap();
    let view =
        render_scene::particle_view(&GlobalTransform::IDENTITY, Default::default(), projection);
    let (_, anchor) = hand_layer_tip(view, projection, hand_fov, None);
    let clip = projection
        .get_clip_from_view()
        .project_point3(anchor.into());
    let hand_clip = PerspectiveProjection {
        fov: hand_fov,
        aspect_ratio: perspective_ref(projection).unwrap().aspect_ratio,
        ..default()
    }
    .get_clip_from_view()
    .project_point3(Vec3::new(0.25, 0.5, -2.));
    assert!(clip.truncate().abs_diff_eq(hand_clip.truncate(), 1e-5));
}
