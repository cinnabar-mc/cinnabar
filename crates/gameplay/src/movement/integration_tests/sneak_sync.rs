use super::*;
use crate::movement::{LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocomotionState};

#[test]
fn touch_flight_keeps_held_descend_through_input_suspension() {
    use client_world::game_mode_capabilities::FlightAuthority;
    use semantic_input::ActionPhase;

    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = LocomotionState::default();
    let mut effects = LocalMovementEffectTimeline::default();
    let mut speed = LocalMovementSpeedAuthority::default();
    let step = |active, held, pressed, released| {
        let mut frame = speed_frame(ActionPhase::default());
        frame.active = active;
        frame.input_authority_released = !active;
        frame.input_mode = PlayerInputMode::Touch;
        frame.facts.can_fly = true;
        frame.facts.flight = FlightAuthority::Mutable(true);
        frame.sneak = ActionPhase {
            held,
            pressed,
            released,
        };
        frame
    };

    let inputs = [
        step(true, false, false, false),
        step(true, true, true, false),
        step(false, false, false, false),
        step(true, true, false, false),
        step(true, false, false, true),
        step(true, true, true, false),
    ];
    let flags = inputs.map(|frame| {
        assert!(locals.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
        ticker.pending_snapshots().last().unwrap().flags
    });
    assert_eq!(
        flags.map(|flags| flags.bits() & PlayerInputFlags::STOP_FLYING.bits() != 0),
        [false, false, false, false, false, true]
    );
    assert_eq!(
        flags.map(|flags| flags.bits() & PlayerInputFlags::CHANGE_HEIGHT.bits() != 0),
        [false, true, true, true, false, true]
    );
}

#[test]
fn touch_flight_does_not_count_a_released_crouch_latch() {
    use client_world::game_mode_capabilities::FlightAuthority;
    use semantic_input::ActionPhase;

    for server_takeoff in [true, false] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = LocomotionState::default();
        let mut effects = LocalMovementEffectTimeline::default();
        let mut speed = LocalMovementSpeedAuthority::default();
        let tap = ActionPhase {
            held: true,
            pressed: true,
            released: false,
        };
        let up = ActionPhase::default();
        let mut advance = |ticks: u64, jump, sneak, flying| {
            let mut frame = speed_frame(up);
            frame.delta = Duration::from_millis(50 * ticks);
            frame.input_mode = PlayerInputMode::Touch;
            frame.toggle_sneak = true;
            frame.jump = jump;
            frame.sneak = sneak;
            frame.facts.can_fly = true;
            frame.facts.flight = FlightAuthority::Mutable(flying);
            assert!(locals.advance(
                frame,
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1)
            ));
            let tick = physics.state().unwrap().tick;
            (
                physics.sample_at(tick).unwrap().clone(),
                ticker.pending_snapshots().last().unwrap().flags,
            )
        };

        advance(1, up, tap, false);
        let (latched, _) = advance(
            1,
            up,
            ActionPhase {
                released: true,
                ..up
            },
            false,
        );
        assert!(latched.input.sneak_down && !latched.input.sneak.held);

        let (_, entering_flags) = if server_takeoff {
            advance(1, up, up, true)
        } else {
            advance(1, tap, up, false);
            advance(1, up, up, false);
            advance(2, tap, up, false)
        };
        advance(1, up, up, server_takeoff);
        let (first, first_flags) = advance(1, up, tap, server_takeoff);
        assert_eq!(
            first.processed.mode,
            sim::MovementMode::Flying,
            "server_takeoff={server_takeoff}"
        );
        assert!(entering_flags.bits() & PlayerInputFlags::CHANGE_HEIGHT.bits() == 0);
        assert!(first_flags.bits() & PlayerInputFlags::CHANGE_HEIGHT.bits() != 0);
        advance(1, up, up, server_takeoff);
        let (_, second_flags) = advance(1, up, tap, server_takeoff);
        assert!(second_flags.bits() & PlayerInputFlags::STOP_FLYING.bits() != 0);
    }
}

