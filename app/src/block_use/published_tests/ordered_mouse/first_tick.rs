//! A click mines its first tick only while Attack is still held when that tick runs.
use super::*;
use protocol::BlockActionKind::{AbortDestroy, PredictDestroy, StartDestroy};

/// Replaces the fixture's row with a session block that any tool mines in one tick.
fn place_one_tick_row(world: &mut World) {
    let mut custom =
        protocol::CustomBlocks::from_definitions([("fixture:soft", [10, 0, 0].as_slice())]);
    custom.vanilla_blocks = assets::server_defined_blocks()
        .iter()
        .map(|block| block.name.into())
        .collect();
    std::sync::Arc::make_mut(&mut custom.blocks)[0].mining =
        std::sync::Arc::new(protocol::CustomBlockMining {
            seconds_to_destroy: 0.01,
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
    place_one_tick_row(&mut world);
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
        place_one_tick_row(&mut world);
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
