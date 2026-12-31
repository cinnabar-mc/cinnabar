//! Cape composition consumes the body's controller visibility after equipment inheritance.
use super::*;
use assets::{RuntimeAssets, RuntimeEntityAssets};
use protocol::{ActorEvent, ActorKind, ActorSpawnEvent, WorldBootstrap, WorldEvent};

#[path = "worn_category_tests.rs"]
mod worn_categories;

/// Supplies original body/cape sources and an optional visibility controller for layer fixtures.
fn fixture_files(controlled: bool) -> Vec<(Box<str>, Vec<u8>)> {
    let geometry = serde_json::json!({
        "format_version":"1.12.0", "minecraft:geometry":[
            {"description":{"identifier":"geometry.fixture","texture_width":64,"texture_height":32},
             "bones":[{"name":"body","pivot":[0,24,0],
                 "cubes":[{"origin":[-4,12,-2],"size":[8,12,4],"uv":[0,0]}]},
                 {"name":"cape","parent":"body","pivot":[0,24,3]}]},
            {"description":{"identifier":assets::CAPE_GEOMETRY_IDENTIFIER,"texture_width":64,"texture_height":32},
             "bones":[{"name":"body","pivot":[0,24,0]},
                 {"name":"cape","parent":"body","pivot":[0,24,3],
                  "cubes":[{"origin":[-5,8,3],"size":[10,16,1],"uv":[0,0]}]}]}
        ]
    });
    let mut controller = serde_json::json!({
        "geometry":"Geometry.default", "materials":[{"*":"Material.default"}],
        "textures":["Texture.default"]
    });
    if controlled {
        controller["part_visibility"] = serde_json::json!([{"cape":"!query.is_sneaking"}]);
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 32, image::Rgba([180, 80, 20, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    vec![
        ("textures/fixture.png".into(), png.into_inner()),
        ("entity/player.json".into(), br#"{"format_version":"1.10.0","minecraft:client_entity":{"description":{
            "identifier":"minecraft:player","materials":{"default":"entity_alphatest"},
            "textures":{"default":"textures/fixture"},"geometry":{"default":"geometry.fixture"},
            "render_controllers":["controller.render.fixture"]}}}"#.to_vec()),
        ("models/entity/fixture.json".into(), serde_json::to_vec(&geometry).unwrap()),
        ("render_controllers/fixture.json".into(), serde_json::to_vec(&serde_json::json!({
            "format_version":"1.8.0", "render_controllers":{"controller.render.fixture":controller}
        })).unwrap()),
    ]
}

/// Compiles an original body, cape and optional sneaking-dependent visibility controller.
pub(super) fn fixture(controlled: bool) -> Arc<RuntimeEntityAssets> {
    let pack = pack_entity_compiler::compile_actor_pack(fixture_files(controlled))
        .unwrap()
        .unwrap();
    Arc::new(RuntimeEntityAssets::from_compiled(pack.entities).unwrap())
}

/// Publishes an original player profile and spawn into the same stream used by layer assembly.
pub(super) fn stream(entities: Arc<RuntimeEntityAssets>) -> WorldStream {
    let mut stream = WorldStream::new_with_asset_sets(
        WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        Arc::new(RuntimeAssets::diagnostic()),
        entities,
        [0.0; 3],
        None,
    );
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::PlayerList(protocol::PlayerListUpdateEvent {
                entries: Arc::from([protocol::PlayerListEntry::Add {
                    uuid: [2; 16],
                    unique_id: 2,
                    username: "fixture".into(),
                    xuid: "".into(),
                    verified: true,
                    skin: protocol::PlayerSkin::Standard(render_api::StandardSkin {
                        width: 64,
                        height: 64,
                        rgba8: vec![255; 64 * 64 * 4].into(),
                        geometry: None,
                        cape: Some(render_api::CapeImage {
                            width: 64,
                            height: 32,
                            rgba8: [50, 180, 90, 255].repeat(64 * 32).into(),
                        }),
                    }),
                }]),
            })),
        )
        .unwrap();
    spawn_player(&mut stream, 2);
    stream.prepare_actor_appearance_fixture();
    stream
}

