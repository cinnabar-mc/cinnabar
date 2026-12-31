use super::*;

fn region(hit_id: u16) -> TouchControlRegion {
    TouchControlRegion {
        hit_id,
        bounds: TouchBounds {
            min: [0.1, 0.6],
            max: [0.3, 1.0],
        },
        can_look: true,
    }
}

fn look() -> TouchControlRegion {
    TouchControlRegion {
        hit_id: touch::LOOK_SURFACE,
        bounds: TouchBounds {
            min: [0.0; 2],
            max: [1.0; 2],
        },
        can_look: true,
    }
}

fn approximately(actual: [f32; 2], expected: [f32; 2]) {
    for axis in 0..2 {
        assert!((actual[axis] - expected[axis]).abs() < 0.00001);
    }
}

#[test]
fn movement_look_and_action_fingers_keep_independent_owners() {
    let mut state = TouchControlState::default();
    assert!(state.begin(1, [0.2, 0.8], 1, Some(region(touch::JOYSTICK))));
    assert!(state.begin(2, [0.7, 0.3], 2, Some(look())));
    assert!(state.begin(3, [0.2, 0.8], 3, Some(region(touch::JUMP))));
    state.move_to(1, [0.3, 0.6], 4);
    state.move_to(2, [0.75, 0.4], 5);
    let samples = state.sample();
    assert_eq!(samples.len(), 3);
    assert_eq!(samples[0].hit_id, Some(touch::JOYSTICK));
    approximately(samples[0].delta, [std::f32::consts::FRAC_1_SQRT_2; 2]);
    assert!(samples[0].delta[1] > 0.0);
    assert_eq!(samples[1].hit_id, Some(touch::LOOK_SURFACE));
    approximately(samples[1].delta, [0.05, 0.1]);
    assert_eq!(samples[2].hit_id, Some(touch::JUMP));
    state.release(3);
    let samples = state.sample();
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[0].hit_id, Some(touch::JOYSTICK));
    assert_eq!(samples[1].hit_id, Some(touch::LOOK_SURFACE));
}

#[test]
fn look_begins_without_a_jump_and_accumulates_until_one_sample() {
    let mut state = TouchControlState::default();
    state.begin(11, [0.6, 0.3], 1, Some(look()));
    assert_eq!(state.sample()[0].delta, [0.0; 2]);
    state.move_to(11, [0.61, 0.35], 2);
    state.move_to(11, [0.64, 0.33], 3);
    let sample = state.sample();
    approximately(sample[0].delta, [0.04, 0.03]);
    assert_eq!(sample[0].activity_sequence, 3);
    assert_eq!(state.sample()[0].delta, [0.0; 2]);
}

#[test]
fn joystick_deflection_stays_held_and_clamps_radially_outside_activation_rectangle() {
    let mut state = TouchControlState::default();
    state.begin(11, [0.2, 0.8], 1, Some(region(touch::JOYSTICK)));
    state.move_to(11, [0.4, 0.4], 2);
    let sample = state.sample()[0].clone();
    assert_eq!(sample.hit_id, Some(touch::JOYSTICK));
    approximately(sample.delta, [std::f32::consts::FRAC_1_SQRT_2; 2]);
    assert_eq!(state.sample()[0].delta, sample.delta);
    state.release(11);
    assert!(state.sample().is_empty());
}

#[test]
fn ui_excluded_begin_cannot_acquire_gameplay_controls_later() {
    let mut state = TouchControlState::default();
    assert!(!state.begin(11, [0.9, 0.1], 1, None));
    assert!(!state.move_to(11, [0.2, 0.8], 2));
    assert!(!state.begin(11, [0.2, 0.8], 3, Some(region(touch::JOYSTICK))));
    assert!(state.sample().is_empty());
    state.release(11);
    assert!(state.begin(11, [0.2, 0.8], 4, Some(region(touch::JOYSTICK))));
}

#[test]
fn second_surface_finger_does_not_steal_or_inherit_the_active_contact() {
    for hit_id in [touch::JOYSTICK, touch::LOOK_SURFACE] {
        let mut state = TouchControlState::default();
        let target = region(hit_id);
        assert!(state.begin(1, [0.2, 0.8], 1, Some(target)));
        assert!(!state.begin(2, [0.2, 0.8], 2, Some(target)));
        state.release(1);
        assert!(!state.move_to(2, [0.2, 0.7], 3));
        assert!(state.sample().is_empty());
        assert!(state.begin(3, [0.2, 0.7], 4, Some(target)));
        assert_eq!(state.sample()[0].contact_id, 3);
    }
}

#[test]
fn one_action_finger_releasing_does_not_drop_a_second_held_finger() {
    let mut state = TouchControlState::default();
    for id in [1, 2] {
        state.begin(id, [0.2, 0.8], id, Some(region(touch::JUMP)));
    }
    state.release(1);
    let samples = state.sample();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].contact_id, 2);
    assert_eq!(samples[0].hit_id, Some(touch::JUMP));
}

