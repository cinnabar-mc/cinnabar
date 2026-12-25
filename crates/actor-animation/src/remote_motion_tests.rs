use super::query::wrap_degrees;
use super::*;

#[test]
fn remote_player_turns_leave_bedrock_and_java_walk_cycles_idle() {
    let actor = TestActor {
        kind: ActorKind::Player {
            uuid: [1; 16],
            username: "Player".into(),
        },
        ..Default::default()
    };
    let mut actors = HashMap::from([(actor.runtime_id, actor)]);
    let mut store = ActorAnimationStore::with_assets(
        crate::test_support::counting_random_assets_for("minecraft:player"),
    );
    store.insert(1, 0, &actors[&1]);
    for (yaw, head_yaw) in [
        (0.0, 30.0),
        (0.0, 120.0),
        (90.0, 120.0),
        (179.0, 179.0),
        (-179.0, -179.0),
        (-90.0, -90.0),
    ] {
        let actor = actors.get_mut(&1).unwrap();
        actor.yaw = yaw;
        actor.head_yaw = head_yaw;
        store.advance_tick(&actors, None, None, true, true, |_| {
            ActorTickContext::default()
        });
        let state = store.rigs.values().next().unwrap();
        let input = state.history.back().unwrap();
        assert_eq!(input.position_delta, [0.0; 3]);
        assert_eq!(input.move_speed, 0.0, "Bedrock speed at yaw {yaw}");
        assert_eq!(input.distance_moved, 0.0, "Bedrock distance at yaw {yaw}");
        assert_eq!(input.walk_distance, 0.0);
        let rig = store.get(1).unwrap();
        assert_eq!(rig.java.limb_amount, [0.0; 2], "Java amount at yaw {yaw}");
        assert_eq!(rig.java.limb_swing, [0.0; 2], "Java phase at yaw {yaw}");
    }
    let rig = store.get(1).unwrap();
    assert_ne!(rig.body_yaw, 0.0);
    assert_ne!(rig.java.body_yaw[1], 0.0);

    actors.get_mut(&1).unwrap().position[0] = 0.2;
    store.advance_tick(&actors, None, None, true, true, |_| {
        ActorTickContext::default()
    });
    let state = store.rigs.values().next().unwrap();
    let input = state.history.back().unwrap();
    assert!(input.move_speed > 0.0);
    assert!(input.distance_moved > 0.0);
    assert!(input.walk_distance > 0.0);
    let rig = store.get(1).unwrap();
    assert!(rig.java.limb_amount[1] > 0.0);
    assert!(rig.java.limb_swing[1] > 0.0);
}

/// Boats are not mobs: a standing boat faces its new rotation at once, with no body-turn lag.
#[test]
fn boats_face_their_rotation_without_mob_body_lag() {
    let actor = TestActor {
        kind: ActorKind::Entity {
            identifier: assets::facts::VanillaEntity::Boat.identifier().into(),
        },
        ..Default::default()
    };
    let mut actors = HashMap::from([(actor.runtime_id, actor)]);
    let mut store =
        ActorAnimationStore::with_assets(crate::test_support::counting_random_assets_for(
            assets::facts::VanillaEntity::Boat.identifier(),
        ));
    store.insert(1, 0, &actors[&1]);
    for yaw in [150.0, -170.0, 20.0] {
        actors.get_mut(&1).unwrap().yaw = yaw;
        store.advance_tick(&actors, None, None, true, true, |_| {
            ActorTickContext::default()
        });
        assert_eq!(store.get(1).unwrap().body_yaw, yaw);
    }
}

/// A player rig without installed resources isolates the seat's body-turn policy.
fn seated_player() -> (HashMap<u64, TestActor>, ActorAnimationStore) {
    let actor = TestActor {
        kind: ActorKind::Player {
            uuid: [1; 16],
            username: "Rider".into(),
        },
        ..Default::default()
    };
    let actors = HashMap::from([(actor.runtime_id, actor)]);
    let mut store = ActorAnimationStore::with_assets(
        crate::test_support::counting_random_assets_for("minecraft:player"),
    );
    store.insert(1, 0, &actors[&1]);
    (actors, store)
}

