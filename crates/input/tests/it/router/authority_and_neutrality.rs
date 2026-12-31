#[test]
fn authority_release_publishes_neutral_and_quarantines_held_movement_until_neutral() {
    let mut router = SemanticInputRouter::default();
    let held = KeyboardMouseFrame {
        activity_sequence: 1,
        keys: vec![0x1a],
        ..KeyboardMouseFrame::default()
    };
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(held.clone()),
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(router.finalize().unwrap().movement, [0.0, 1.0]);

    router.replace_authority(InputAuthorityGeneration::new(NonZeroU64::new(2).unwrap()));
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(held.clone()),
            ..DeviceFrame::default()
        })
        .unwrap();
    let released = router.finalize().unwrap();
    assert_eq!(released.movement, [0.0, 0.0]);
    assert_eq!(released.look_delta, [0.0, 0.0]);
    assert!(released.phases[Action::MoveForward as usize].released);
    assert!(!released.phases[Action::MoveForward as usize].held);

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(held),
            ..DeviceFrame::default()
        })
        .unwrap();
    let quarantined = router.finalize().unwrap();
    assert_eq!(quarantined.movement, [0.0, 0.0]);
    assert_eq!(
        quarantined.phases[Action::MoveForward as usize],
        Default::default()
    );

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 2,
                ..KeyboardMouseFrame::default()
            }),
            ..DeviceFrame::default()
        })
        .unwrap();
    router.finalize().unwrap();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 3,
                keys: vec![0x1a],
                ..KeyboardMouseFrame::default()
            }),
            ..DeviceFrame::default()
        })
        .unwrap();
    let rearmed = router.finalize().unwrap();
    assert_eq!(rearmed.movement, [0.0, 1.0]);
    assert!(rearmed.phases[Action::MoveForward as usize].pressed);
}

