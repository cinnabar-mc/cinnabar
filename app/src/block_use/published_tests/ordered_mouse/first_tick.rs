//! A click mines its first tick only while Attack is still held when that tick runs.
use super::*;
use protocol::BlockActionKind::{AbortDestroy, PredictDestroy, StartDestroy};

/// Sets the destroy time of the row under the crosshair.
fn place_row(world: &mut World, seconds_to_destroy: f32) {
    let mut custom =
        protocol::CustomBlocks::from_definitions([("fixture:soft", [10, 0, 0].as_slice())]);
    custom.vanilla_blocks = assets::server_defined_blocks()
        .iter()
        .map(|block| block.name.into())
        .collect();
    std::sync::Arc::make_mut(&mut custom.blocks)[0].mining =
        std::sync::Arc::new(protocol::CustomBlockMining {
            seconds_to_destroy,
            ..Default::default()
        });
    let (ids, _) = world
        .resource_mut::<PhysicsCollisionRegistries>()
        .begin_session_custom_blocks(&custom)
        .unwrap();
    let updates = click_aim::ROW
        .map(|position| protocol::BlockUpdateEvent {
            dimension: 0,
            position,
            layer: 0,
            network_id: ids.start,
        })
        .into();
    let mut client = world.resource_mut::<session_world::ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let sequence = stream.committed_sequence() + 1;
    stream
        .submit(sequence, protocol::WorldEvent::BlockUpdates(updates))
        .unwrap();
    test_time::eventually("one-tick block commit", || {
        stream.poll([4.5, 2.620_01, 8.5], 0);
        stream.committed_sequence() >= sequence
    });
}

/// Every start, break and abort sent while `frames` run, each given its length and Attack edges.
fn sent(walking: bool, frames: &[(u64, &[ButtonState])]) -> Vec<i32> {
    let (mut world, mut captured) = click_aim::turning_fixture(false);
    place_row(&mut world, 0.01);
    if walking {
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);
    }
    let settle: [(u64, &[ButtonState]); 4] = [(50, &[]); 4];
    for &(millis, states) in settle.iter().chain(frames).chain(&settle) {
        click_aim::frame(&mut world, millis, [180.0, 5.0], MouseButton::Left, states);
    }
    captured
        .drain()
        .iter()
        .flat_map(protocol::test_support::packets::input_block_actions)
        .map(|(action, ..)| action)
        .filter(|action| {
            [StartDestroy, PredictDestroy, AbortDestroy]
                .map(protocol::BlockActionKind::wire_value)
                .contains(action)
        })
        .collect()
}

/// Another held key keeps the release waiting behind the start, and must not hide it.
#[test]
fn a_click_released_before_its_first_tick_earns_no_progress() {
    use ButtonState::{Pressed, Released};
    let [start, breaks, abort] =
        [StartDestroy, PredictDestroy, AbortDestroy].map(protocol::BlockActionKind::wire_value);
    for walking in [false, true] {
        for frames in [
            [(10, &[Pressed][..]), (50, &[Released][..])],
            [(10, &[Pressed]), (100, &[Released])],
            [(10, &[]), (50, &[Pressed, Released])],
        ] {
            assert_eq!(
                sent(walking, &frames),
                [start, abort],
                "walking {walking}: {frames:?}"
            );
        }
        for frames in [
            [(10, &[Pressed][..]), (50, &[][..])],
            [(10, &[]), (50, &[Pressed])],
        ] {
            let sent = sent(walking, &frames);
            assert_eq!(sent[..2], [start, breaks], "walking {walking}: {frames:?}");
        }
    }
}

/// A press that joins a completed tick still waiting to be sent sees its own release too.
#[test]
fn a_click_on_an_unsent_tick_mines_it_only_while_held() {
    let kinds = [StartDestroy, PredictDestroy].map(protocol::BlockActionKind::wire_value);
    let released = [ButtonState::Pressed, ButtonState::Released];
    for (states, breaks) in [(&released[..1], true), (&released[..], false)] {
        let (mut world, mut captured) = click_aim::turning_fixture(false);
        place_row(&mut world, 0.01);
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);
        let aim = [180.0, 5.0];
        for _ in 0..4 {
            click_aim::frame(&mut world, 50, aim, MouseButton::Left, &[]);
        }
        captured.drain();
        let next = world.resource::<MovementTicker>().completed_tick() + 1;
        attack_progress_tests::ticks(&mut world, next, next + 1);
        click_aim::frame(&mut world, 1, aim, MouseButton::Left, states);
        let sent: Vec<_> = captured
            .drain()
            .iter()
            .flat_map(protocol::test_support::packets::input_block_actions)
            .map(|(action, ..)| action)
            .filter(|action| kinds.contains(action))
            .collect();
        assert_eq!(sent, kinds[..1 + usize::from(breaks)], "{states:?}");
    }
}

const AIM: [f32; 2] = [180.0, 5.0];