/// Adds a player with a matching profile UUID when one is available.
fn spawn_player(stream: &mut WorldStream, id: u8) {
    spawn_actor(
        stream,
        id,
        ActorKind::Player {
            uuid: [id; 16],
            username: "fixture".into(),
        },
    );
}

/// Adds an actor at the origin before applying interpolated motion.
fn spawn_actor(stream: &mut WorldStream, id: u8, kind: ActorKind) {
    stream
        .submit(
            stream.committed_sequence() + 1,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: id.into(),
                runtime_id: id.into(),
                kind,
                position: [0.0; 3],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
}

/// Starts a three-tick translation and turn, optionally changing altitude.
fn move_actor(stream: &mut WorldStream, id: u64, y: Option<f32>) {
    stream
        .submit(
            stream.committed_sequence() + 1,
            WorldEvent::Actor(ActorEvent::Move(protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: id,
                position: [Some(0.75), y, None],
                position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                pitch: None,
                yaw: Some(45.0),
                head_yaw: Some(45.0),
                on_ground: Some(true),
                teleported: false,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: protocol::ActorInterpolation {
                    ticks: 3,
                    force_completion: false,
                },
            })),
        )
        .unwrap();
}

#[test]
fn moving_scaled_pack_entity_replays_from_the_start_of_its_turn() {
    let mut stream = stream(fixture(false));
    let mut files = fixture_files(false);
    let identifier = "fixture:hover";
    let (_, entity) = files
        .iter_mut()
        .find(|(path, _)| path.as_ref() == "entity/player.json")
        .unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(entity).unwrap();
    let description = &mut json["minecraft:client_entity"]["description"];
    description["identifier"] = identifier.into();
    description["scripts"] = serde_json::json!({"scale": "1.5"});
    *entity = serde_json::to_vec(&json).unwrap();
    let pack = pack_entity_compiler::compile_actor_pack(files)
        .unwrap()
        .unwrap();
    let entities = Arc::new(RuntimeEntityAssets::from_compiled(pack.entities).unwrap());
    let ids = (0..entities.rig_geometries().len() as u32).collect();
    stream.set_pack_entities(Some((entities, ids)));
    spawn_actor(
        &mut stream,
        3,
        ActorKind::Entity {
            identifier: identifier.into(),
        },
    );
    stream.advance_actor_interpolation_ticks(12);
    move_actor(&mut stream, 3, Some(0.6));
    stream.advance_actor_interpolation_ticks(1);
    let authority = stream.authority();
    let mut frame = authority.actor_render_frame(0.25);
    let actor = authority.actor(3).unwrap();
    let rig = frame.sample_rig_scale(authority.actor_rig(3).unwrap());
    assert_eq!(rig.scale, 1.5);
    let draw = |alpha| {
        crate::presentation::actors::actor_rig_presentation(&rig, actor, None, alpha)
            .unwrap()
            .submission
    };
    let mut batch = crate::presentation::actors::ActorPresentationBatch::default();
    batch.submissions.push(draw(0.25));
    let mut pending = commit::PendingActorPublication::new(batch, 0.25, 0);
    pending.capture_placements(&stream, &mut frame, &Default::default());
    let start = draw(0.0);
    let basis = pending.bases[&start.input.identity];
    assert_eq!(basis.rows, start.world_from_actor);
    assert_eq!(basis.remainder, start.position_remainder);
    let [x, y, _, yaw, anchor] = basis.motion;
    assert_eq!(anchor, 0.0);
    assert!(x > 0.0 && y > 0.0 && yaw > 0.0);
    assert!((yaw - (rig.body_yaw - rig.previous_body_yaw).to_radians()).abs() < 1e-5);
}

