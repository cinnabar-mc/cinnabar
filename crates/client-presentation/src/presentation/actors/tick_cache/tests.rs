use std::sync::Arc;

use assets::{RuntimeAssets, RuntimeEntityAssets};
use client_world::WorldAuthority;
use protocol::{
    ActorEvent, ActorKind, ActorMoveEvent, ActorPositionOrigin, ActorSpawnEvent, PlayerListEntry,
    PlayerListUpdateEvent, PlayerSkin, WorldBootstrap, WorldEvent,
};
use render_api::StandardSkin;
use render_model::ActorArtworkPages;

use super::super::{
    PoseConversions, actor_rig_presentation, actor_rig_presentation_cached,
    entity_rig_presentation, entity_rig_presentation_cached,
};

const PLAYER: u64 = 2;
const MOB: u64 = 3;

#[test]
fn unevaluated_animated_pose_is_not_published() {
    let mut world = world();
    let artwork = ActorArtworkPages::default();
    let mut poses = PoseConversions::default();
    for off_screen_tick in [false, true] {
        if off_screen_tick {
            world.set_actor_animation_view(Some(actor_animation::ActorAnimationView {
                planes: [[-1.0, 0.0, 0.0, -10.0]; 6],
                camera: [0.0, 64.0, 0.0],
                player_distance: 100.0,
                entity_radius: 72.0,
            }));
            world.advance_actor_interpolation_frame(1);
        }
        let rig = world.actor_rig(MOB).unwrap();
        let actor = world.actor(MOB).unwrap();
        assert!(entity_rig_presentation(&rig, actor, &artwork, 0.0).is_none());
        let geometry_only = actor_animation::ActorRigSnapshot {
            fallback: assets::EntityRigFallback::GeometryOnly,
            ..rig
        };
        assert!(entity_rig_presentation(&geometry_only, actor, &artwork, 0.0).is_some());
        poses.begin_frame();
        assert!(
            entity_rig_presentation_cached(&rig, actor, &artwork, 0.0, Some(&mut poses)).is_none()
        );
    }
    world.set_actor_animation_view(None);
    world.advance_actor_interpolation_frame(0);
    let rig = world.actor_rig(MOB).unwrap();
    assert!(
        entity_rig_presentation_cached(
            &rig,
            world.actor(MOB).unwrap(),
            &artwork,
            0.0,
            Some(&mut poses),
        )
        .is_some()
    );
}

#[test]
fn first_zero_tick_pose_produces_a_renderable_submission() {
    let mut world = world();
    world.advance_actor_interpolation_frame(0);
    let rig = world.actor_rig(MOB).unwrap();
    assert_eq!(rig.completed_tick, 0);
    let presentation = entity_rig_presentation(
        &rig,
        world.actor(MOB).unwrap(),
        &ActorArtworkPages::default(),
        0.0,
    )
    .expect("initial evaluated pose must draw before a simulation tick");
    assert!(presentation.submission.input.identity.is_exact());
    assert_eq!(presentation.submission.input.completed_tick, 0);
}

#[test]
fn unchanged_off_screen_initial_rigs_allocate_nothing_between_ticks() {
    let mut world = world();
    world.set_actor_animation_view(Some(actor_animation::ActorAnimationView {
        planes: [[-1.0, 0.0, 0.0, -10.0]; 6],
        camera: [0.0, 64.0, 0.0],
        player_distance: 100.0,
        entity_radius: 72.0,
    }));
    world.advance_actor_interpolation_frame(1);
    world.advance_actor_interpolation_frame(0);
    let before = test_alloc::thread_allocations();
    world.advance_actor_interpolation_frame(0);
    assert_eq!(test_alloc::thread_allocations(), before);
}

