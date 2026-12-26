#[test]
fn no_candidates_with_touch_preference_selects_touch() {
    let mut router = SemanticInputRouter::default();
    assert!(router.set_preferred_input_mode(Some(InputMode::Touch)));
    assert_eq!(router.preferred_input_mode(), Some(InputMode::Touch));

    router.route(DeviceFrame::default()).unwrap();
    let snapshot = router.finalize().unwrap();
    assert_eq!(snapshot.input_mode, InputMode::Touch);
}

#[test]
fn no_candidates_with_keyboard_mouse_preference_selects_keyboard_mouse() {
    let mut router = SemanticInputRouter::default();
    // Route a touch contact so the active mode becomes Touch
    router
        .route(DeviceFrame {
            touches: vec![semantic_input::TouchContact {
                contact_id: 1,
                activity_sequence: 1,
                position: [0.5, 0.5],
                delta: [0.0, 0.0],
                hit_id: None,
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert_eq!(snapshot.input_mode, InputMode::Touch);

    // Set preference to KeyboardMouse and route an empty frame with no candidates
    assert!(router.set_preferred_input_mode(Some(InputMode::KeyboardMouse)));
    assert_eq!(
        router.preferred_input_mode(),
        Some(InputMode::KeyboardMouse)
    );

    router.route(DeviceFrame::default()).unwrap();
    let snapshot = router.finalize().unwrap();
    assert_eq!(snapshot.input_mode, InputMode::KeyboardMouse);
}

#[test]
fn no_preference_preserves_existing_fallback_behaviour() {
    let mut router = SemanticInputRouter::default();
    assert_eq!(router.preferred_input_mode(), None);

    // Initial default mode is KeyboardMouse
    router.route(DeviceFrame::default()).unwrap();
    assert_eq!(
        router.finalize().unwrap().input_mode,
        InputMode::KeyboardMouse
    );

    // Switch to Touch via an active touch candidate
    router
        .route(DeviceFrame {
            touches: vec![semantic_input::TouchContact {
                contact_id: 1,
                activity_sequence: 1,
                position: [0.5, 0.5],
                delta: [0.0, 0.0],
                hit_id: None,
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(router.finalize().unwrap().input_mode, InputMode::Touch);

    // Empty frame with no preference retains previous active mode (Touch)
    router.route(DeviceFrame::default()).unwrap();
    assert_eq!(router.finalize().unwrap().input_mode, InputMode::Touch);

    // Connect controller in neutral state
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 1,
                activity_sequence: 2,
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(router.finalize().unwrap().input_mode, InputMode::Touch);

    // Active controller input now switches mode to GamePad
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 1,
                activity_sequence: 3,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(router.finalize().unwrap().input_mode, InputMode::GamePad);

    // Empty frame with no preference retains previous active mode (GamePad)
    router.route(DeviceFrame::default()).unwrap();
    assert_eq!(router.finalize().unwrap().input_mode, InputMode::GamePad);
}

#[test]
fn active_candidates_take_priority_over_manual_preference() {
    let mut router = SemanticInputRouter::default();

    // Preference is Touch, but keyboard/mouse activity is present
    assert!(router.set_preferred_input_mode(Some(InputMode::Touch)));
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                mouse_motion: [5.0, 0.0],
                ..KeyboardMouseFrame::default()
            }),
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert_eq!(snapshot.input_mode, InputMode::KeyboardMouse);

    // Preference is KeyboardMouse, but touch activity is present
    assert!(router.set_preferred_input_mode(Some(InputMode::KeyboardMouse)));
    router
        .route(DeviceFrame {
            touches: vec![semantic_input::TouchContact {
                contact_id: 1,
                activity_sequence: 2,
                position: [0.5, 0.5],
                delta: [0.1, 0.0],
                hit_id: None,
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert_eq!(snapshot.input_mode, InputMode::Touch);

    // Preference is Touch, but gamepad activity is present
    assert!(router.set_preferred_input_mode(Some(InputMode::Touch)));
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 2,
                activity_sequence: 3,
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    router.finalize().unwrap();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 2,
                activity_sequence: 4,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert_eq!(snapshot.input_mode, InputMode::GamePad);
}

#[test]
fn gamepad_cannot_be_selected_as_manual_preference() {
    let mut router = SemanticInputRouter::default();
    assert_eq!(router.preferred_input_mode(), None);

    // Attempting to set GamePad as preference is rejected
    assert!(!router.set_preferred_input_mode(Some(InputMode::GamePad)));
    assert_eq!(router.preferred_input_mode(), None);

    // Empty frame routing does not switch to GamePad
    router.route(DeviceFrame::default()).unwrap();
    let snapshot = router.finalize().unwrap();
    assert_ne!(snapshot.input_mode, InputMode::GamePad);

    // Existing preference is retained if a GamePad selection is attempted
    assert!(router.set_preferred_input_mode(Some(InputMode::Touch)));
    assert!(!router.set_preferred_input_mode(Some(InputMode::GamePad)));
    assert_eq!(router.preferred_input_mode(), Some(InputMode::Touch));
}

#[test]
fn lifting_the_last_finger_keeps_touch_until_physical_input() {
    let keyboard = DeviceFrame {
        keyboard_mouse: Some(KeyboardMouseFrame {
            activity_sequence: 1,
            ..Default::default()
        }),
        ..DeviceFrame::default()
    };
    let gamepad = DeviceFrame {
        controllers: vec![ControllerFrame {
            activity_sequence: 1,
            ..Default::default()
        }],
        ..DeviceFrame::default()
    };
    for mut devices in [keyboard, gamepad] {
        let mut router = SemanticInputRouter::default();
        router
            .route(DeviceFrame {
                touches: attack_touch(1, 2, false).touches,
                ..devices.clone()
            })
            .unwrap();
        assert_eq!(router.finalize().unwrap().input_mode, InputMode::Touch);

        for context in [
            InputContext::Gameplay,
            InputContext::UiFocused,
            InputContext::Gameplay,
        ] {
            router.set_context(context);
            router.route(devices.clone()).unwrap();
            assert_eq!(router.finalize().unwrap().input_mode, InputMode::Touch);
        }
        let expected = if let Some(keyboard) = devices.keyboard_mouse.as_mut() {
            keyboard.activity_sequence = 3;
            keyboard.mouse_motion = [1.0, 0.0];
            InputMode::KeyboardMouse
        } else {
            devices.controllers[0].activity_sequence = 3;
            devices.controllers[0].buttons.push(0);
            InputMode::GamePad
        };
        router.route(devices).unwrap();
        assert_eq!(router.finalize().unwrap().input_mode, expected);
    }
}

/// A held controller cannot take back a gameplay touch between contacts.
#[test]
fn detected_mode_keeps_the_touch_hud_and_held_actions_in_sync() {
    let mut router = SemanticInputRouter::default();
    let mut frame = DeviceFrame {
        controllers: vec![ControllerFrame {
            device_id: 1,
            activity_sequence: 1,
            buttons: vec![0],
            ..Default::default()
        }],
        ..Default::default()
    };
    router.route(frame.clone()).unwrap();
    let pad = router.finalize().unwrap();
    assert_eq!(pad.input_mode, InputMode::GamePad);
    assert!(pad.phases[Action::Jump as usize].held);

    frame.detected_mode = Some(InputMode::Touch);
    router.route(frame.clone()).unwrap();
    let touch = router.finalize().unwrap();
    assert_eq!(touch.input_mode, InputMode::Touch);
    assert!(touch.phases[Action::Jump as usize].released);
    router.route(frame).unwrap();
    let idle = router.finalize().unwrap();
    assert_eq!(idle.input_mode, InputMode::Touch);
    assert_eq!(idle.phases[Action::Jump as usize], Default::default());
}

/// Without platform selection a gamepad alone still owns neutral and active frames.
#[test]
fn gamepad_only_input_keeps_automatic_mode_selection() {
    let mut router = SemanticInputRouter::default();
    for (activity_sequence, buttons) in [(1, vec![]), (2, vec![0]), (3, vec![])] {
        router
            .route(DeviceFrame {
                controllers: vec![ControllerFrame {
                    device_id: 1,
                    activity_sequence,
                    buttons,
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        let snapshot = router.finalize().unwrap();
        assert_eq!(snapshot.input_mode, InputMode::GamePad);
        assert_eq!(
            snapshot.phases[Action::Jump as usize].held,
            activity_sequence == 2
        );
    }
}