#[test]
fn replay_preserves_small_turns_and_uses_the_live_shortest_arc() {
    use crate::presentation::actors::placement_rate;
    let mut world = stream(fixture(false));
    world.advance_actor_interpolation_ticks(1);
    let authority = world.authority();
    let mut actor = authority.actor(2).unwrap().clone();
    let mut rig = authority.actor_rig(2).unwrap();
    rig.previous_body_yaw = 0.0;
    // One representable step at the 180-degree offset used to wrap yaw.
    rig.body_yaw = 180.0_f32.next_up() - 180.0;
    assert_eq!(
        placement_rate(&rig, &actor).unwrap()[3],
        rig.body_yaw.to_radians()
    );
    rig.previous_body_yaw = 170.0;
    rig.body_yaw = -170.0;
    assert_eq!(
        placement_rate(&rig, &actor).unwrap()[3],
        20.0_f32.to_radians()
    );
    actor.status.predicted_render_yaw = Some(45.0);
    assert_eq!(placement_rate(&rig, &actor).unwrap()[3], 0.0);
    actor.status.predicted_render_yaw = None;
    rig.placement_frame = assets::placement::EntityPlacementFrame::Provisional {
        placement: assets::placement::ActorYawFrame::Absolute,
        target_rotation: assets::placement::ActorYawFrame::Body,
    };
    assert_eq!(placement_rate(&rig, &actor).unwrap()[3], 0.0);
}

#[test]
fn moving_players_and_matching_layers_get_tick_bases_without_crowd_retention() {
    let mut stream = stream(fixture(false));
    spawn_player(&mut stream, 3);
    stream.prepare_actor_appearance_fixture();
    stream.advance_actor_interpolation_ticks(12);
    for id in [2, 3] {
        move_actor(&mut stream, id, None);
    }
    stream.advance_actor_interpolation_ticks(1);
    let authority = stream.authority();
    let mut batch = crate::presentation::actors::ActorPresentationBatch::default();
    for id in [2, 3] {
        let rig = authority.actor_rig(id).unwrap();
        let body = crate::presentation::actors::actor_rig_presentation(
            &rig,
            authority.actor(id).unwrap(),
            None,
            0.25,
        )
        .unwrap();
        batch.submissions.push(body.submission);
    }
    let mut cape = batch.submissions[0].clone();
    cape.input.identity.layer = crate::presentation::cape::ACTOR_LAYER_CAPE;
    batch.submissions.push(cape.clone());
    cape.input.identity.layer = crate::presentation::equipment::LAYER_MAIN_HAND;
    cape.world_from_actor[0][3] += 1.0;
    batch.submissions.push(cape);
    let mut pending = commit::PendingActorPublication::new(batch, 0.25, 0);
    let mut frame = authority.actor_render_frame(0.25);
    pending.capture_placements(&stream, &mut frame, &Default::default());
    assert_eq!(pending.bases.len(), 3);
    for draw in &pending.batch.submissions[..3] {
        let basis = pending.bases[&draw.input.identity];
        assert_eq!(basis.motion[4], 0.0);
        assert_ne!(basis.motion[0], 0.0);
        assert_eq!(
            basis.rows[0][3] + 0.25 * basis.motion[0],
            draw.world_from_actor[0][3]
        );
    }
}