/// A connected controller holding its movement stick at the given deflection.
fn stick_frame(x: f32, y: f32) -> DeviceFrame {
    DeviceFrame {
        controllers: vec![ControllerFrame {
            activity_sequence: 1,
            axes: [x, y, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn held_movement_stick_resumes_after_closing_a_menu_without_recentering() {
    let mut router = SemanticInputRouter::default();
    let mut frame = stick_frame(0.4, 0.6);
    router.route(frame.clone()).unwrap();
    let walking = router.finalize().unwrap();
    assert!(walking.movement[0] > 0.0 && walking.movement[1] > 0.0);

    router.route(frame.clone()).unwrap();
    router.set_context(InputContext::UiFocused);
    let opening = router.finalize().unwrap();
    assert_eq!(opening.movement, [0.0; 2]);
    assert!(opening.phases[Action::MoveForward as usize].released);
    router.route(frame.clone()).unwrap();
    assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);

    // Close with Cancel while holding the Use trigger.
    frame.controllers[0].activity_sequence = 2;
    frame.controllers[0].buttons.push(1);
    frame.controllers[0].axes[4] = 1.0;
    router.route(frame.clone()).unwrap();
    assert!(router.preview_ui_phase(Action::UiCancel).unwrap().pressed);
    router.set_context(InputContext::Gameplay);
    assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);

    router.route(frame).unwrap();
    let resumed = router.finalize().unwrap();
    assert_eq!(resumed.movement, walking.movement);
    assert_eq!(resumed.raw_movement, walking.raw_movement);
    assert_eq!(resumed.analogue_movement, walking.analogue_movement);
    assert!(resumed.phases[Action::MoveForward as usize].held);
    assert!(!resumed.phases[Action::MoveForward as usize].pressed);
    assert_eq!(resumed.phases[Action::Sneak as usize], Default::default());
    assert_eq!(resumed.phases[Action::Use as usize], Default::default());
}

#[test]
fn idle_cursor_recapture_keeps_the_held_stick_until_keyboard_input() {
    let mut router = SemanticInputRouter::default();
    let mut frame = stick_frame(0.0, -1.0);
    router.set_context(InputContext::UiFocused);
    router.route(frame.clone()).unwrap();
    router.finalize().unwrap();
    router.route(frame.clone()).unwrap();
    router.set_context(InputContext::Gameplay);
    assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);

    // Recapture restores the desktop sample with a fresh stamp but no input.
    frame.keyboard_mouse = Some(KeyboardMouseFrame {
        activity_sequence: 2,
        ..Default::default()
    });
    frame.desktop_events = Some(Default::default());
    for _ in 0..2 {
        router.route(frame.clone()).unwrap();
        let resumed = router.finalize().unwrap();
        assert_eq!(resumed.movement, [0.0, -1.0]);
        assert_eq!(resumed.input_mode, InputMode::GamePad);
    }

    let keyboard = frame.keyboard_mouse.as_mut().unwrap();
    keyboard.activity_sequence = 3;
    keyboard.keys.push(0x1a);
    keyboard.key_edges.pressed.push(0x1a);
    router.route(frame).unwrap();
    let walking = router.finalize().unwrap();
    assert_eq!(walking.input_mode, InputMode::KeyboardMouse);
    assert_eq!(walking.movement, [0.0, 1.0]);
}

/// A single key or button transition in the window's ordered event stream.
fn desktop_button(
    control: PhysicalControl,
    pressed: bool,
) -> Option<semantic_input::DesktopEvents> {
    let mut events = semantic_input::DesktopEvents::default();
    events.push(semantic_input::DesktopEvent::Button {
        control,
        pressed,
        modifiers: Default::default(),
    });
    Some(events)
}

#[test]
fn releasing_the_resume_click_keeps_stick_movement_until_a_new_click() {
    let click = |pressed| desktop_button(PhysicalControl::MouseButton(1), pressed);
    let mut router = SemanticInputRouter::default();
    let mut frame = stick_frame(0.0, -1.0);
    router.set_context(InputContext::UiFocused);
    // The menu sees the press while the desktop gameplay sample is absent.
    frame.desktop_events = click(true);
    router.route(frame.clone()).unwrap();
    router.set_context(InputContext::Gameplay);
    assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);

    frame.keyboard_mouse = Some(KeyboardMouseFrame {
        activity_sequence: 2,
        ..Default::default()
    });
    frame.desktop_events = Some(Default::default());
    router.route(frame.clone()).unwrap();
    assert_eq!(router.finalize().unwrap().movement, [0.0, -1.0]);

    frame.desktop_events = click(false);
    let keyboard = frame.keyboard_mouse.as_mut().unwrap();
    keyboard.activity_sequence = 3;
    keyboard.mouse_edges.released.push(1);
    router.route(frame.clone()).unwrap();
    let released = router.finalize().unwrap();
    assert_eq!(released.movement, [0.0, -1.0]);
    assert_eq!(released.phases[Action::Attack as usize], Default::default());

    frame.desktop_events = click(true);
    frame.keyboard_mouse = Some(KeyboardMouseFrame {
        activity_sequence: 4,
        mouse_buttons: vec![1],
        ..Default::default()
    });
    router.route(frame).unwrap();
    assert!(router.finalize().unwrap().phases[Action::Attack as usize].pressed);
}

#[test]
fn releasing_escape_after_cursor_recapture_keeps_stick_movement() {
    let escape = |pressed| desktop_button(PhysicalControl::KeyboardUsage(0x29), pressed);
    // The menu clears the key state. Its release can arrive only in the ordered stream.
    for with_key_edge in [false, true] {
        let mut router = SemanticInputRouter::default();
        let mut frame = stick_frame(0.0, -1.0);
        router.set_context(InputContext::UiFocused);
        frame.desktop_events = escape(true);
        router.route(frame.clone()).unwrap();
        router.set_context(InputContext::Gameplay);
        assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);

        let mut keyboard = KeyboardMouseFrame {
            activity_sequence: 2,
            ..Default::default()
        };
        if with_key_edge {
            keyboard.key_edges.released.push(0x29);
        }
        frame.keyboard_mouse = Some(keyboard);
        frame.desktop_events = escape(false);
        router.route(frame.clone()).unwrap();
        let released = router.finalize().unwrap();
        assert_eq!(released.movement, [0.0, -1.0]);
        assert_eq!(released.phases[Action::Menu as usize], Default::default());

        frame.desktop_events = Some(Default::default());
        frame.keyboard_mouse.as_mut().unwrap().key_edges = Default::default();
        router.route(frame).unwrap();
        assert_eq!(router.finalize().unwrap().movement, [0.0, -1.0]);
    }
}

