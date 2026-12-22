use super::*;
use protocol::{ActorEvent, ActorKind, ActorSpawnEvent, WorldBootstrap, WorldEvent};

const STEP: Duration = Duration::from_millis(50);

fn moved(x: f32, yaw: f32, swing: f32) -> Motion {
    Motion {
        position: [x, 64.0, 0.0],
        yaw,
        swing,
        scale: 1.0,
        ..Motion::default()
    }
}

#[test]
fn players_turn_the_short_way_and_finish_a_swing_forwards() {
    let middle = moved(1.0, 170.0, 0.8).interpolate(moved(2.0, -170.0, 0.0), STEP, 0.5);
    assert_eq!(middle.position[0], 1.5);
    assert_eq!(middle.yaw, 180.0);
    assert!((middle.swing - 0.9).abs() < 1e-6);
}

#[test]
fn a_teleport_waits_at_its_start_and_then_arrives() {
    let (from, to) = (moved(0.0, 0.0, 0.0), moved(100.0, 0.0, 0.0));
    assert_eq!(from.interpolate(to, STEP, 0.99).position[0], 0.0);
    assert_eq!(from.interpolate(to, STEP, 1.0).position[0], 100.0);
}

fn crowd(count: u64) -> WorldStream {
    let mut stream = WorldStream::new(WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: 0,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    for index in 0..count {
        spawn(&mut stream, index + 1, index + 10, index as f32 * 0.25);
    }
    stream
}

fn spawn(stream: &mut WorldStream, sequence: u64, runtime_id: u64, x: f32) {
    stream
        .submit(
            sequence,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: -(runtime_id as i64),
                runtime_id,
                kind: ActorKind::Player {
                    uuid: u128::from(runtime_id).to_le_bytes(),
                    username: "Somebody".into(),
                },
                position: [x, 0.0, 0.0],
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

fn moment(stream: &WorldStream, at: Duration, x: f32) -> Moment<'_> {
    Moment {
        at,
        stream,
        partial_tick: 1.0,
        camera: [x, 0.0, 0.0],
        recorder: None,
    }
}

fn numbers(frames: &[PlayerFrame]) -> Vec<u32> {
    let mut numbers: Vec<_> = frames.iter().map(|frame| frame.player).collect();
    numbers.sort_unstable();
    numbers
}

#[test]
fn a_crowd_keeps_the_players_it_already_follows_as_the_camera_moves() {
    let stream = crowd(100);
    let mut capture = PlayerCapture::default();
    let first = capture.sample(&moment(&stream, Duration::ZERO, 0.0));
    assert_eq!(first.len(), MAX_NEARBY);
    assert!(first.iter().all(|frame| frame.motion.position[0] < 16.0));
    let second = capture.sample(&moment(&stream, STEP, 25.0));
    assert_eq!(numbers(&second), numbers(&first));
    let gone = capture.sample(&moment(&stream, STEP * 2, 1_000.0));
    assert!(gone.is_empty());
}

#[test]
fn a_clip_never_numbers_more_players_than_it_holds_and_reuses_forgotten_numbers() {
    let stream = crowd(400);
    let mut capture = PlayerCapture::default();
    let mut seen = std::collections::BTreeSet::new();
    for step in 0..8 {
        let at = STEP * step * 2;
        let camera = step as f32 * 1_000.0;
        capture.sample(&moment(&stream, at, camera));
        let near = capture.sample(&moment(&stream, at + STEP, step as f32 * 14.0));
        seen.extend(numbers(&near));
    }
    assert!(seen.len() < MAX_PLAYERS);
    assert!(
        seen.iter()
            .all(|number| (1..MAX_PLAYERS as u32).contains(number))
    );
    let later = WINDOW * 3;
    let frames = capture.sample(&moment(&stream, later, 99.0));
    assert_eq!(frames.len(), MAX_NEARBY);
}

#[test]
fn an_unchanged_look_is_shared_between_samples() {
    let stream = crowd(1);
    let mut capture = PlayerCapture::default();
    let [first, second] =
        [Duration::ZERO, STEP].map(|at| capture.sample(&moment(&stream, at, 0.0)).remove(0));
    assert!(Arc::ptr_eq(&first.look, &second.look));
}

#[test]
fn every_vanilla_trim_is_recorded() {
    let registry = protocol::vanilla_item_registry();
    let templates = registry.iter().filter_map(|entry| {
        entry
            .identifier
            .strip_suffix("_armor_trim_smithing_template")
    });
    let mut count = 0;
    for pattern in templates {
        assert!(
            assets::item::trim::is_vanilla("minecraft:resin", pattern),
            "{pattern}"
        );
        count += 1;
    }
    assert!(count > 0);
    assert!(!assets::item::trim::is_vanilla("Somebody", "sentry"));
    assert!(!assets::item::trim::is_vanilla("gold", "Somebody"));
}

fn caped(shade: u8) -> PlayerSkin {
    PlayerSkin::Standard(StandardSkin {
        width: 512,
        height: 512,
        rgba8: vec![shade; 512 * 512 * 4].into(),
        cape: Some(render_api::CapeImage {
            width: 1024,
            height: 512,
            rgba8: vec![shade; 1024 * 512 * 4].into(),
        }),
        geometry: None,
    })
}

/// The pixels a window's samples keep allocated.
fn retained(window: &std::collections::VecDeque<(Duration, PlayerFrame)>) -> usize {
    let mut rasters = BTreeMap::new();
    for skin in window
        .iter()
        .filter_map(|(_, frame)| frame.look.skin.as_ref())
    {
        rasters.insert(skin.rgba8.as_ptr(), skin.rgba8.len());
        let cape = skin.cape.as_ref().unwrap();
        rasters.insert(cape.rgba8.as_ptr(), cape.rgba8.len());
    }
    rasters.values().sum()
}

#[test]
fn a_player_changing_skins_all_the_time_cannot_outgrow_a_clip() {
    const CHANGES: u8 = 60;
    let mut stream = crowd(0);
    let uuid = 10_u128.to_le_bytes();
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::PlayerList(protocol::PlayerListUpdateEvent {
                entries: Arc::from([protocol::PlayerListEntry::Add {
                    uuid,
                    unique_id: -10,
                    username: "Somebody".into(),
                    verified: true,
                    xuid: "".into(),
                    skin: caped(0),
                }]),
            })),
        )
        .unwrap();
    spawn(&mut stream, 2, 10, 0.0);
    let mut capture = PlayerCapture::default();
    let mut window = std::collections::VecDeque::new();
    let mut shades = std::collections::BTreeSet::new();
    for change in 0..CHANGES * 2 {
        let skin = caped(change);
        stream
            .submit(
                u64::from(change) + 3,
                WorldEvent::Actor(ActorEvent::Skin { uuid, skin }),
            )
            .unwrap();
        stream.take_committed_controls();
        stream.take_committed_ui();
        stream.take_committed_audio();
        let at = WINDOW * u32::from(change) / u32::from(CHANGES);
        window.retain(|(taken, _): &(Duration, PlayerFrame)| at - *taken <= WINDOW);
        let frame = capture.sample(&moment(&stream, at, 0.0)).remove(0);
        shades.insert(frame.look.skin.as_ref().unwrap().rgba8[0]);
        window.push_back((at, frame));
        assert!(retained(&window) <= MAX_SKIN_BYTES, "after {change}");
    }
    assert!(shades.first() == Some(&0) && shades.last() > Some(&CHANGES));
}

#[test]
fn a_look_past_the_skin_budget_is_still_shared_between_samples() {
    let mut capture = PlayerCapture::default();
    let PlayerSkin::Standard(skin) = caped(1) else {
        unreachable!()
    };
    let held: Vec<_> = std::iter::from_fn(|| capture.skins.hold(&skin)).collect();
    assert_eq!(held.len(), MAX_SKIN_BYTES / skin_bytes(&skin));
    let lifetime = ActorLifetimeId {
        session_id: 1,
        dimension: 0,
        runtime_id: 10,
        spawn_revision: 1,
    };
    let mut follow = |at| {
        capture.skins.release();
        capture
            .follow(
                at,
                lifetime,
                1,
                moved(0.0, 0.0, 0.0),
                Some(&skin),
                Default::default(),
            )
            .unwrap()
            .look
    };
    let [first, second] = [Duration::ZERO, STEP].map(&mut follow);
    assert!(first.skin.is_none() && Arc::ptr_eq(&first, &second));
    drop(held);
    assert_eq!(follow(STEP * 2).skin.as_deref(), Some(&skin));
}
