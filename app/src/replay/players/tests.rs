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