/// A player and a mob whose bodies swing every tick, so each tick has a new pose.
fn world() -> WorldAuthority {
    let entity = |identifier: &str| {
        format!(
            r#"{{"format_version":"1.10.0","minecraft:client_entity":{{"description":{{"identifier":"{identifier}","materials":{{"default":"entity"}},"textures":{{"default":"textures/entity/test"}},"geometry":{{"default":"geometry.test"}},"animations":{{"swing":"animation.test.swing"}},"scripts":{{"animate":["swing"]}},"render_controllers":["controller.render.test"]}}}}}}"#
        )
    };
    let geometry = br#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.test","texture_width":64,"texture_height":64},"bones":[{"name":"body","pivot":[0,0,0],"cubes":[{"origin":[-4,0,-4],"size":[8,8,8],"uv":[0,0]}]}]}]}"#;
    let animation = br#"{"format_version":"1.8.0","animations":{"animation.test.swing":{"loop":true,"animation_length":1,"bones":{"body":{"rotation":["query.life_time * 90",0,0]}}}}}"#;
    let controller = br#"{"format_version":"1.8.0","render_controllers":{"controller.render.test":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"]}}}"#;
    let compiled = pack_entity_compiler::compile_entity_pack(vec![
        (
            "entity/player.json".into(),
            entity("minecraft:player").into_bytes(),
        ),
        (
            "entity/mob.json".into(),
            entity("minecraft:test_mob").into_bytes(),
        ),
        ("models/entity/test.geo.json".into(), geometry.to_vec()),
        ("animations/test.animation.json".into(), animation.to_vec()),
        ("render_controllers/test.json".into(), controller.to_vec()),
    ])
    .unwrap()
    .unwrap();
    let mut world = WorldAuthority::new(
        WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0, 64.0, 0.0],
            world_spawn_position: [0, 64, 0],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        },
        Arc::new(RuntimeAssets::diagnostic()),
        Some(Arc::new(
            RuntimeEntityAssets::from_compiled(compiled.assets).unwrap(),
        )),
        [0.0, 64.0, 0.0],
        None,
    );
    let mut sequence = 0;
    let mut apply = |world: &mut WorldAuthority, event| {
        sequence += 1;
        world.apply_ordered_event(event, Some(sequence)).unwrap();
    };
    apply(&mut world, profile(1));
    for (runtime_id, kind) in [
        (
            PLAYER,
            ActorKind::Player {
                uuid: [PLAYER as u8; 16],
                username: "cached".into(),
            },
        ),
        (
            MOB,
            ActorKind::Entity {
                identifier: "minecraft:test_mob".into(),
            },
        ),
    ] {
        apply(
            &mut world,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: runtime_id as i64,
                runtime_id,
                kind,
                position: [runtime_id as f32, 64.0, 4.0],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 30.0,
                head_yaw: 30.0,
                body_yaw: 30.0,
                held_item: Default::default(),
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        );
    }
    world
}

/// The player's profile, wearing a skin of uniform `shade`.
fn profile(shade: u8) -> WorldEvent {
    WorldEvent::Actor(ActorEvent::PlayerList(PlayerListUpdateEvent {
        entries: Arc::from([PlayerListEntry::Add {
            uuid: [PLAYER as u8; 16],
            unique_id: PLAYER as i64,
            username: "cached".into(),
            verified: true,
            xuid: "".into(),
            skin: PlayerSkin::Standard(StandardSkin {
                width: render_model::STANDARD_SKIN_SIDE as u32,
                height: render_model::STANDARD_SKIN_SIDE as u32,
                rgba8: vec![shade; render_model::STANDARD_SKIN_BYTES].into(),
                cape: None,
                geometry: None,
            }),
        }]),
    }))
}

fn step(runtime_id: u64, x: f32, yaw: f32) -> WorldEvent {
    WorldEvent::Actor(ActorEvent::Move(ActorMoveEvent {
        dimension: 0,
        runtime_id,
        position: [Some(x), None, None],
        position_origin: ActorPositionOrigin::Feet,
        pitch: None,
        yaw: Some(yaw),
        head_yaw: Some(yaw + 20.0),
        on_ground: Some(true),
        teleported: false,
        force_local_move: false,
        player_mode: None,
        source_tick: None,
        interpolation: Default::default(),
    }))
}