/// Reuses publication caches across controller changes and repeated draws of each sampled tick.
fn check_visibility(controlled: bool) {
    let entities = fixture(controlled);
    let mut stream = stream(Arc::clone(&entities));
    let mut state = ActorFrameState::default();
    let cape = match &stream.authority().actor_player_profile(2).unwrap().skin {
        protocol::PlayerSkin::Standard(skin) => skin.cape.clone().unwrap(),
        _ => unreachable!(),
    };
    let (_, preparation) = state.cape_state.rig(Some(&entities)).unwrap();
    preparation.request(&cape);
    preparation.submit();
    preparation.finish_fixture_batch();
    let mut scene = ActorRenderScene::default();
    for (step, sneaking) in [false, true, false, true, false].into_iter().enumerate() {
        stream
            .submit(
                3 + step as u64,
                WorldEvent::Actor(ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                    runtime_id: 2,
                    dimension: 0,
                    tick: step as u64,
                    metadata: Arc::from([protocol::ActorMetadata {
                        key: protocol_ids::ActorDataKey::Flags.wire_value(),
                        value: protocol::ActorMetadataValue::Flags(if sneaking {
                            1 << protocol_ids::ActorFlag::Sneaking.wire_value()
                        } else {
                            0
                        }),
                    }]),
                    properties: Arc::from([]),
                })),
            )
            .unwrap();
        stream.advance_actor_interpolation_ticks(1);
        let authority = stream.authority();
        let rig = authority.actor_rig(2).unwrap();
        let cape_index = rig
            .bone_names
            .iter()
            .position(|name| name.as_ref() == "cape")
            .unwrap();
        assert_eq!(
            rig.render[0].hidden_bones.contains(&(cape_index as u32)),
            controlled && sneaking
        );
        let body = crate::presentation::actors::actor_rig_presentation(
            &rig,
            authority.actor(2).unwrap(),
            None,
            1.0,
        )
        .unwrap();
        let original = Arc::clone(&body.submission.input.current_bones);
        let mut frame = authority.actor_render_frame(1.0);
        let mut previous: Option<(
            render_model::ActorRigRenderInput,
            render_model::ActorRigRenderInput,
        )> = None;
        for _ in 0..2 {
            state.layer_poses.begin_frame();
            let mut batch = crate::presentation::actors::select_actor_presentations(
                2,
                true,
                Some(body.clone()),
                [],
            );
            layers::attach(
                &mut batch,
                Some(&stream),
                Some(&mut frame),
                layers::LayerPoses {
                    local_runtime_id: 2,
                    local_equipment: &Default::default(),
                    java_posed: &mut Default::default(),
                    combat_visuals: render_api::DEFAULT_COMBAT_VISUALS,
                    local_emote_pose: None,
                    remote_emote_poses: &Default::default(),
                    native_body_sampled: false,
                    local_coverage: false,
                    remote_skin_layers: &Default::default(),
                    native_pose: &state.java_hand.native_pose,
                },
                layers::LayerCaches {
                    java_poses: &mut Default::default(),
                    equipment: None,
                    remote_equipment: &mut Default::default(),
                    layer_poses: &mut state.layer_poses,
                    cape_state: &mut state.cape_state,
                    skin_layers: &mut state.skin_layers,
                    skin_rigs: &mut state.skin_rigs,
                    profiler: None,
                },
                &Default::default(),
                Some(&entities),
                &mut scene,
                (1.0, 0.05, None),
                &mut Vec::new(),
            );
            let body = batch
                .submissions
                .iter()
                .find(|draw| draw.input.identity.layer == render_model::ACTOR_LAYER_BODY)
                .unwrap();
            let cape = batch
                .submissions
                .iter()
                .find(|draw| {
                    draw.input.identity.layer == crate::presentation::cape::ACTOR_LAYER_CAPE
                })
                .unwrap();
            let expected = if controlled && sneaking { 0.0 } else { 1.0 };
            assert_eq!(
                body.input.current_bones[cape_index].translation_scale[3],
                expected
            );
            assert_eq!(
                cape.input.current_bones[1].translation_scale[3], expected,
                "cape visibility must follow its body controller"
            );
            assert_eq!(body.input.current_bones[0].translation_scale[3], 1.0);
            assert_eq!(
                original[cape_index].translation_scale[3], 1.0,
                "masking must not mutate inherited poses"
            );
            if let Some((last_body, last_cape)) = previous {
                assert_eq!(body.input, last_body);
                assert_eq!(cape.input, last_cape);
                assert!(Arc::ptr_eq(
                    &cape.input.current_bones,
                    &last_cape.current_bones
                ));
                assert!(Arc::ptr_eq(
                    &cape.input.previous_bones,
                    &last_cape.previous_bones
                ));
            }
            previous = Some((body.input.clone(), cape.input.clone()));
        }
    }
}

#[test]
fn bedrock_cape_follows_controller_visibility_toggles() {
    check_visibility(true);
}

#[test]
fn ordinary_bedrock_cape_stays_visible_while_sneaking() {
    check_visibility(false);
}