#[test]
fn releasing_a_sampled_resume_click_keeps_stick_movement() {
    let click = |pressed| desktop_button(PhysicalControl::MouseButton(1), pressed);
    for ordered_press in [false, true] {
        let mut router = SemanticInputRouter::default();
        let mut frame = stick_frame(0.0, -1.0);
        router.set_context(InputContext::UiFocused);
        router.route(frame.clone()).unwrap();
        router.finalize().unwrap();

        let mut keyboard = KeyboardMouseFrame {
            activity_sequence: 2,
            mouse_buttons: vec![1],
            ..Default::default()
        };
        keyboard.mouse_edges.pressed.push(1);
        if ordered_press {
            frame.desktop_events = click(true);
        }
        frame.keyboard_mouse = Some(keyboard);
        router.route(frame.clone()).unwrap();
        router.set_context(InputContext::Gameplay);
        let closing = router.finalize().unwrap();
        assert_eq!(closing.movement, [0.0; 2]);
        assert_eq!(closing.phases[Action::Attack as usize], Default::default());

        frame.desktop_events = click(false);
        let keyboard = frame.keyboard_mouse.as_mut().unwrap();
        keyboard.activity_sequence = 3;
        keyboard.mouse_buttons.clear();
        keyboard.mouse_edges.pressed.clear();
        keyboard.mouse_edges.released.push(1);
        router.route(frame).unwrap();
        let released = router.finalize().unwrap();
        assert_eq!(released.movement, [0.0, -1.0]);
        assert_eq!(released.phases[Action::Attack as usize], Default::default());
    }
}

#[test]
fn desktop_return_releases_controller_use_with_the_stick_at_rest() {
    for drift in [0.0, 0.05] {
        let mut router = SemanticInputRouter::default();
        let mut frame = stick_frame(drift, 0.0);
        frame.controllers[0].axes[4] = 1.0;
        router.route(frame.clone()).unwrap();
        assert!(router.finalize().unwrap().phases[Action::Use as usize].held);

        frame.keyboard_mouse = Some(KeyboardMouseFrame {
            activity_sequence: 2,
            ..Default::default()
        });
        router.route(frame).unwrap();
        let returned = router.finalize().unwrap();
        assert_eq!(returned.input_mode, InputMode::KeyboardMouse);
        assert!(returned.phases[Action::Use as usize].released);
        assert!(!returned.phases[Action::Use as usize].held);
    }
}

#[test]
fn stick_held_in_a_menu_resumes_after_the_transition_unless_the_session_changed() {
    for session_changed in [false, true] {
        let mut router = SemanticInputRouter::default();
        let frame = stick_frame(0.0, 1.0);
        router.set_context(InputContext::UiFocused);
        router.route(frame.clone()).unwrap();
        router.finalize().unwrap();
        if session_changed {
            router.release_all(ReleaseReason::SessionReplaced);
            router.route(frame.clone()).unwrap();
            router.finalize().unwrap();
        }

        router.set_context(InputContext::Gameplay);
        router.route(frame.clone()).unwrap();
        assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);
        router.route(frame).unwrap();
        let expected = if session_changed {
            [0.0; 2]
        } else {
            [0.0, 1.0]
        };
        assert_eq!(router.finalize().unwrap().movement, expected);
    }
}

#[test]
fn an_axis_with_another_action_waits_for_center_after_a_menu() {
    let mut bindings = ControlSettings::default().bindings().to_vec();
    bindings.push(ActionBinding {
        action: Action::Use,
        context: InputContext::Gameplay,
        chord: empty_chord(PhysicalControl::GamepadAxis {
            axis: 0,
            direction: AxisDirection::Positive,
        }),
    });
    let settings = ControlSettings::new(bindings, 1.0, 1.0, 1.0, false, false, 0.0, 0.0).unwrap();
    let mut router = SemanticInputRouter::default();
    router.replace_bindings(settings).unwrap();
    router.set_context(InputContext::UiFocused);
    let mut frame = stick_frame(0.5, 0.5);
    frame.controllers[0].axes[2] = 0.5;
    router.route(frame.clone()).unwrap();
    assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);
    router.route(frame.clone()).unwrap();
    router.set_context(InputContext::Gameplay);
    assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);

    // The first gameplay sample has reversed direction without crossing a sampled neutral.
    frame.controllers[0].activity_sequence = 2;
    frame.controllers[0].axes[1] = -0.75;
    router.route(frame).unwrap();
    let resumed = router.finalize().unwrap();
    assert_eq!(resumed.movement, [0.0, -0.75]);
    assert!(resumed.look_delta[0] > 0.0);
    assert_eq!(resumed.phases[Action::Use as usize], Default::default());
}