#[test]
fn focus_or_context_clear_removes_held_controls_and_queued_look_motion() {
    let mut state = TouchControlState::default();
    state.begin(1, [0.2, 0.8], 1, Some(region(touch::JOYSTICK)));
    state.begin(2, [0.2, 0.8], 2, Some(region(touch::JUMP)));
    state.begin(3, [0.6, 0.3], 3, Some(look()));
    state.move_to(3, [0.7, 0.4], 4);
    state.clear();
    assert!(state.sample().is_empty());
    assert!(!state.move_to(3, [0.8, 0.5], 5));
    state.begin(3, [0.8, 0.5], 6, Some(look()));
    assert_eq!(state.sample()[0].delta, [0.0; 2]);
}

#[test]
fn over_capacity_ignored_contacts_do_not_create_unbounded_tracking() {
    let mut state = TouchControlState::default();
    for id in 0..MAX_TOUCH_CONTACTS as u64 {
        assert!(!state.begin(id, [0.2, 0.8], id, None));
    }
    assert!(!state.begin(100, [0.2, 0.8], 100, Some(region(touch::JUMP))));
    state.release(0);
    assert!(state.begin(101, [0.2, 0.8], 101, Some(region(touch::JUMP))));
    assert_eq!(state.sample().len(), 1);
}

#[test]
fn invalid_geometry_or_coordinates_cannot_produce_invalid_semantic_samples() {
    let mut state = TouchControlState::default();
    let mut invalid = region(touch::JOYSTICK);
    invalid.bounds.max = invalid.bounds.min;
    assert!(!state.begin(1, [0.2, 0.8], 1, Some(invalid)));
    assert!(!state.begin(2, [f32::NAN, 0.8], 2, Some(region(touch::JUMP))));
    assert!(!state.begin(3, [0.9, 0.1], 3, Some(region(touch::JUMP))));
    assert!(state.sample().is_empty());
    assert!(state.begin(4, [0.2, 0.8], 4, Some(region(touch::JUMP))));
    assert!(!state.move_to(4, [f32::INFINITY, 0.8], 5));
    assert!(state.sample().is_empty());
}

#[test]
fn an_ended_finger_frees_its_id_for_a_new_contact_in_the_same_frame() {
    let mut state = TouchControlState::default();
    state.begin(7, [0.2, 0.8], 1, Some(region(touch::JUMP)));
    let ended = state.end(7).unwrap();
    assert_eq!(ended.hit_id, Some(touch::JUMP));
    assert!(state.begin(7, [0.2, 0.7], 2, Some(region(touch::JOYSTICK))));
    let held = state.sample();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].hit_id, Some(touch::JOYSTICK));
    assert_eq!(state.end(8), None);
}

#[test]
fn action_button_drag_past_deadzone_keeps_button_held_and_emits_look_deltas() {
    use crate::{Action, DeviceFrame, SemanticInputRouter};

    for hit_id in [touch::ATTACK, touch::USE, touch::JUMP, touch::SNEAK] {
        let mut state = TouchControlState::default();
        assert!(state.begin(1, [0.2, 0.8], 1, Some(region(hit_id))));
        state.follow_fingers();

        // Drag well past the deadzone (and beyond the button bounds).
        let first_drag = 0.05;
        assert!(state.move_to(1, [0.2 + first_drag, 0.8], 2));
        let samples = state.sample();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].hit_id, Some(hit_id));
        approximately(
            samples[0].delta,
            [first_drag - ACTION_BUTTON_DRAG_DEADZONE, 0.0],
        );

        // Subsequent drag once deadzone is broken emits full movement deltas.
        assert!(state.move_to(1, [0.2 + first_drag + 0.02, 0.77], 3));
        let next = state.sample();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].hit_id, Some(hit_id));
        approximately(next[0].delta, [0.02, -0.03]);

        // Stationary hold emits zero delta on subsequent sample while keeping button held.
        let idle = state.sample();
        assert_eq!(idle[0].hit_id, Some(hit_id));
        assert_eq!(idle[0].delta, [0.0; 2]);
    }

    // Verify end-to-end routing keeps Action::Attack held AND emits camera look_delta.
    let mut state = TouchControlState::default();
    let mut router = SemanticInputRouter::default();
    state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
    state.move_to(1, [0.26, 0.76], 2);
    state.follow_fingers();
    router
        .route(DeviceFrame {
            touches: state.sample(),
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert!(snapshot.phases[Action::Attack as usize].held);
    assert!(snapshot.look_delta[0] > 0.0 && snapshot.look_delta[1] < 0.0);
}

#[test]
fn action_button_micro_movement_within_deadzone_emits_no_look_delta() {
    let mut state = TouchControlState::default();
    state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
    state.move_to(1, [0.2 + ACTION_BUTTON_DRAG_DEADZONE * 0.5, 0.8], 2);
    state.move_to(1, [0.2, 0.8 + ACTION_BUTTON_DRAG_DEADZONE * 0.9], 3);
    state.follow_fingers();
    let samples = state.sample();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].hit_id, Some(touch::ATTACK));
    assert_eq!(samples[0].delta, [0.0; 2]);
}

