use super::*;

fn store() -> ActorStore {
    let ActorEvent::Spawn(mut event) = tests::spawn(7, 70) else {
        unreachable!();
    };
    event.position = [0.0; 3];
    event.velocity = [0.25, -0.5, 0.0];
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, ActorEvent::Spawn(event));
    store
}

fn movement(x: Option<f32>, tick: Option<u64>, teleported: bool) -> ActorEvent {
    ActorEvent::Move(ActorMoveEvent {
        dimension: 0,
        runtime_id: 7,
        position: [x, None, None],
        position_origin: ActorPositionOrigin::Feet,
        pitch: None,
        yaw: Some(10.0),
        head_yaw: None,
        on_ground: Some(false),
        teleported,
        force_local_move: false,
        player_mode: None,
        source_tick: tick,
        interpolation: Default::default(),
    })
}

#[test]
fn native_animation_velocity_keeps_motion_separate_from_derived_query_speed() {
    let mut store = store();
    assert_eq!(store.get(7).unwrap().native_velocity(), [0.25, -0.5, 0.0]);
    store.apply(1, 2, movement(Some(0.25), None, false));
    let actor = store.get(7).unwrap();
    assert_eq!(actor.velocity, [5.0, 0.0, 0.0]);
    assert_eq!(actor.native_velocity(), [0.25, -0.5, 0.0]);
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(7).unwrap().native_velocity(), [0.0; 3]);
    assert_eq!(store.get(7).unwrap().velocity, [5.0, 0.0, 0.0]);

    store.apply_motion(
        3,
        protocol::ActorMotionEvent {
            actor_runtime_id: 7,
            motion: [0.3, -0.4, 0.0],
            tick: 1,
        },
    );
    assert_eq!(store.get(7).unwrap().native_velocity(), [0.3, -0.4, 0.0]);
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(7).unwrap().native_velocity(), [0.0; 3]);
}

#[test]
fn final_interpolation_tick_clears_native_velocity_until_new_motion_arrives() {
    let mut store = store();
    store.apply(1, 2, movement(Some(1.0), Some(10), false));
    store.advance_interpolation_ticks(2);
    assert_eq!(store.get(7).unwrap().interpolation_ticks_remaining, 1);
    let motion = protocol::ActorMotionEvent {
        actor_runtime_id: 7,
        motion: [0.3, -0.4, 0.0],
        tick: 1,
    };
    store.apply_motion(3, motion);
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(7).unwrap().interpolation_ticks_remaining, 0);
    assert_eq!(store.get(7).unwrap().native_velocity(), [0.0; 3]);
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(7).unwrap().native_velocity(), [0.0; 3]);
    store.apply_motion(4, motion);
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(7).unwrap().native_velocity(), [0.3, -0.4, 0.0]);
}

#[test]
fn derived_velocity_decays_after_move_updates_stop() {
    let mut store = store();
    store.apply(1, 2, movement(Some(0.25), None, false));
    assert_eq!(store.get(7).unwrap().velocity, [5.0, 0.0, 0.0]);
    // Fresh moves each tick keep the derived velocity alive.
    for sequence in 3..=15_u64 {
        store.advance_interpolation_ticks(1);
        store.apply(
            1,
            sequence,
            movement(Some(0.25 + sequence as f32 * 0.01), None, false),
        );
    }
    assert_ne!(store.get(7).unwrap().velocity, [0.0; 3]);
    // Once updates stop, the stale value decays to zero.
    store.advance_interpolation_ticks(20);
    assert_eq!(store.get(7).unwrap().velocity, [0.0; 3]);
}

#[test]
fn derived_velocity_holds_until_interpolation_owes_no_more_targets() {
    let mut store = store();
    let mut event = movement(Some(1.0), Some(10), false);
    if let ActorEvent::Move(movement) = &mut event {
        movement.interpolation.ticks = 1_000;
    }
    store.apply(1, 2, event);
    assert_eq!(store.get(7).unwrap().velocity, [20.0, 0.0, 0.0]);
    // Idle far past the decay window, but interpolation still owes ticks.
    store.advance_interpolation_ticks(30);
    assert_eq!(store.get(7).unwrap().velocity, [20.0, 0.0, 0.0]);
    // Once interpolation completes and updates stay absent, it decays.
    store.advance_interpolation_ticks(1_100);
    assert_eq!(store.get(7).unwrap().velocity, [0.0; 3]);
}

#[test]
fn forced_completion_motion_still_decays_once_it_lands() {
    let mut store = store();
    let mut event = movement(Some(1.0), Some(10), false);
    if let ActorEvent::Move(movement) = &mut event {
        movement.interpolation.ticks = 3;
        movement.interpolation.force_completion = true;
    }
    store.apply(1, 2, event);
    assert_eq!(store.get(7).unwrap().velocity, [20.0, 0.0, 0.0]);
    // `must_complete` outlives the landed target; it is not a queued target.
    store.advance_interpolation_ticks(30);
    assert_eq!(store.get(7).unwrap().velocity, [0.0; 3]);
}

#[test]
fn rotation_only_updates_do_not_pin_stale_velocity() {
    let mut store = store();
    store.apply(1, 2, movement(Some(1.0), Some(10), false));
    store.advance_interpolation_ticks(10);
    // Position-less deltas keep restarting interpolation without moving the actor.
    for sequence in 3..=22_u64 {
        store.apply(1, sequence, movement(None, None, false));
        store.advance_interpolation_ticks(1);
    }
    assert_eq!(store.get(7).unwrap().velocity, [0.0; 3]);
}

#[test]
fn direct_position_teleport_preserves_native_motion_but_zeroes_derived_speed() {
    let mut store = store();
    store.apply(1, 2, movement(Some(100.0), None, true));
    assert_eq!(store.get(7).unwrap().velocity, [0.0; 3]);
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(7).unwrap().native_velocity(), [0.25, -0.5, 0.0]);
}
