/// One finger on the attack button, with the frame's newly pressed controls.
fn attack_touch(contact_id: u64, activity_sequence: u64, pressed: bool) -> DeviceFrame {
    DeviceFrame {
        touches: vec![semantic_input::TouchContact {
            contact_id,
            activity_sequence,
            position: [0.8, 0.5],
            delta: [0.0; 2],
            hit_id: Some(semantic_input::touch::ATTACK),
        }],
        touch_presses: pressed
            .then_some(semantic_input::touch::ATTACK)
            .into_iter()
            .collect(),
        ..DeviceFrame::default()
    }
}

fn attack_phase(
    router: &mut SemanticInputRouter,
    frame: DeviceFrame,
) -> semantic_input::ActionPhase {
    router.route(frame).unwrap();
    router.finalize().unwrap().phases[Action::Attack as usize]
}

#[test]
fn dragging_off_the_attack_button_turns_while_attacking_until_lift() {
    use semantic_input::{TouchBounds, TouchControlRegion, TouchControlState, touch};

    let button = TouchControlRegion {
        hit_id: touch::ATTACK,
        bounds: TouchBounds {
            min: [0.7, 0.6],
            max: [0.9, 0.8],
        },
        can_look: true,
    };
    let mut capture = TouchControlState::default();
    let mut router = SemanticInputRouter::default();
    let mut route = |touches| {
        router
            .route(DeviceFrame {
                touches,
                ..Default::default()
            })
            .unwrap();
        router.finalize().unwrap()
    };

    assert!(capture.begin(1, [0.8, 0.7], 1, Some(button)));
    assert_eq!(capture.follow_fingers(), [touch::ATTACK]);
    assert!(route(capture.sample()).phases[Action::Attack as usize].pressed);
    for (sequence, position, direction) in [(2, [0.85, 0.75], 1.0), (3, [0.5, 0.4], -1.0)] {
        assert!(capture.move_to(1, position, sequence));
        let frame = route(capture.sample());
        assert!(frame.phases[Action::Attack as usize].held);
        assert!(frame.look_delta.into_iter().all(|d| d * direction > 0.0));
    }
    assert!(capture.move_to(1, [0.45, 0.35], 4));
    let lift = route(capture.end(1).into_iter().collect());
    assert_eq!(lift.look_delta, [0.0; 2]);
    assert!(lift.phases[Action::Attack as usize].released);
    assert!(!lift.phases[Action::Attack as usize].held);
    assert!(capture.sample().is_empty());
}

#[test]
fn inverted_touch_look_presses_and_holds_the_same_direction() {
    let mut settings = ControlSettings::default();
    settings.invert_touch_y = true;
    let mut router = SemanticInputRouter::default();
    router.replace_bindings(settings).unwrap();
    let mut swipe = |dy| {
        router
            .route(DeviceFrame {
                touches: vec![semantic_input::TouchContact {
                    contact_id: 1,
                    activity_sequence: 1,
                    position: [0.5; 2],
                    delta: [0., dy],
                    hit_id: Some(semantic_input::touch::LOOK_SURFACE),
                }],
                ..Default::default()
            })
            .unwrap();
        router.finalize().unwrap()
    };
    let up = swipe(0.01);
    assert!(up.look_delta[1] < 0.);
    let phase = up.phases[Action::LookUp as usize];
    assert!(phase.pressed && phase.held);
    assert_eq!(up.phases[Action::LookDown as usize], Default::default());
    let down = swipe(-0.01);
    assert!(down.phases[Action::LookUp as usize].released);
    let phase = down.phases[Action::LookDown as usize];
    assert!(phase.pressed && phase.held);
}

#[test]
fn a_look_surface_overrides_button_deltas_even_when_stationary() {
    use semantic_input::{TouchContact, touch};

    for delta in [[0.0; 2], [0.0, 0.125]] {
        let mut router = SemanticInputRouter::default();
        let jump = TouchContact {
            contact_id: 1,
            activity_sequence: 1,
            position: [0.75; 2],
            delta: [0.25, 0.25],
            hit_id: Some(touch::JUMP),
        };
        let surface = TouchContact {
            contact_id: 2,
            activity_sequence: 2,
            position: [0.5; 2],
            delta,
            hit_id: Some(touch::LOOK_SURFACE),
        };
        router
            .route(DeviceFrame {
                touches: vec![jump, surface],
                ..Default::default()
            })
            .unwrap();
        let frame = router.finalize().unwrap();
        assert!(frame.phases[Action::Jump as usize].held);
        assert_eq!(frame.look_delta, [0.0, delta[1] * MAX_LOOK_DELTA_PER_FRAME]);
    }
}