#[test]
fn joystick_drag_moves_player_without_emitting_look_deltas() {
    use crate::{DeviceFrame, SemanticInputRouter};

    let mut state = TouchControlState::default();
    let mut router = SemanticInputRouter::default();
    state.begin(1, [0.2, 0.8], 1, Some(region(touch::JOYSTICK)));
    state.move_to(1, [0.28, 0.65], 2);
    let samples = state.sample();
    assert_eq!(samples[0].hit_id, Some(touch::JOYSTICK));
    router
        .route(DeviceFrame {
            touches: samples,
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert!(snapshot.movement[0] > 0.0 && snapshot.movement[1] > 0.0);
    assert_eq!(snapshot.look_delta, [0.0; 2]);
}

#[test]
fn ending_or_canceling_action_button_releases_button_and_look_stream() {
    use crate::{Action, DeviceFrame, SemanticInputRouter};

    for cancel in [false, true] {
        let mut state = TouchControlState::default();
        let mut router = SemanticInputRouter::default();
        state.begin(1, [0.2, 0.8], 1, Some(region(touch::USE)));
        state.move_to(1, [0.28, 0.8], 2);
        state.follow_fingers();
        router
            .route(DeviceFrame {
                touches: state.sample(),
                ..DeviceFrame::default()
            })
            .unwrap();
        let held = router.finalize().unwrap();
        assert!(held.phases[Action::Use as usize].held);
        assert!(held.look_delta[0] > 0.0);

        state.move_to(1, [0.29, 0.75], 3);
        let lifted = if cancel {
            state.release(1);
            None
        } else {
            state.end(1)
        };
        let mut touches = state.sample();
        assert!(touches.is_empty());
        touches.extend(lifted);
        router
            .route(DeviceFrame {
                touches,
                ..DeviceFrame::default()
            })
            .unwrap();
        let released = router.finalize().unwrap();
        assert!(released.phases[Action::Use as usize].released);
        assert!(!released.phases[Action::Use as usize].held);
        assert_eq!(released.look_delta, [0.0; 2]);
    }
}

#[test]
fn only_a_short_tap_routes_a_lifted_action_button() {
    let mut state = TouchControlState::default();
    let attack = Some(region(touch::ATTACK));
    assert!(state.begin(1, [0.2, 0.8], 1, attack));
    state.move_to(1, [0.2 + ACTION_BUTTON_DRAG_DEADZONE * 0.5, 0.8], 2);
    let tap = state.end(1).unwrap();
    assert_eq!(tap.hit_id, Some(touch::ATTACK));
    assert_eq!(tap.delta, [0.0; 2]);
    assert_eq!(state.follow_fingers(), [touch::ATTACK]);
    assert!(state.follow_fingers().is_empty());

    assert!(state.begin(1, [0.2, 0.8], 3, attack));
    assert_eq!(state.follow_fingers(), [touch::ATTACK]);
    assert_eq!(state.sample()[0].hit_id, Some(touch::ATTACK));
    assert_eq!(state.end(1), None);
}

#[test]
fn a_suppressed_button_drag_still_ends_without_a_tap() {
    let mut state = TouchControlState::default();
    assert!(state.begin(1, [0.6, 0.4], 1, Some(look())));
    assert!(state.begin(2, [0.2, 0.8], 2, Some(region(touch::ATTACK))));
    state.move_to(2, [0.26, 0.8], 3);
    assert_eq!(state.end(2), None);
    assert_eq!(state.sample()[0].hit_id, Some(touch::LOOK_SURFACE));
}

/// A region that bars looking keeps its button held through a drag without turning the camera.
#[test]
fn a_button_that_cannot_look_stays_held_without_turning() {
    let mut state = TouchControlState::default();
    let slot = TouchControlRegion {
        can_look: false,
        ..region(touch::HOTBAR_7)
    };
    assert!(state.begin(1, [0.2, 0.8], 1, Some(slot)));
    for x in [0.26, 0.4] {
        state.move_to(1, [x, 0.8], 2);
        let samples = state.sample();
        assert_eq!(samples[0].hit_id, Some(touch::HOTBAR_7));
        assert_eq!(samples[0].delta, [0.0; 2]);
    }
}

#[test]
fn releasing_a_surface_restarts_button_look_from_the_current_position() {
    let mut state = TouchControlState::default();
    assert!(state.begin(1, [0.2, 0.8], 1, Some(region(touch::JUMP))));
    state.move_to(1, [0.26, 0.8], 2);
    assert!(state.begin(2, [0.6, 0.4], 3, Some(look())));
    state.move_to(1, [0.36, 0.8], 4);
    state.release(2);
    state.move_to(1, [0.36 + ACTION_BUTTON_DRAG_DEADZONE * 0.5, 0.8], 5);
    assert_eq!(state.sample()[0].delta, [0.0; 2]);
    state.move_to(1, [0.42, 0.8], 6);
    approximately(
        state.sample()[0].delta,
        [0.06 - ACTION_BUTTON_DRAG_DEADZONE, 0.0],
    );
}

#[test]
fn a_lifted_drag_does_not_turn_alongside_a_new_look_finger() {
    let mut state = TouchControlState::default();
    assert!(state.begin(1, [0.2, 0.8], 4, Some(region(touch::ATTACK))));
    state.move_to(1, [0.26, 0.8], 5);
    let lifted = state.end(1);
    assert!(state.begin(2, [0.6, 0.4], 6, Some(look())));
    state.move_to(2, [0.6, 0.45], 7);
    let mut touches = state.sample();
    touches.extend(lifted);
    let mut router = crate::SemanticInputRouter::default();
    router
        .route(crate::DeviceFrame {
            touches,
            ..Default::default()
        })
        .unwrap();
    let frame = router.finalize().unwrap();
    assert_eq!(frame.look_delta[0], 0.0);
    assert!(frame.look_delta[1] > 0.0);
    assert!(!frame.phases[crate::Action::Attack as usize].held);
}

#[test]
fn multitouch_button_plus_look_surface_does_not_double_count() {
    use crate::{Action, DeviceFrame, SemanticInputRouter};

    let mut state = TouchControlState::default();
    let mut router = SemanticInputRouter::default();
    state.begin(1, [0.2, 0.8], 1, Some(region(touch::JUMP)));
    state.begin(2, [0.6, 0.4], 2, Some(look()));
    // Move both fingers; LOOK_SURFACE owns camera look exclusively.
    state.move_to(1, [0.3, 0.8], 3);
    state.move_to(2, [0.65, 0.4], 4);
    let samples = state.sample();
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[0].hit_id, Some(touch::JUMP));
    assert_eq!(samples[0].delta, [0.0; 2]);
    assert_eq!(samples[1].hit_id, Some(touch::LOOK_SURFACE));
    approximately(samples[1].delta, [0.05, 0.0]);

    router
        .route(DeviceFrame {
            touches: samples,
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert!(snapshot.phases[Action::Jump as usize].held);
    assert!(snapshot.look_delta[0] > 0.0);

    // Compare against LOOK_SURFACE alone with the same delta.
    let mut look_only = SemanticInputRouter::default();
    let mut look_state = TouchControlState::default();
    look_state.begin(2, [0.6, 0.4], 1, Some(look()));
    look_state.move_to(2, [0.65, 0.4], 2);
    look_only
        .route(DeviceFrame {
            touches: look_state.sample(),
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(
        snapshot.look_delta,
        look_only.finalize().unwrap().look_delta
    );
}

/// D-pad cells steer digitally; a top corner steers diagonally only for a finger already moving
/// forward, and a second finger cannot take the pad.
#[test]
fn dpad_cells_steer_digitally_and_forward_diagonals_need_forward() {
    let mut state = TouchControlState::default();
    let dpad = region(touch::DPAD);
    // Top-left corner straight away: diagonals are not shown yet.
    assert!(state.begin(1, [0.12, 0.62], 1, Some(dpad)));
    assert_eq!(state.sample()[0].delta, [0.0; 2]);
    state.release(1);
    let steps = [
        ([0.2, 0.62], [0.0, 1.0]),
        ([0.12, 0.62], [-1.0, 1.0]),
        ([0.28, 0.62], [1.0, 1.0]),
        ([0.28, 0.8], [1.0, 0.0]),
        ([0.28, 0.62], [0.0, 0.0]),
        ([0.12, 0.8], [-1.0, 0.0]),
        ([0.2, 0.95], [0.0, -1.0]),
        ([0.2, 0.8], [0.0, 0.0]),
    ];
    assert!(state.begin(2, steps[0].0, 2, Some(dpad)));
    assert!(!state.begin(3, [0.2, 0.62], 3, Some(dpad)));
    for (sequence, (position, expected)) in steps.into_iter().enumerate() {
        state.move_to(2, position, 4 + sequence as u64);
        let held: Vec<_> = state
            .sample()
            .into_iter()
            .filter(|sample| sample.hit_id == Some(touch::DPAD))
            .collect();
        assert_eq!(held[0].delta, expected, "at {position:?}");
    }
}

/// Routes a finger `offset` pixels right and up of the centre of a stick 128 pixels in radius.
fn route_stick(offset: [f32; 2], sprint_button: bool) -> crate::ActionSnapshot {
    let viewport = [1024.0, 512.0];
    let stick = TouchControlRegion {
        hit_id: touch::JOYSTICK,
        bounds: TouchBounds {
            min: [0.125, 0.25],
            max: [0.375, 0.75],
        },
        can_look: true,
    };
    let mut state = TouchControlState::default();
    assert!(state.begin(1, [0.25, 0.5], 1, Some(stick)));
    let position = [
        0.25 + offset[0] / viewport[0],
        0.5 - offset[1] / viewport[1],
    ];
    assert!(state.move_to(1, position, 2));
    let sample = state.sample().remove(0);
    let sprint_steering = if sprint_button {
        TouchSprintSteering::ForwardAndBackward
    } else {
        TouchSprintSteering::Off
    };
    let mut router = crate::SemanticInputRouter::default();
    router
        .route(crate::DeviceFrame {
            touches: vec![state.shape_stick(sample, viewport, sprint_steering)],
            ..Default::default()
        })
        .unwrap();
    router.finalize().unwrap()
}

/// The exact vectors sent for a drag, without and with the sprint button: a dead zone, a curved
/// response, and a full forward or backward axis while sprinting. The raw and analogue vectors
/// keep the whole curve; only the main one is limited to unit length.
#[test]
fn stick_drags_send_vanilla_movement_with_and_without_the_sprint_button() {
    const DIAGONAL: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let within = |vector: [f32; 2]| [vector, vector];
    // Each side lists the raw and analogue vector, then the main one.
    for (offset, walking, sprinting) in [
        ([0.0, 25.0], within([0.0, 0.0]), within([0.0, 0.0])),
        ([15.0, 20.0], within([0.0, 0.0]), within([0.0, 0.0])),
        ([0.0, 26.0], within([0.0, 0.306_796_13]), within([0.0, 1.0])),
        ([0.0, 64.0], within([0.0, 0.565_048_6]), within([0.0, 1.0])),
        ([0.0, 128.0], within([0.0, 1.0]), within([0.0, 1.0])),
        ([0.0, 200.0], within([0.0, 1.0]), within([0.0, 1.0])),
        (
            [60.0, 45.0],
            within([0.535_145_64, 0.418_834_98]),
            [[0.454_776_47, 1.0], [0.413_977_2, 0.910_287_2]],
        ),
        (
            [90.0, 90.0],
            [[0.765_340_2, 0.765_340_2], [DIAGONAL, DIAGONAL]],
            [[0.753_504_63, 1.0], [0.601_789_83, 0.798_654_44]],
        ),
        (
            [108.0, 63.0],
            [[0.880_638, 0.566_541_97], [0.840_997_04, 0.541_039_7]],
            [[0.869_952_14, 1.0], [0.656_344_95, 0.754_461]],
        ),
        (
            [-120.0, 32.0],
            within([-0.950_664_1, 0.306_258]),
            [[-0.944_723_67, 1.0], [-0.686_730_8, 0.726_911_8]],
        ),
        (
            [127.0, 1.0],
            within([0.993_209_06, 0.010_141_341]),
            [[0.992_346_7, 1.0], [0.704_385_34, 0.709_817_77]],
        ),
        ([128.0, 0.0], within([1.0, 0.0]), within([1.0, 0.0])),
        (
            [108.0, -63.0],
            [[0.880_638, -0.566_541_97], [0.840_997_04, -0.541_039_7]],
            [[0.869_952_14, -1.0], [0.656_344_95, -0.754_461]],
        ),
        ([0.0, -128.0], within([0.0, -1.0]), within([0.0, -1.0])),
    ] {
        for (sprint_button, [curve, movement]) in [(false, walking), (true, sprinting)] {
            let routed = route_stick(offset, sprint_button);
            let drag = format!("{offset:?} sprint button {sprint_button}");
            assert_eq!(routed.raw_movement, curve, "raw, {drag}");
            assert_eq!(routed.analogue_movement, curve, "analogue, {drag}");
            assert_eq!(routed.movement, movement, "main, {drag}");
        }
    }
}

/// With the sprint button on, any drag past the dead zone with some forward travel stays within
/// 45 degrees of forward, where a sprint may start and continue.
#[test]
fn the_sprint_button_keeps_every_forward_drag_in_the_sprint_cone() {
    const LIMIT: f32 = std::f32::consts::FRAC_1_SQRT_2;
    for right in (-160..=160).step_by(8) {
        for up in (1..=160).step_by(3) {
            let offset = [right as f32, up as f32];
            if offset[0].hypot(offset[1]) <= STICK_DEAD_ZONE {
                continue;
            }
            let [side, forward] = route_stick(offset, true).movement;
            assert!(forward >= LIMIT && side.abs() <= LIMIT, "{offset:?}");
        }
    }
}

/// Only the routed copy is shaped, so the drawn knob follows the finger inside the dead zone and
/// other controls pass through.
#[test]
fn shaping_leaves_the_drawn_deflection_and_other_controls_alone() {
    let mut state = TouchControlState::default();
    state.begin(1, [0.21, 0.8], 1, Some(region(touch::JOYSTICK)));
    state.begin(2, [0.2, 0.8], 2, Some(region(touch::SPRINT)));
    let samples = state.sample();
    approximately(samples[0].delta, [0.1, 0.0]);
    let viewport = [1000.0, 500.0];
    let sprint_steering = TouchSprintSteering::ForwardAndBackward;
    assert_eq!(
        state
            .shape_stick(samples[0].clone(), viewport, sprint_steering)
            .delta,
        [0.0; 2]
    );
    assert_eq!(
        state.shape_stick(samples[1].clone(), viewport, sprint_steering),
        samples[1]
    );
}

/// Runs one frame, returning the buttons newly pressed and the finger holding each control.
fn frame(state: &mut TouchControlState) -> (Vec<u16>, Vec<(u64, u16)>) {
    let pressed = state.follow_fingers();
    let held = state
        .sample()
        .into_iter()
        .map(|sample| (sample.contact_id, sample.hit_id.unwrap()))
        .collect();
    (pressed, held)
}

/// The second button is separated from Attack by a strip of open space.
fn slide_region(button: u16) -> TouchControlRegion {
    TouchControlRegion {
        bounds: TouchBounds {
            min: [0.5, 0.6],
            max: [0.7, 1.0],
        },
        ..region(button)
    }
}

#[test]
fn attack_slide_presses_jump_for_one_update() {
    check_attack_slide(touch::JUMP);
}

#[test]
fn attack_slide_holds_place_until_lift() {
    check_attack_slide(touch::USE);
}

/// Samples the same finger on Attack, directly on the destination, resting there, then up.
fn check_attack_slide(button: u16) {
    let mut state = TouchControlState::default();
    let destination = slide_region(button);
    let hit = |at| destination.bounds.contains(at).then_some(destination);
    state.begin(0, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
    assert_eq!(state.follow_fingers_at(hit), (vec![touch::ATTACK], None));
    assert_eq!(state.sample()[0].hit_id, Some(touch::ATTACK));
    state.move_to(0, [0.6, 0.8], 2);
    let (pressed, slide) = state.follow_fingers_at(hit);
    assert_eq!(pressed, [button]);
    assert_eq!(slide.unwrap().hit_id, Some(button));
    let held = state.sample();
    assert_eq!(held[0].hit_id, Some(touch::ATTACK));
    assert_eq!(held[0].delta, [0.0; 2]);
    let (pressed, slide) = state.follow_fingers_at(hit);
    assert!(pressed.is_empty());
    assert_eq!(
        slide.and_then(|c| c.hit_id),
        (button == touch::USE).then_some(button)
    );
    assert_eq!(state.sample()[0].hit_id, Some(touch::ATTACK));
    assert_eq!(state.end(0), None);
    assert_eq!(state.follow_fingers_at(hit), (vec![], None));
    assert!(state.sample().is_empty());
}

#[test]
fn attack_slide_cannot_press_after_a_rest_or_look_update() {
    for button in [touch::JUMP, touch::USE] {
        let destination = slide_region(button);
        let hit = |at| destination.bounds.contains(at).then_some(destination);
        for intermediate in [0.2, 0.21, 0.4] {
            let mut state = TouchControlState::default();
            state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
            state.follow_fingers_at(hit);
            state.sample();
            state.move_to(1, [intermediate, 0.8], 2);
            assert_eq!(state.follow_fingers_at(hit), (vec![], None));
            state.sample();
            state.move_to(1, [0.6, 0.8], 3);
            assert_eq!(state.follow_fingers_at(hit), (vec![], None));
            let held = state.sample();
            assert_eq!(held[0].hit_id, Some(touch::ATTACK));
            assert!(held[0].delta[0] > 0.);
        }
    }
}

#[test]
fn attack_slide_uses_the_first_move_even_when_moves_are_batched() {
    for button in [touch::JUMP, touch::USE] {
        let destination = slide_region(button);
        let hit = |at| destination.bounds.contains(at).then_some(destination);
        for x in [0.4, 0.2, 0.21] {
            let mut state = TouchControlState::default();
            state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
            state.follow_fingers_at(hit);
            state.sample();
            state.move_to(1, [x, 0.8], 2);
            state.move_to(1, [0.6, 0.8], 3);
            assert_eq!(state.follow_fingers_at(hit), (vec![], None));
            assert!(state.sample()[0].delta[0] > 0.);
        }
    }
}

#[test]
fn a_lift_alone_or_after_a_gap_does_not_tap_place() {
    let place = slide_region(touch::USE);
    let hit = |at| place.bounds.contains(at).then_some(place);
    for gap in [false, true] {
        let mut state = TouchControlState::default();
        state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
        state.follow_fingers_at(hit);
        state.sample();
        if gap {
            state.move_to(1, [0.4, 0.8], 2);
            state.move_to(1, [0.6, 0.8], 3);
        }
        assert_eq!(state.end_at(1, [0.6, 0.8], 4, hit), None);
        assert_eq!(state.follow_fingers_at(hit), (vec![], None));
    }
}

#[test]
fn attack_slide_checks_jump_ownership_before_a_later_lift() {
    let jump = slide_region(touch::JUMP);
    let hit = |at| jump.bounds.contains(at).then_some(jump);
    let mut state = TouchControlState::default();
    state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
    state.begin(2, [0.6, 0.8], 2, Some(jump));
    state.follow_fingers_at(hit);
    state.sample();
    state.move_to(1, [0.6, 0.8], 3);
    state.end(2);
    assert_eq!(state.follow_fingers_at(hit), (vec![], None));
    assert!(state.sample()[0].delta[0] > 0.);
}

#[test]
fn attack_slide_survives_the_look_finger_lifting_after_the_move() {
    for button in [touch::JUMP, touch::USE] {
        let destination = slide_region(button);
        let hit = |at| destination.bounds.contains(at).then_some(destination);
        let mut state = TouchControlState::default();
        state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
        state.begin(2, [0.8, 0.2], 2, Some(look()));
        state.follow_fingers_at(hit);
        state.sample();
        state.move_to(1, [0.6, 0.8], 3);
        state.end(2);
        let (pressed, slide) = state.follow_fingers_at(hit);
        assert_eq!(pressed, [button]);
        assert_eq!(slide.unwrap().hit_id, Some(button));
        assert_eq!(state.sample()[0].delta, [0.; 2]);
    }
}

#[test]
fn retiring_place_releases_an_attack_slide() {
    let place = slide_region(touch::USE);
    let hit = |at| place.bounds.contains(at).then_some(place);
    let mut state = TouchControlState::default();
    state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
    state.follow_fingers_at(hit);
    state.move_to(1, [0.6, 0.8], 2);
    assert_eq!(state.follow_fingers_at(hit).0, [touch::USE]);
    state.release_controls(|id| id == touch::USE);
    assert_eq!(state.follow_fingers_at(hit), (vec![], None));
    assert_eq!(state.sample()[0].hit_id, Some(touch::ATTACK));
    state.begin(2, [0.6, 0.8], 3, Some(place));
    assert_eq!(state.follow_fingers_at(hit).0, [touch::USE]);
}

#[test]
fn attack_slide_cancellation_releases_place_for_another_finger() {
    let destination = slide_region(touch::USE);
    let hit = |at| destination.bounds.contains(at).then_some(destination);
    let mut state = TouchControlState::default();
    state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
    state.follow_fingers_at(hit);
    state.move_to(1, [0.6, 0.8], 2);
    assert_eq!(state.follow_fingers_at(hit).0, [touch::USE]);
    state.begin(2, [0.6, 0.8], 3, Some(destination));
    let (pressed, slide) = state.follow_fingers_at(hit);
    assert!(pressed.is_empty());
    assert_eq!(slide.unwrap().contact_id, 1);
    state.release(1);
    assert_eq!(state.follow_fingers_at(hit), (vec![], None));
    assert!(state.sample().is_empty());
    assert_eq!(frame(&mut state), (vec![touch::USE], vec![(2, touch::USE)]));
}

#[test]
fn attack_slide_cannot_take_an_occupied_button() {
    for button in [touch::JUMP, touch::USE] {
        let destination = slide_region(button);
        let hit = |at| destination.bounds.contains(at).then_some(destination);
        let mut state = TouchControlState::default();
        state.begin(1, [0.2, 0.8], 1, Some(region(touch::ATTACK)));
        state.begin(2, [0.6, 0.8], 2, Some(destination));
        state.follow_fingers_at(hit);
        state.sample();
        state.move_to(1, [0.6, 0.8], 3);
        assert_eq!(state.follow_fingers_at(hit), (vec![], None));
        state.release(1);
        assert_eq!(frame(&mut state), (vec![], vec![(2, button)]));
    }
}

/// Two thumbs taking turns on one button: the button ignores the second until the first lifts,
/// stays up for that frame, then the second presses it.
#[test]
fn attack_and_use_pass_between_fingers_with_one_frame_up() {
    for hit_id in [touch::ATTACK, touch::USE] {
        let mut state = TouchControlState::default();
        let button = Some(region(hit_id));
        state.begin(9, [0.2, 0.8], 1, button);
        assert_eq!(frame(&mut state), (vec![hit_id], vec![(9, hit_id)]));
        for (holder, next) in [(9, 4), (4, 7), (7, 5)] {
            state.begin(next, [0.2, 0.8], 1, button);
            for _ in 0..2 {
                assert_eq!(frame(&mut state), (vec![], vec![(holder, hit_id)]));
            }
            assert_eq!(state.end(holder), None);
            assert_eq!(frame(&mut state), (vec![], vec![]), "the button comes up");
            assert_eq!(frame(&mut state), (vec![hit_id], vec![(next, hit_id)]));
        }
    }
}

/// A button keeps its finger wherever it slides, and a waiting finger that slid off the button
/// neither holds nor takes it.
#[test]
fn a_waiting_finger_takes_the_button_only_while_on_it() {
    let mut state = TouchControlState::default();
    let attack = Some(region(touch::ATTACK));
    state.begin(1, [0.2, 0.8], 1, attack);
    frame(&mut state);
    state.move_to(1, [0.9, 0.1], 2);
    state.begin(2, [0.2, 0.8], 3, attack);
    assert_eq!(frame(&mut state).1, [(1, touch::ATTACK)]);
    state.move_to(2, [0.8, 0.2], 4);
    assert_eq!(
        frame(&mut state).1,
        [(1, touch::ATTACK), (2, touch::BUTTON_LOOK)],
        "a waiting finger still turns the camera"
    );
    state.release(1);
    for _ in 0..3 {
        assert_eq!(frame(&mut state), (vec![], vec![]));
    }
    state.move_to(2, [0.2, 0.8], 5);
    assert_eq!(frame(&mut state).0, [touch::ATTACK]);
}

/// The lowest finger id takes a free button, and a tap that ended within its frame presses it
/// once without letting another finger press before it has been up.
#[test]
fn a_tap_within_one_frame_presses_a_free_button_only() {
    let mut state = TouchControlState::default();
    let attack = Some(region(touch::ATTACK));
    state.begin(1, [0.2, 0.8], 1, attack);
    assert!(state.end(1).is_some());
    state.begin(3, [0.2, 0.8], 2, attack);
    state.begin(2, [0.2, 0.8], 3, attack);
    assert_eq!(frame(&mut state), (vec![touch::ATTACK], vec![]));
    assert_eq!(frame(&mut state), (vec![], vec![]));
    let held = vec![(2, touch::ATTACK)];
    assert_eq!(frame(&mut state), (vec![touch::ATTACK], held.clone()));
    state.begin(4, [0.2, 0.8], 4, attack);
    assert_eq!(state.end(4), None, "the button follows another finger");
    assert_eq!(frame(&mut state), (vec![], held));
}

/// A tap on the frame a waiting finger takes the button does not delay it, whether the tap is
/// another finger's or a waiting finger's own lift. A finger that has left the button does not
/// block the tap.
#[test]
fn a_tap_does_not_delay_a_waiting_finger() {
    for hit_id in [touch::ATTACK, touch::USE] {
        let button = Some(region(hit_id));
        let mut handed_over = TouchControlState::default();
        handed_over.begin(1, [0.2, 0.8], 1, button);
        frame(&mut handed_over);
        for id in [2, 4] {
            handed_over.begin(id, [0.2, 0.8], id, button);
        }
        frame(&mut handed_over);
        handed_over.end(1);
        assert_eq!(frame(&mut handed_over), (vec![], vec![]));

        let mut state = handed_over.clone();
        state.begin(3, [0.2, 0.8], 5, button);
        state.end(3);
        assert_eq!(frame(&mut state), (vec![hit_id], vec![(2, hit_id)]));
        assert_eq!(frame(&mut state), (vec![], vec![(2, hit_id)]));

        let mut state = handed_over.clone();
        state.end(2);
        assert_eq!(frame(&mut state), (vec![hit_id], vec![(4, hit_id)]));

        let mut state = handed_over;
        state.begin(3, [0.2, 0.8], 5, button);
        assert!(state.end(3).is_some());
        state.release(2);
        state.move_to(4, [0.8, 0.2], 6);
        assert_eq!(frame(&mut state).0, [hit_id]);
        assert_eq!(frame(&mut state), (vec![], vec![]));
    }
}

/// Fingers on a control that goes away cannot take it afterwards, whether or not they held it.
#[test]
fn releasing_a_control_cancels_its_waiting_fingers() {
    let mut state = TouchControlState::default();
    for id in [1, 2] {
        state.begin(id, [0.2, 0.8], id, Some(region(touch::USE)));
    }
    state.begin(3, [0.2, 0.8], 3, Some(region(touch::JUMP)));
    frame(&mut state);
    state.release_controls(|hit_id| hit_id == touch::USE);
    for _ in 0..2 {
        assert_eq!(frame(&mut state), (vec![], vec![(3, touch::JUMP)]));
    }
}

/// A finger that lands and slides off within the frame presses a free button, but a finger still
/// on the button takes it first.
#[test]
fn a_finger_on_the_button_takes_it_before_one_that_slid_off() {
    let attack = Some(region(touch::ATTACK));
    let mut state = TouchControlState::default();
    state.begin(9, [0.2, 0.8], 1, attack);
    frame(&mut state);
    state.begin(4, [0.2, 0.8], 2, attack);
    state.end(9);
    frame(&mut state);
    state.begin(2, [0.2, 0.8], 3, attack);
    state.move_to(2, [0.8, 0.2], 4);
    let (pressed, held) = frame(&mut state);
    assert_eq!(pressed, [touch::ATTACK]);
    assert!(held.contains(&(4, touch::ATTACK)), "{held:?}");

    let mut state = TouchControlState::default();
    state.begin(2, [0.2, 0.8], 1, attack);
    state.move_to(2, [0.8, 0.2], 2);
    assert_eq!(
        frame(&mut state),
        (vec![touch::ATTACK], vec![(2, touch::ATTACK)])
    );
}

/// The finger holding the button and one waiting on it both turn the camera.
#[test]
fn a_waiting_finger_adds_to_the_holding_fingers_look() {
    use crate::{Action, DeviceFrame, SemanticInputRouter};

    let attack = Some(region(touch::ATTACK));
    let mut state = TouchControlState::default();
    state.begin(1, [0.2, 0.8], 1, attack);
    frame(&mut state);
    state.begin(2, [0.2, 0.8], 2, attack);
    frame(&mut state);
    state.move_to(1, [0.3, 0.8], 3);
    state.move_to(2, [0.2, 0.7], 4);
    state.follow_fingers();
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            touches: state.sample(),
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert!(snapshot.phases[Action::Attack as usize].held);
    assert!(snapshot.look_delta[0] > 0.0 && snapshot.look_delta[1] < 0.0);
}