/// Presses Attack between ticks and returns the last tick before the press.
fn press_with_effect(
    seconds: f32,
    effect: protocol_ids::Effect,
    duration: i32,
) -> (World, client_session::CapturedPackets, u64) {
    let (mut world, mut captured) = click_aim::turning_fixture(false);
    place_row(&mut world, seconds);
    for _ in 0..4 {
        click_aim::frame(&mut world, 50, AIM, MouseButton::Left, &[]);
    }
    captured.drain();
    let before = world.resource::<MovementTicker>().completed_tick();
    let mut effects = world.resource_mut::<LocalMovementEffectTimeline>();
    effects.begin_session(7);
    effects.apply(
        7,
        1,
        protocol::ActorEffectEvent {
            dimension: 0,
            actor_runtime_id: 1,
            action: protocol::ActorEffectAction::Add,
            effect_id: effect.wire_value(),
            amplifier: 0,
            particles: false,
            ambient: false,
            duration_ticks: duration,
            tick: before,
        },
    );
    click_aim::frame(
        &mut world,
        10,
        AIM,
        MouseButton::Left,
        &[ButtonState::Pressed],
    );
    (world, captured, before)
}

/// Reads the aimed block from the local collision view after a frame.
fn target_is_air(world: &World) -> bool {
    let client = world.resource::<session_world::ClientWorld>();
    let stream = client.stream().unwrap();
    sim::PaletteWorld::new(
        stream.collision_store(),
        world
            .resource::<PhysicsCollisionRegistries>()
            .registry(stream.network_id_mode()),
        stream.current_dimension(),
        Default::default(),
    )
    .is_air(click_aim::ROW[2])
    .unwrap()
}

/// Returns the ticks carrying a predicted break relative to the last tick before the press.
fn break_ticks(
    seconds: f32,
    effect: protocol_ids::Effect,
    duration: i32,
    catch_up: bool,
) -> Vec<u64> {
    let (mut world, mut captured, before) = press_with_effect(seconds, effect, duration);
    let frames: &[u64] = if catch_up { &[100, 50] } else { &[50, 50, 50] };
    let mut ticks = Vec::new();
    assert!(!target_is_air(&world));
    for &millis in frames {
        click_aim::frame(&mut world, millis, AIM, MouseButton::Left, &[]);
        for packet in captured.drain() {
            for position in protocol::test_support::packets::predicted_block_breaks(&packet) {
                assert_eq!(position, click_aim::ROW[2]);
                let sample = protocol::player_auth_input_trace_sample(&packet).unwrap();
                ticks.push(sample.tick - before);
            }
        }
        assert_eq!(
            target_is_air(&world),
            !ticks.is_empty(),
            "{effect:?}, break ticks {ticks:?}"
        );
    }
    ticks
}

/// Fatigue still slows the last tick of its duration, even if two ticks run in one frame.
#[test]
fn mining_fatigue_expires_after_the_destroy_step() {
    for catch_up in [false, true] {
        assert_eq!(
            break_ticks(0.01, protocol_ids::Effect::MiningFatigue, 1, catch_up),
            [2]
        );
        assert_eq!(
            break_ticks(0.037, protocol_ids::Effect::MiningFatigue, 2, catch_up),
            [3]
        );
    }
}

/// A boost counts through its final tick, including a tick that only adds partial progress.
#[test]
fn mining_boosts_expire_after_the_destroy_step() {
    for effect in [
        protocol_ids::Effect::Haste,
        protocol_ids::Effect::ConduitPower,
    ] {
        for catch_up in [false, true] {
            assert_eq!(break_ticks(0.04, effect, 1, catch_up), [1]);
            assert_eq!(break_ticks(0.08, effect, 1, catch_up), [2]);
            // This block needs both ticks boosted to finish on the second tick.
            assert_eq!(break_ticks(0.09, effect, 1, catch_up), [3]);
            assert_eq!(break_ticks(0.09, effect, 2, catch_up), [2]);
        }
    }
}

/// Interaction admission can resume after the movement frame's effect history has cleared.
#[test]
fn queued_mining_keeps_fatigue_across_frames() {
    let (mut world, mut captured, before) =
        press_with_effect(0.01, protocol_ids::Effect::MiningFatigue, 1);
    world
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(50));
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
    assert_eq!(
        world.resource::<MovementTicker>().completed_tick(),
        before + 1
    );
    // Admit that tick in a new frame with no further movement.
    click_aim::frame(&mut world, 1, AIM, MouseButton::Left, &[]);
    assert_eq!(
        world
            .resource::<LocalMovementEffectTimeline>()
            .recent_tick_count(),
        0
    );
    let starts: Vec<_> = captured
        .drain()
        .iter()
        .flat_map(protocol::test_support::packets::input_block_actions)
        .map(|(kind, ..)| kind)
        .collect();
    assert_eq!(starts, [StartDestroy.wire_value()]);
    assert!(!target_is_air(&world));
    click_aim::frame(&mut world, 50, AIM, MouseButton::Left, &[]);
    let breaks: Vec<_> = captured
        .drain()
        .iter()
        .flat_map(protocol::test_support::packets::predicted_block_breaks)
        .collect();
    assert_eq!(breaks, [click_aim::ROW[2]]);
    assert!(target_is_air(&world));
}