#[test]
fn custom_look_axes_with_button_ids_only_drive_their_bound_direction() {
    use semantic_input::touch;

    let layout = TouchControlLayout::new(vec![
        TouchControl {
            hit_id: touch::JUMP,
            kind: TouchControlKind::LookAxis(TouchAxis::XPositive),
        },
        TouchControl {
            hit_id: touch::SNEAK,
            kind: TouchControlKind::LookAxis(TouchAxis::YPositive),
        },
    ])
    .unwrap();
    let settings = ControlSettings::new_with_touch_layout(
        [
            (touch::JUMP, Action::LookRight),
            (touch::SNEAK, Action::LookDown),
        ]
        .into_iter()
        .map(|(id, action)| ActionBinding {
            action,
            context: InputContext::Gameplay,
            chord: empty_chord(PhysicalControl::TouchControl(id)),
        })
        .collect(),
        1.0,
        1.0,
        1.0,
        false,
        false,
        0.1,
        0.1,
        &layout,
    )
    .unwrap();
    let mut router = SemanticInputRouter::with_settings_and_touch_layout(settings, layout).unwrap();
    router
        .route(DeviceFrame {
            touches: vec![semantic_input::TouchContact {
                contact_id: 1,
                activity_sequence: 1,
                position: [0.75; 2],
                delta: [0.25; 2],
                hit_id: Some(touch::JUMP),
            }],
            ..Default::default()
        })
        .unwrap();
    let frame = router.finalize().unwrap();
    assert_eq!(frame.look_delta, [0.25 * MAX_LOOK_DELTA_PER_FRAME, 0.0]);
    assert!(!frame.phases[Action::LookDown as usize].held);
}

/// Fast tapping never shows the router a frame with the button up: a lifted finger routes for
/// one more frame, and the next finger is down by then. Each tap is still its own press.
#[test]
fn touch_taps_without_a_released_frame_between_them_each_press() {
    let mut router = SemanticInputRouter::default();
    for tap in 0..4 {
        let contact = 10 + tap;
        let pressed = attack_phase(&mut router, attack_touch(contact, 1 + tap * 2, true));
        assert!(pressed.pressed && pressed.held, "tap {tap}");
        let held = attack_phase(&mut router, attack_touch(contact, 1 + tap * 2, false));
        assert!(!held.pressed && held.held && !held.released, "tap {tap}");
    }
}

/// A press reported while the button still reads held, as when the previous finger's lift
/// still routes, is a new press.
#[test]
fn a_press_reported_on_a_held_touch_button_presses_it_again() {
    let mut router = SemanticInputRouter::default();
    assert!(attack_phase(&mut router, attack_touch(1, 1, true)).pressed);
    let mut both = attack_touch(1, 1, true);
    both.touches.push(semantic_input::TouchContact {
        contact_id: 2,
        activity_sequence: 2,
        ..both.touches[0].clone()
    });
    let second = attack_phase(&mut router, both.clone());
    assert!(second.pressed && second.held && !second.released);
    both.touch_presses.clear();
    assert!(!attack_phase(&mut router, both).pressed);
}

/// A reported press needs a routed contact on its control, so it cannot outlive a quarantined
/// finger, and malformed press lists are rejected.
#[test]
fn touch_presses_follow_their_contacts() {
    let mut router = SemanticInputRouter::default();
    let orphan = DeviceFrame {
        touch_presses: vec![semantic_input::touch::ATTACK],
        ..DeviceFrame::default()
    };
    assert!(!attack_phase(&mut router, orphan).pressed);

    assert!(attack_phase(&mut router, attack_touch(1, 1, true)).pressed);
    router.release_all(ReleaseReason::WindowFocusLost);
    router.route(attack_touch(1, 1, false)).unwrap();
    router.finalize().unwrap();
    let quarantined = attack_phase(&mut router, attack_touch(1, 1, true));
    assert!(!quarantined.pressed && !quarantined.held);

    for (presses, error) in [
        (vec![999], FrameError::UnknownTouchControl(999)),
        (
            vec![semantic_input::touch::ATTACK; 2],
            FrameError::DuplicateTouchPress(semantic_input::touch::ATTACK),
        ),
    ] {
        let mut router = SemanticInputRouter::default();
        assert_eq!(
            router.route(DeviceFrame {
                touch_presses: presses,
                ..DeviceFrame::default()
            }),
            Err(RouterError::InvalidFrame(error))
        );
    }
}

/// A finger steers from its first movement, through the dead zone, until it lifts.
#[test]
fn a_steering_finger_steers_until_it_lifts() {
    use semantic_input::touch;

    for control in [touch::JOYSTICK, touch::DPAD, touch::JUMP] {
        let mut router = SemanticInputRouter::default();
        let mut steering = |delta: Option<[f32; 2]>| {
            router
                .route(DeviceFrame {
                    touches: delta
                        .map(|delta| semantic_input::TouchContact {
                            contact_id: 1,
                            activity_sequence: 1,
                            position: [0.1, 0.8],
                            delta,
                            hit_id: Some(control),
                        })
                        .into_iter()
                        .collect(),
                    ..DeviceFrame::default()
                })
                .unwrap();
            router.finalize().unwrap().touch_steering
        };
        let moves = control != touch::JUMP;
        assert!(!steering(Some([0.0; 2])), "{control}: resting");
        assert_eq!(steering(Some([0.0, 1.0])), moves, "{control}: moving");
        assert_eq!(steering(Some([0.0; 2])), moves, "{control}: dead zone");
        assert!(!steering(None), "{control}: lifted");
    }
}