/// Every frame of a tick reuses one presentation and re-places it, matching an uncached build
/// exactly; a new tick or a newly published skin rebuilds it.
#[test]
fn frames_between_ticks_only_re_place_the_tick_presentation() {
    let mut world = world();
    let artwork = ActorArtworkPages::default();
    let mut poses = PoseConversions::default();
    let mut sequence = 100;
    let mut last_player = None;
    for tick in 0..4 {
        world.advance_actor_interpolation_frame(1);
        let builds = poses.presentation_builds();
        let mut transforms = Vec::new();
        for (frame, partial_tick) in [0.0, 0.3, 0.6, 0.9].into_iter().enumerate() {
            poses.begin_frame();
            if frame == 2 {
                // Movement packets between ticks change the frame's identity, not its pose.
                for runtime_id in [PLAYER, MOB] {
                    sequence += 1;
                    let x = tick as f32 + runtime_id as f32 + 0.5;
                    world
                        .apply_ordered_event(
                            step(runtime_id, x, 40.0 + tick as f32),
                            Some(sequence),
                        )
                        .unwrap();
                }
            }
            let rig = world.actor_rig(PLAYER).unwrap();
            let actor = world.actor(PLAYER).unwrap();
            let profile = world.actor_player_profile(PLAYER);
            let cached =
                actor_rig_presentation_cached(&rig, actor, profile, partial_tick, &mut poses)
                    .unwrap();
            let fresh = actor_rig_presentation(&rig, actor, profile, partial_tick).unwrap();
            assert_eq!(
                format!("{cached:?}"),
                format!("{fresh:?}"),
                "tick {tick} frame {frame}"
            );
            transforms.push(cached.submission.world_from_actor);
            last_player = Some(cached);

            let rig = world.actor_rig(MOB).unwrap();
            let actor = world.actor(MOB).unwrap();
            let cached = entity_rig_presentation_cached(
                &rig,
                actor,
                &artwork,
                partial_tick,
                Some(&mut poses),
            )
            .unwrap();
            let fresh = entity_rig_presentation(&rig, actor, &artwork, partial_tick).unwrap();
            assert_eq!(
                format!("{cached:?}"),
                format!("{fresh:?}"),
                "tick {tick} frame {frame}"
            );
        }
        assert_eq!(
            poses.presentation_builds(),
            builds + 2,
            "one build per rig per tick"
        );
        transforms.dedup();
        if tick > 0 {
            assert!(transforms.len() > 1, "a walking body moves between frames");
        }
    }

    // A profile change retains the ready skin until the next simulation tick.
    let before = poses.presentation_builds();
    world
        .apply_ordered_event(profile(9), Some(sequence + 1))
        .unwrap();
    poses.begin_frame();
    let rig = world.actor_rig(PLAYER).unwrap();
    let actor = world.actor(PLAYER).unwrap();
    let profile = world.actor_player_profile(PLAYER);
    let cached = actor_rig_presentation_cached(&rig, actor, profile, 0.5, &mut poses).unwrap();
    assert_eq!(poses.presentation_builds(), before);
    assert_eq!(cached.skin_rgba8, last_player.as_ref().unwrap().skin_rgba8);

    world.advance_actor_interpolation_frame(1);
    poses.begin_frame();
    let rig = world.actor_rig(PLAYER).unwrap();
    let actor = world.actor(PLAYER).unwrap();
    let profile = world.actor_player_profile(PLAYER);
    let cached = actor_rig_presentation_cached(&rig, actor, profile, 0.5, &mut poses).unwrap();
    let fresh = actor_rig_presentation(&rig, actor, profile, 0.5).unwrap();
    assert_eq!(poses.presentation_builds(), before + 1);
    assert_eq!(format!("{cached:?}"), format!("{fresh:?}"));
    assert_ne!(cached.skin_rgba8, last_player.unwrap().skin_rgba8);
}

/// A departed player's skin pixels go once a frame passes without drawing them.
#[test]
fn an_undrawn_presentation_releases_its_skin() {
    let mut world = world();
    world.advance_actor_interpolation_frame(1);
    let rig = world.actor_rig(PLAYER).unwrap();
    let actor = world.actor(PLAYER).unwrap();
    let profile = world.actor_player_profile(PLAYER).unwrap();
    let PlayerSkin::Standard(skin) = &profile.skin else {
        panic!("the fixture player wears a skin")
    };
    let owners = || Arc::strong_count(skin.rgba8.pixels());
    let before = owners();
    let mut poses = PoseConversions::default();
    poses.begin_frame();
    drop(actor_rig_presentation_cached(&rig, actor, Some(profile), 0.5, &mut poses).unwrap());
    poses.begin_frame();
    assert!(owners() > before, "the next frame may reuse it");
    poses.begin_frame();
    assert_eq!(owners(), before);
}

