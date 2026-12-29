use super::*;

/// Strict-server case: the tick that ends a flight still travelled as one, so the jump that ended
/// it does not stop the sprint. The jump that starts a flight does, one tick later.
#[test]
fn a_flight_toggled_in_water_decides_the_sprint_by_the_travel_of_its_tick() {
    for (was_flying, depth, sprints) in [(true, 20.0, true), (false, 10.9, false)] {
        let intent = ModeIntent {
            can_fly: true,
            flight: FlightAuthority::Mutable(was_flying),
            ..ModeIntent::default()
        };
        let mut tracker = ModeTracker {
            flying: was_flying,
            last_flight: intent.flight,
            fly_countdown: 5,
            sprinting: true,
            ..ModeTracker::default()
        };
        let jump = ModeObservation {
            in_water: true,
            sprinting: true,
            sprint_down: true,
            move_forward: 1.0,
            jump_down: true,
            ..airborne()
        };
        let toggled = tracker.select(intent, jump, &Pool(depth)).unwrap();
        assert_eq!(toggled.flight_request, Some(!was_flying));
        assert!(toggled.sprinting);
        tracker.record_controls(
            sim::MovementInput {
                jumping: true,
                ..Default::default()
            },
            false,
        );
        let next = tracker.select(intent, jump, &Pool(depth)).unwrap();
        assert_eq!(next.sprinting, sprints, "was flying: {was_flying}");
        assert_eq!(next.mode == MovementMode::Swimming, was_flying);
    }
}

/// The sneak follows the flight a jump asks for, in the same tick as its start or stop.
#[test]
fn a_flight_toggle_ends_or_starts_a_held_sneak_in_its_own_tick() {
    for was_flying in [false, true] {
        let intent = ModeIntent {
            can_fly: true,
            flight: FlightAuthority::Mutable(was_flying),
            ..ModeIntent::default()
        };
        let mut tracker = ModeTracker {
            flying: was_flying,
            last_flight: intent.flight,
            fly_countdown: 5,
            sneaking: !was_flying,
            ..ModeTracker::default()
        };
        let toggled = tracker
            .select(
                intent,
                ModeObservation {
                    sneaking: true,
                    jump_down: true,
                    ..airborne()
                },
                &Ceiling(None),
            )
            .unwrap();
        assert_eq!(toggled.flight_request, Some(!was_flying));
        assert_eq!(toggled.sneaking, was_flying);
    }
}

/// The sneak follows the flight a jump asks for even when a fixed ability layer refuses it, and
/// returns to what it was on the next tick.
#[test]
fn a_flight_toggle_a_fixed_layer_refuses_flips_the_held_sneak_for_one_tick() {
    for flying in [false, true] {
        let intent = ModeIntent {
            can_fly: true,
            flight: FlightAuthority::Fixed(flying),
            ..ModeIntent::default()
        };
        let mut tracker = ModeTracker {
            flying,
            last_flight: intent.flight,
            sneaking: !flying,
            ..ModeTracker::default()
        };
        for (jump_down, toggled) in [(true, false), (false, false), (true, true), (false, false)] {
            let choice = tracker
                .select(
                    intent,
                    ModeObservation {
                        sneaking: true,
                        jump_down,
                        ..airborne()
                    },
                    &Ceiling(None),
                )
                .unwrap();
            assert_eq!(choice.flight_request, toggled.then_some(!flying));
            assert_eq!(choice.sneaking, flying == toggled, "fixed flight: {flying}");
            assert_eq!(tracker.flying(), flying);
            tracker.record_controls(
                sim::MovementInput {
                    jumping: jump_down,
                    ..Default::default()
                },
                true,
            );
        }
    }
}