/// A screen press ends in the batch that holds a new click, which must still act.
#[test]
fn a_new_click_in_the_batch_that_releases_resume_takes_over_from_the_stick() {
    let mut router = SemanticInputRouter::default();
    let mut frame = stick_frame(0.0, -1.0);
    router.set_context(InputContext::UiFocused);
    let mut keyboard = KeyboardMouseFrame {
        activity_sequence: 2,
        mouse_buttons: vec![1],
        ..Default::default()
    };
    keyboard.mouse_edges.pressed.push(1);
    frame.keyboard_mouse = Some(keyboard);
    frame.desktop_events = desktop_button(PhysicalControl::MouseButton(1), true);
    router.route(frame.clone()).unwrap();
    router.set_context(InputContext::Gameplay);
    router.finalize().unwrap();

    let mut events = desktop_button(PhysicalControl::MouseButton(1), false).unwrap();
    events.push(semantic_input::DesktopEvent::Button {
        control: PhysicalControl::MouseButton(1),
        pressed: true,
        modifiers: Default::default(),
    });
    frame.desktop_events = Some(events);
    let keyboard = frame.keyboard_mouse.as_mut().unwrap();
    keyboard.activity_sequence = 3;
    keyboard.mouse_edges.released.push(1);
    router.route(frame).unwrap();
    let clicked = router.finalize().unwrap();
    assert_eq!(clicked.input_mode, InputMode::KeyboardMouse);
    assert!(clicked.phases[Action::Attack as usize].pressed);
}

/// Mouse motion belongs to the screen that closes on that frame.
#[test]
fn mouse_motion_on_the_closing_frame_leaves_gameplay_to_the_held_stick() {
    let mut router = SemanticInputRouter::default();
    let mut frame = stick_frame(0.0, -1.0);
    router.set_context(InputContext::UiFocused);
    router.route(frame.clone()).unwrap();
    router.finalize().unwrap();
    frame.keyboard_mouse = Some(KeyboardMouseFrame {
        activity_sequence: 2,
        mouse_motion: [3.0, 0.0],
        ..Default::default()
    });
    router.route(frame.clone()).unwrap();
    router.set_context(InputContext::Gameplay);
    assert_eq!(router.finalize().unwrap().movement, [0.0; 2]);

    let keyboard = frame.keyboard_mouse.as_mut().unwrap();
    keyboard.activity_sequence = 3;
    keyboard.mouse_motion = [0.0; 2];
    router.route(frame).unwrap();
    assert_eq!(router.finalize().unwrap().movement, [0.0, -1.0]);
}

/// A click too short for the sampled state still arrives in the ordered events.
#[test]
fn an_ordered_only_click_takes_over_from_the_held_stick() {
    let mut router = SemanticInputRouter::default();
    let mut frame = stick_frame(0.0, -1.0);
    router.route(frame.clone()).unwrap();
    assert_eq!(router.finalize().unwrap().input_mode, InputMode::GamePad);
    frame.keyboard_mouse = Some(KeyboardMouseFrame {
        activity_sequence: 2,
        ..Default::default()
    });
    let mut events = desktop_button(PhysicalControl::MouseButton(1), true).unwrap();
    events.push(semantic_input::DesktopEvent::Button {
        control: PhysicalControl::MouseButton(1),
        pressed: false,
        modifiers: Default::default(),
    });
    frame.desktop_events = Some(events);
    router.route(frame).unwrap();
    assert!(router.finalize().unwrap().phases[Action::Attack as usize].pressed);
}