/// Server stance updates must preserve local intent and send the corrective action once.
#[test]
fn server_sneak_updates_preserve_controls_and_correct_the_next_input() {
    for toggle in [false, true] {
        for sneaking in [false, true] {
            let (mut physics, mut ticker) = walked_physics(0);
            let mut locals = LocomotionState::default();
            let mut effects = LocalMovementEffectTimeline::default();
            let mut speed = LocalMovementSpeedAuthority::default();
            let frame = |delta, pressed, released| {
                let mut frame = speed_frame(Default::default());
                frame.delta = delta;
                frame.toggle_sneak = toggle;
                frame.sneak = semantic_input::ActionPhase {
                    pressed,
                    held: pressed || (sneaking && !toggle),
                    released,
                };
                frame
            };
            assert!(locals.advance(
                frame(Duration::from_millis(50), sneaking, false),
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1),
            ));
            physics.apply_server_movement_flags(0, flags(|flags| flags.sneaking = Some(!sneaking)));
            assert!(locals.advance(
                frame(Duration::ZERO, false, sneaking && toggle),
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1),
            ));
            assert!(locals.advance(
                frame(Duration::from_millis(100), false, false),
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1),
            ));
            let action = if sneaking {
                PlayerInputFlags::START_SNEAKING
            } else {
                PlayerInputFlags::STOP_SNEAKING
            };
            for tick in [102, 103] {
                let sample = physics.sample_at(tick).unwrap();
                assert_eq!(
                    sample.input.sneak_down, sneaking,
                    "toggle={toggle}, tick={tick}"
                );
                assert_eq!(sample.processed.sneaking, sneaking);
                assert_eq!(sample.input.sneak.held, sneaking && !toggle);
                assert!(!sample.input.sneak.pressed);
                let snapshot = &ticker.pending_snapshots()[(tick - 101) as usize];
                assert_eq!(snapshot.flags.bits() & action.bits() != 0, tick == 102);
            }
            let expected = ticker.pending_snapshots()[1..].to_vec();
            reconcile_timeline_rewind(&mut ticker, &mut physics, 101, &VersionedFloor(1)).unwrap();
            assert_eq!(ticker.pending_snapshots(), expected);

            if toggle {
                assert!(locals.advance(
                    frame(Duration::from_millis(50), true, false),
                    &mut physics,
                    &mut ticker,
                    &mut effects,
                    &mut speed,
                    &VersionedFloor(1),
                ));
                assert_eq!(physics.sample_at(104).unwrap().input.sneak_down, !sneaking);
            }
        }
    }
}

/// Metadata leaves queued actions intact and only later local changes add new actions.
#[test]
fn server_sneak_updates_preserve_queued_start_and_stop_actions() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = LocomotionState::default();
    let mut effects = LocalMovementEffectTimeline::default();
    let mut speed = LocalMovementSpeedAuthority::default();
    let frame = |held, changed| {
        let mut frame = speed_frame(Default::default());
        frame.sneak = semantic_input::ActionPhase {
            held,
            pressed: held && changed,
            released: !held && changed,
        };
        frame
    };
    assert!(locals.advance(
        frame(true, true),
        &mut physics,
        &mut ticker,
        &mut effects,
        &mut speed,
        &VersionedFloor(1),
    ));
    assert!(matches!(
        flush_player_auth_inputs(&mut ticker, 4, Some(evidence_context()), |_, _| Err("full")),
        Err(MovementSendError::Transport("full")),
    ));
    for (held, server) in [
        (false, Some(false)),
        (true, Some(true)),
        (true, None),
        (false, None),
        (true, None),
    ] {
        if let Some(sneaking) = server {
            physics.apply_server_movement_flags(0, flags(|flags| flags.sneaking = Some(sneaking)));
        }
        assert!(locals.advance(
            frame(held, server.is_some()),
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &VersionedFloor(1),
        ));
    }
    let expected: Vec<_> = ticker
        .pending_snapshots()
        .into_iter()
        .zip([
            PlayerInputFlags::START_SNEAKING,
            PlayerInputFlags::NONE,
            PlayerInputFlags::NONE,
            PlayerInputFlags::NONE,
            PlayerInputFlags::STOP_SNEAKING,
            PlayerInputFlags::START_SNEAKING,
        ])
        .map(|(mut snapshot, action)| {
            snapshot.flags = snapshot.flags.with_mask(
                PlayerInputFlags::START_SNEAKING | PlayerInputFlags::STOP_SNEAKING,
                false,
            ) | action;
            protocol::player_auth_input(snapshot).unwrap()
        })
        .collect();
    let mut sent = Vec::new();
    let mut identities = Vec::new();
    assert_eq!(
        flush_player_auth_inputs(
            &mut ticker,
            8,
            Some(evidence_context()),
            |identity, packet| {
                identities.push(identity);
                sent.push(packet);
                Ok::<_, &str>(())
            }
        )
        .unwrap(),
        6,
    );
    for identity in identities {
        assert!(ticker.acknowledge_physics_send(identity));
    }
    assert_eq!(ticker.pending_count(), 0);
    assert_eq!(sent, expected);
}