/// One uninterrupted unlocked ride can turn the torso without starting a walk cycle.
#[test]
fn seated_players_follow_look_without_a_rotation_lock() {
    for is_local in [false, true] {
        let (mut actors, mut store) = seated_player();
        for head_yaw in [90.0, -90.0, 170.0, -170.0] {
            let actor = actors.get_mut(&1).unwrap();
            // Remote placement may retain the mount's facing while head updates keep arriving.
            actor.yaw = if is_local { head_yaw } else { 0.0 };
            actor.head_yaw = head_yaw;
            store.advance_tick(&actors, None, is_local.then_some(1), true, true, |_| {
                ActorTickContext {
                    is_local,
                    is_riding: true,
                    ..Default::default()
                }
            });
            let rig = store.get(1).unwrap();
            assert!(
                wrap_degrees(head_yaw - rig.body_yaw).abs() < 90.0,
                "local={is_local}, look={head_yaw}, body={}",
                rig.body_yaw
            );
            let input = store.rigs.values().next().unwrap().history.back().unwrap();
            assert_eq!(input.position_delta, [0.0; 3]);
            assert_eq!(input.move_speed, 0.0);
            assert_eq!(input.distance_moved, 0.0);
            assert!(rig.java.riding);
        }
    }
}

/// An explicit seat-facing constraint still wins over the player's changing look.
#[test]
fn seated_players_keep_an_explicit_body_rotation_lock() {
    let (mut actors, mut store) = seated_player();
    for head_yaw in [90.0, -90.0, 170.0, -170.0] {
        let actor = actors.get_mut(&1).unwrap();
        actor.yaw = head_yaw;
        actor.head_yaw = head_yaw;
        store.advance_tick(&actors, None, None, true, true, |_| ActorTickContext {
            is_riding: true,
            seat_facing: Some(30.0),
            ..Default::default()
        });
        assert_eq!(store.get(1).unwrap().body_yaw, 30.0);
    }
}

/// A hurt remote player strides half again as hard in Bedrock modes; Java 1.7 limbs keep their own
/// rule. Leaving the ground changes neither, since vanilla never learns of a remote held jump.
#[test]
fn remote_hurt_scales_only_the_bedrock_stride_and_airtime_scales_nothing() {
    let walk = |hurt_time, on_ground| {
        let mut actor = TestActor {
            kind: ActorKind::Player {
                uuid: [1; 16],
                username: "Player".into(),
            },
            on_ground: Some(on_ground),
            ..Default::default()
        };
        actor.status.hurt_time = hurt_time;
        let mut actors = HashMap::from([(actor.runtime_id, actor)]);
        let mut store = ActorAnimationStore::with_assets(
            crate::test_support::counting_random_assets_for("minecraft:player"),
        );
        store.insert(1, 0, &actors[&1]);
        for _ in 0..10 {
            actors.get_mut(&1).unwrap().position[0] += 0.3;
            store.advance_tick(&actors, None, None, true, true, |_| {
                ActorTickContext::default()
            });
        }
        let java = store.get(1).unwrap().java;
        let motion = store.rigs.values().next().unwrap().motion;
        (motion.speed, java.limb_swing, java.limb_amount)
    };
    let steady = walk(0, true);
    assert!(steady.0 > 0.0);
    assert_eq!(walk(0, false), steady);
    let hurt = walk(5, true);
    assert!(
        (hurt.0 - 1.5 * steady.0).abs() < 1.0e-4,
        "{hurt:?} vs {steady:?}"
    );
    assert_eq!((hurt.1, hurt.2), (steady.1, steady.2));
}

/// Another player answers motion queries from velocity, which the engine's glide turn also reads.
/// The local player and other actors answer from displacement.
#[test]
fn only_other_players_answer_motion_queries_from_velocity() {
    let player = || ActorKind::Player {
        uuid: [1; 16],
        username: "Glider".into(),
    };
    let boat = assets::facts::VanillaEntity::Boat.identifier();
    let step = [0.2, -0.4, 0.0];
    let pushed = [0.1, -0.3, 0.0];
    for (kind, identifier, is_local, velocity, expected) in [
        (player(), "minecraft:player", false, [0.0; 3], [0.0; 3]),
        (player(), "minecraft:player", false, pushed, pushed),
        (player(), "minecraft:player", true, [0.0; 3], step),
        (
            ActorKind::Entity {
                identifier: boat.into(),
            },
            boat,
            false,
            [0.0; 3],
            step,
        ),
    ] {
        let mut actor = TestActor {
            kind,
            ..Default::default()
        };
        actor.status.native_velocity = velocity;
        let mut actors = HashMap::from([(actor.runtime_id, actor)]);
        let mut store = ActorAnimationStore::with_assets(
            crate::test_support::counting_random_assets_for(identifier),
        );
        store.insert(1, 0, &actors[&1]);
        for position in [[0.0; 3], step] {
            actors.get_mut(&1).unwrap().position = position;
            store.advance_tick(&actors, None, is_local.then_some(1), true, true, |_| {
                ActorTickContext {
                    is_local,
                    ..Default::default()
                }
            });
        }
        let input = store.rigs.values().next().unwrap().history.back().unwrap();
        assert_eq!(input.position_delta, step, "{identifier} local={is_local}");
        assert_eq!(
            input.queried_motion, expected,
            "{identifier} local={is_local}"
        );
    }
}