#[test]
fn identical_sampled_endpoints_share_one_conversion_until_motion_changes() {
    use actor_animation::BoneTransform;
    let bone = BoneTransform {
        rotation: [0., 0., 0., 1.],
        translation_scale: [16., 32., 48., 1.],
        axis_scale: [1.; 3],
    };
    let previous: Arc<[BoneTransform]> = Arc::from([bone]);
    let current: Arc<[BoneTransform]> = Arc::from([bone]);
    assert!(!Arc::ptr_eq(&previous, &current));
    let mut poses = PoseConversions::default();
    let first = poses
        .convert_sampled(PLAYER, [&previous, &current])
        .unwrap();
    assert!(Arc::ptr_eq(&first[0], &first[1]));
    assert_eq!(first[0][0].translation_scale, [1., 2., 3., 1.]);
    let copied = Arc::from([bone]);
    let resampled = poses.convert_sampled(PLAYER, [&copied, &copied]).unwrap();
    assert!(Arc::ptr_eq(&first[0], &resampled[0]));
    assert!(Arc::ptr_eq(&first[1], &resampled[1]));

    for _ in 0..=super::POSE_RETENTION_FRAMES {
        poses.begin_frame();
        let repeated = poses
            .convert_sampled(PLAYER, [&previous, &current])
            .unwrap();
        assert!(Arc::ptr_eq(&first[0], &repeated[0]));
        assert!(Arc::ptr_eq(&first[1], &repeated[1]));
    }

    let mut moved = bone;
    moved.axis_scale[2] = 1.0 + f32::EPSILON;
    let next = Arc::from([moved]);
    let advanced = poses.convert_sampled(PLAYER, [&current, &next]).unwrap();
    assert!(Arc::ptr_eq(&advanced[0], &first[1]));
    assert_eq!(advanced[1], super::convert_bones(&next).unwrap());
    assert!(!Arc::ptr_eq(&advanced[0], &advanced[1]));
}

#[test]
fn delayed_sweeps_release_each_sample_on_its_first_expired_frame() {
    let mut poses = PoseConversions::default();
    let sample = |poses: &mut PoseConversions, id| {
        let source = Arc::from([actor_animation::BoneTransform::default()]);
        poses.convert_sampled(id, [&source, &source]).unwrap();
        Arc::downgrade(&source)
    };
    poses.begin_frame();
    let first = sample(&mut poses, PLAYER);
    poses.begin_frame();
    let second = sample(&mut poses, MOB);
    for _ in 1..super::POSE_RETENTION_FRAMES {
        poses.begin_frame();
    }
    assert!(first.upgrade().is_some());
    poses.begin_frame();
    assert!(first.upgrade().is_none());
    assert!(second.upgrade().is_some());
    poses.begin_frame();
    assert!(second.upgrade().is_none());
}

#[test]
fn recomposed_crowd_endpoints_reuse_last_ticks_conversion_in_any_order() {
    let sample = |id: u64, tick: u32| {
        Arc::<[actor_animation::BoneTransform]>::from([actor_animation::BoneTransform {
            translation_scale: [id as f32, tick as f32, 0.0, 1.0],
            ..Default::default()
        }])
    };
    let mut poses = PoseConversions::default();
    poses.begin_frame();
    let first: Vec<_> = (1..=30)
        .map(|id| {
            poses
                .convert_sampled(id, [&sample(id, 0), &sample(id, 1)])
                .unwrap()
        })
        .collect();
    poses.begin_frame();
    for id in (1..=30).rev() {
        let previous = sample(id, 1);
        let current = sample(id, 2);
        let pair = poses.convert_sampled(id, [&previous, &current]).unwrap();
        assert!(Arc::ptr_eq(&pair[0], &first[id as usize - 1][1]));
        assert_eq!(pair[0], super::convert_bones(&previous).unwrap());
        assert_eq!(pair[1], super::convert_bones(&current).unwrap());
    }
}

#[test]
fn separately_sampled_bones_preserve_signed_zero_and_reject_nonfinite_values() {
    let mut bone = actor_animation::BoneTransform::default();
    let current = Arc::from([bone]);
    bone.rotation[0] = -0.0;
    let previous = Arc::from([bone]);
    let mut poses = PoseConversions::default();
    let pair = poses
        .convert_sampled(PLAYER, [&previous, &current])
        .unwrap();
    assert_eq!(pair[0][0].rotation[0].to_bits(), (-0.0_f32).to_bits());
    assert_eq!(pair[1][0].rotation[0].to_bits(), 0.0_f32.to_bits());

    bone.translation_scale[1] = f32::NAN;
    let invalid = Arc::from([bone]);
    assert!(
        poses
            .convert_sampled(PLAYER, [&invalid, &current])
            .is_none()
    );
    let recovered = poses
        .convert_sampled(PLAYER, [&previous, &current])
        .unwrap();
    assert!(Arc::ptr_eq(&pair[0], &recovered[0]));
}