#[test]
fn held_ui_accept_cannot_become_gameplay_jump_after_context_return() {
    let mut router = SemanticInputRouter::default();
    router.set_context(InputContext::UiFocused);
    let held_accept = ControllerFrame {
        device_id: 7,
        activity_sequence: 1,
        buttons: vec![0],
        ..ControllerFrame::default()
    };
    router
        .route(DeviceFrame {
            controllers: vec![held_accept.clone()],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert!(router.finalize().unwrap().phases[Action::UiAccept as usize].pressed);

    router.set_context(InputContext::Gameplay);
    router
        .route(DeviceFrame {
            controllers: vec![held_accept.clone()],
            ..DeviceFrame::default()
        })
        .unwrap();
    let transition = router.finalize().unwrap();
    assert_eq!(transition.movement, [0.0, 0.0]);
    assert_eq!(transition.phases[Action::Jump as usize], Default::default());

    router
        .route(DeviceFrame {
            controllers: vec![held_accept],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(
        router.finalize().unwrap().phases[Action::Jump as usize],
        Default::default()
    );

    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
                activity_sequence: 2,
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    router.finalize().unwrap();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
                activity_sequence: 3,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert!(router.finalize().unwrap().phases[Action::Jump as usize].pressed);
}

#[test]
fn held_ui_cancel_cannot_become_gameplay_sneak_after_context_return() {
    let mut router = SemanticInputRouter::default();
    router.set_context(InputContext::UiFocused);
    let held_cancel = ControllerFrame {
        device_id: 7,
        activity_sequence: 1,
        buttons: vec![1],
        ..ControllerFrame::default()
    };
    router
        .route(DeviceFrame {
            controllers: vec![held_cancel.clone()],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert!(router.finalize().unwrap().phases[Action::UiCancel as usize].pressed);

    router.set_context(InputContext::Gameplay);
    for _ in 0..2 {
        router
            .route(DeviceFrame {
                controllers: vec![held_cancel.clone()],
                ..DeviceFrame::default()
            })
            .unwrap();
        assert_eq!(
            router.finalize().unwrap().phases[Action::Sneak as usize],
            Default::default()
        );
    }
}

#[test]
fn focus_loss_is_a_neutral_barrier_before_physics_and_requires_rearm() {
    let mut router = SemanticInputRouter::default();
    let held = KeyboardMouseFrame {
        activity_sequence: 1,
        keys: vec![0x1a, 0x2c],
        ..KeyboardMouseFrame::default()
    };
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(held.clone()),
            ..DeviceFrame::default()
        })
        .unwrap();
    router.finalize().unwrap();

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 2,
                ..KeyboardMouseFrame::default()
            }),
            window_focus_lost: true,
            ..DeviceFrame::default()
        })
        .unwrap();
    let unfocused = router.finalize().unwrap();
    assert_eq!(unfocused.movement, [0.0, 0.0]);
    assert!(unfocused.phases[Action::MoveForward as usize].released);
    assert!(unfocused.phases[Action::Jump as usize].released);

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 3,
                ..held
            }),
            ..DeviceFrame::default()
        })
        .unwrap();
    let still_held = router.finalize().unwrap();
    assert_eq!(still_held.movement, [0.0, 0.0]);
    assert!(!still_held.phases[Action::Jump as usize].pressed);
    assert!(!still_held.phases[Action::Jump as usize].held);
}

#[test]
fn focus_loss_frame_suppresses_its_own_mouse_motion() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                mouse_motion: [8.0, -4.0],
                ..KeyboardMouseFrame::default()
            }),
            window_focus_lost: true,
            ..DeviceFrame::default()
        })
        .unwrap();

    assert_eq!(router.finalize().unwrap().look_delta, [0.0, 0.0]);
}

#[test]
fn actual_controller_disconnect_releases_once_and_reconnect_waits_for_neutral() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
                activity_sequence: 1,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert!(router.finalize().unwrap().phases[Action::Jump as usize].held);

    router
        .route(DeviceFrame {
            disconnected_controllers: vec![7],
            ..DeviceFrame::default()
        })
        .unwrap();
    let disconnected = router.finalize().unwrap();
    assert!(disconnected.phases[Action::Jump as usize].released);
    assert_eq!(
        disconnected.release_reasons[Action::Jump as usize],
        Some(ReleaseReason::ControllerDisconnected)
    );

    router.route(DeviceFrame::default()).unwrap();
    let next = router.finalize().unwrap();
    assert!(!next.phases[Action::Jump as usize].released);
    assert_eq!(next.release_reasons[Action::Jump as usize], None);

    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
                activity_sequence: 2,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(
        router.finalize().unwrap().phases[Action::Jump as usize],
        Default::default()
    );
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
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
                device_id: 7,
                activity_sequence: 4,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert!(router.finalize().unwrap().phases[Action::Jump as usize].pressed);
}

#[test]
fn inactive_mode_controller_disconnect_still_quarantines_reconnect_until_neutral() {
    let mut router = SemanticInputRouter::default();
    let keyboard = KeyboardMouseFrame {
        activity_sequence: 2,
        keys: vec![0x1a],
        ..KeyboardMouseFrame::default()
    };
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard.clone()),
            controllers: vec![ControllerFrame {
                device_id: 7,
                activity_sequence: 1,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(
        router.finalize().unwrap().input_mode,
        semantic_input::InputMode::KeyboardMouse
    );

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard),
            disconnected_controllers: vec![7],
            ..DeviceFrame::default()
        })
        .unwrap();
    let keyboard_owned = router.finalize().unwrap();
    assert_eq!(keyboard_owned.movement, [0.0, 1.0]);
    assert!(!keyboard_owned.phases[Action::MoveForward as usize].released);
    assert_eq!(
        keyboard_owned.release_reasons[Action::MoveForward as usize],
        None
    );

    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
                activity_sequence: 3,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert_eq!(
        router.finalize().unwrap().phases[Action::Jump as usize],
        Default::default()
    );
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
                activity_sequence: 4,
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    router.finalize().unwrap();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
                activity_sequence: 5,
                buttons: vec![0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert!(router.finalize().unwrap().phases[Action::Jump as usize].pressed);
}
