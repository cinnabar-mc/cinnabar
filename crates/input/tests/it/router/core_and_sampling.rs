#[test]
fn keyboard_jump_has_physical_edges_and_held_state() {
    let mut router = SemanticInputRouter::default();
    let mut keyboard = KeyboardMouseFrame {
        activity_sequence: 1,
        ..KeyboardMouseFrame::default()
    };
    keyboard.keys.push(0x2c); // USB HID Space

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard.clone()),
            ..DeviceFrame::default()
        })
        .unwrap();
    let pressed = router.finalize().unwrap();
    assert!(pressed.phases[Action::Jump as usize].pressed);
    assert!(pressed.phases[Action::Jump as usize].held);
    assert!(!pressed.phases[Action::Jump as usize].released);

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard),
            ..DeviceFrame::default()
        })
        .unwrap();
    let repeated = router.finalize().unwrap();
    assert!(!repeated.phases[Action::Jump as usize].pressed);
    assert!(repeated.phases[Action::Jump as usize].held);

    router.route(DeviceFrame::default()).unwrap();
    let released = router.finalize().unwrap();
    assert!(released.phases[Action::Jump as usize].released);
    assert!(!released.phases[Action::Jump as usize].held);
}

#[test]
fn route_and_finalize_enforce_exactly_one_pending_frame_transactionally() {
    let mut router = SemanticInputRouter::default();
    assert_eq!(router.finalize(), Err(RouterError::MissingPendingFrame));

    router.route(DeviceFrame::default()).unwrap();
    assert_eq!(
        router.route(DeviceFrame::default()),
        Err(RouterError::PendingFrameAlreadyRouted)
    );
    let first = router.finalize().unwrap();
    assert_eq!(first.frame_sequence.get(), 1);
    assert_eq!(router.finalize(), Err(RouterError::MissingPendingFrame));

    router.route(DeviceFrame::default()).unwrap();
    assert_eq!(router.finalize().unwrap().frame_sequence.get(), 2);
}

#[test]
fn malformed_device_frames_are_rejected_without_consuming_the_slot() {
    let mut router = SemanticInputRouter::default();
    let controllers = (0..=MAX_CONTROLLERS)
        .map(|device_id| ControllerFrame {
            device_id: device_id as u32,
            ..ControllerFrame::default()
        })
        .collect();
    assert_eq!(
        router.route(DeviceFrame {
            controllers,
            ..DeviceFrame::default()
        }),
        Err(RouterError::InvalidFrame(FrameError::TooManyControllers {
            actual: MAX_CONTROLLERS + 1,
            maximum: MAX_CONTROLLERS,
        }))
    );

    let duplicate = ControllerFrame {
        device_id: 7,
        ..ControllerFrame::default()
    };
    assert_eq!(
        router.route(DeviceFrame {
            controllers: vec![duplicate.clone(), duplicate],
            ..DeviceFrame::default()
        }),
        Err(RouterError::InvalidFrame(FrameError::DuplicateDeviceId(7)))
    );

    router.route(DeviceFrame::default()).unwrap();
    assert_eq!(router.finalize().unwrap().frame_sequence.get(), 1);
}

#[test]
fn axes_are_finite_and_bounded_without_erasing_analogue_magnitude() {
    let mut router = SemanticInputRouter::default();
    let controller = ControllerFrame {
        device_id: 1,
        activity_sequence: 1,
        axes: [0.6, 0.8, 1_000_000.0, -1_000_000.0, 0.0, 0.0, 0.0, 0.0],
        ..ControllerFrame::default()
    };
    router
        .route(DeviceFrame {
            controllers: vec![controller],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert!((snapshot.movement[0] - 0.6).abs() < 0.000_001);
    assert!((snapshot.movement[1] - 0.8).abs() < 0.000_001);
    assert!(snapshot.look_delta.iter().all(|value| value.is_finite()));
    assert!(snapshot.look_delta[0].hypot(snapshot.look_delta[1]) <= MAX_LOOK_DELTA_PER_FRAME);
}

#[test]
fn extreme_finite_stick_axes_clamp_without_collapsing_to_zero() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 1,
                activity_sequence: 1,
                axes: [f32::MAX, f32::MAX, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let movement = router.finalize().unwrap().movement;
    assert!(movement.iter().all(|axis| axis.is_finite()));
    assert!((movement[0].hypot(movement[1]) - 1.0).abs() < 0.000_001);
}

#[test]
fn extreme_finite_mouse_motion_clamps_without_collapsing_to_zero() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                mouse_motion: [f32::MAX, 0.0],
                ..KeyboardMouseFrame::default()
            }),
            ..DeviceFrame::default()
        })
        .unwrap();
    let look = router.finalize().unwrap().look_delta;
    assert!(look.iter().all(|axis| axis.is_finite()));
    assert_eq!(look, [MAX_LOOK_DELTA_PER_FRAME, 0.0]);
}

/// Stick look reaches the camera as deflection whatever the sensitivity option says.
#[test]
fn stick_look_is_routed_as_deflection_and_sensitivity_is_a_unit_option() {
    for sensitivity in [0.0, 0.5, 1.0] {
        let mut router = SemanticInputRouter::default();
        let mut settings = ControlSettings::default();
        settings.gamepad_look_sensitivity = sensitivity;
        router.replace_bindings(settings).unwrap();
        router
            .route(DeviceFrame {
                controllers: vec![ControllerFrame {
                    activity_sequence: 1,
                    axes: [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                    ..ControllerFrame::default()
                }],
                ..DeviceFrame::default()
            })
            .unwrap();
        assert_eq!(router.finalize().unwrap().look_delta, [1.0, 0.0]);
    }
    let mut settings = ControlSettings::default();
    settings.gamepad_look_sensitivity = 1.01;
    assert_eq!(
        SemanticInputRouter::default().replace_bindings(settings),
        Err(BindingError::SensitivityOutOfRange)
    );
}

/// The right trigger attacks and the left trigger uses, as in Bedrock's default layout.
#[test]
fn default_triggers_attack_on_the_right_and_use_on_the_left() {
    const LEFT_TRIGGER: usize = 4;
    const RIGHT_TRIGGER: usize = 5;
    for (trigger, held, idle) in [
        (RIGHT_TRIGGER, Action::Attack, Action::Use),
        (LEFT_TRIGGER, Action::Use, Action::Attack),
    ] {
        let mut axes = [0.0; 8];
        axes[trigger] = 1.0;
        let mut router = SemanticInputRouter::default();
        router
            .route(DeviceFrame {
                controllers: vec![ControllerFrame {
                    activity_sequence: 1,
                    axes,
                    ..ControllerFrame::default()
                }],
                ..DeviceFrame::default()
            })
            .unwrap();
        let snapshot = router.finalize().unwrap();
        assert!(snapshot.phases[held as usize].pressed, "{held:?}");
        assert!(snapshot.phases[held as usize].held, "{held:?}");
        assert_eq!(snapshot.phases[idle as usize], Default::default());
    }
}

/// Mouse look reaches the camera in device counts whatever the sensitivity option says.
#[test]
fn mouse_look_is_routed_in_counts_and_sensitivity_is_a_unit_option() {
    for sensitivity in [0.0, 0.5, 1.0] {
        let mut router = SemanticInputRouter::default();
        let mut settings = ControlSettings::default();
        settings.mouse_sensitivity = sensitivity;
        router.replace_bindings(settings).unwrap();
        router
            .route(DeviceFrame {
                keyboard_mouse: Some(KeyboardMouseFrame {
                    activity_sequence: 1,
                    mouse_motion: [7.0, -3.0],
                    ..KeyboardMouseFrame::default()
                }),
                ..DeviceFrame::default()
            })
            .unwrap();
        assert_eq!(router.finalize().unwrap().look_delta, [7.0, -3.0]);
    }
    let mut settings = ControlSettings::default();
    assert_eq!(
        settings.mouse_sensitivity,
        semantic_input::DEFAULT_LOOK_SENSITIVITY
    );
    settings.mouse_sensitivity = 1.01;
    assert_eq!(
        SemanticInputRouter::default().replace_bindings(settings),
        Err(BindingError::SensitivityOutOfRange)
    );
}

#[test]
fn extreme_finite_touch_drag_clamps_without_non_finite_output() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            touches: vec![semantic_input::TouchContact {
                contact_id: 1,
                activity_sequence: 1,
                position: [0.75, 0.5],
                delta: [f32::MAX, 0.0],
                hit_id: Some(semantic_input::touch::LOOK_RIGHT),
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let look = router.finalize().unwrap().look_delta;
    assert!(look.iter().all(|axis| axis.is_finite()));
    assert_eq!(look, [MAX_LOOK_DELTA_PER_FRAME, 0.0]);
}

#[test]
fn ui_preview_is_read_only_and_rejects_gameplay_actions() {
    let mut router = SemanticInputRouter::default();
    let mut keyboard = KeyboardMouseFrame {
        activity_sequence: 1,
        ..KeyboardMouseFrame::default()
    };
    keyboard.keys.push(0x29); // Escape
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard),
            ..DeviceFrame::default()
        })
        .unwrap();

    let first = router.preview_ui_phase(Action::Menu).unwrap();
    let second = router.preview_ui_phase(Action::Menu).unwrap();
    assert_eq!(first, second);
    assert!(first.pressed);
    assert_eq!(
        router.preview_ui_phase(Action::Jump),
        Err(RouterError::GameplayActionPreview(Action::Jump))
    );
    assert!(router.finalize().unwrap().phases[Action::Menu as usize].pressed);
}

#[test]
fn release_reasons_use_the_documented_priority_and_finalize_barrier() {
    let mut router = SemanticInputRouter::default();
    let mut keyboard = KeyboardMouseFrame {
        activity_sequence: 1,
        ..KeyboardMouseFrame::default()
    };
    keyboard.keys.push(0x2c);
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard),
            ..DeviceFrame::default()
        })
        .unwrap();
    router.finalize().unwrap();

    router.release_all(ReleaseReason::WindowFocusLost);
    router.release_all(ReleaseReason::AuthorityChanged);
    router.route(DeviceFrame::default()).unwrap();
    let released = router.finalize().unwrap();
    assert_eq!(
        released.release_reasons[Action::Jump as usize],
        Some(ReleaseReason::AuthorityChanged)
    );
    assert!(released.phases[Action::Jump as usize].released);
}

#[test]
fn authority_and_context_changes_publish_only_at_finalize() {
    let mut router = SemanticInputRouter::default();
    let generation = InputAuthorityGeneration::new(NonZeroU64::new(9).unwrap());
    router.replace_authority(generation);
    router.set_context(InputContext::UiFocused);
    router.route(DeviceFrame::default()).unwrap();
    let snapshot = router.finalize().unwrap();
    assert_eq!(snapshot.authority_generation, generation);
}

#[test]
fn one_key_publishes_edges_for_each_action_sharing_it() {
    let chord = empty_chord(PhysicalControl::KeyboardUsage(0x04));
    let bindings = vec![
        ActionBinding {
            action: Action::MoveLeft,
            context: InputContext::Gameplay,
            chord,
        },
        ActionBinding {
            action: Action::MoveRight,
            context: InputContext::Gameplay,
            chord,
        },
    ];
    let settings = ControlSettings::new(bindings, 1.0, 1.0, 1.0, false, false, 0.1, 0.1).unwrap();
    let mut router = SemanticInputRouter::default();
    router.replace_bindings(settings).unwrap();
    let frame = DeviceFrame {
        keyboard_mouse: Some(KeyboardMouseFrame {
            activity_sequence: 1,
            keys: vec![0x04],
            ..Default::default()
        }),
        ..Default::default()
    };
    router.route(frame.clone()).unwrap();
    let pressed = router.finalize().unwrap();
    router.route(frame).unwrap();
    let held = router.finalize().unwrap();
    router.route(Default::default()).unwrap();
    let released = router.finalize().unwrap();
    for action in [Action::MoveLeft, Action::MoveRight] {
        assert!(pressed.phases[action as usize].pressed);
        assert!(pressed.phases[action as usize].held);
        assert!(!held.phases[action as usize].pressed);
        assert!(held.phases[action as usize].held);
        assert!(released.phases[action as usize].released);
        assert!(!released.phases[action as usize].held);
    }
}

#[test]
fn settings_validation_is_bounded_and_atomic() {
    assert!(matches!(
        ControlSettings::new(
            vec![ActionBinding {
                action: Action::Jump,
                context: InputContext::Gameplay,
                chord: empty_chord(PhysicalControl::GamepadAxis {
                    axis: 8,
                    direction: AxisDirection::Positive,
                }),
            }],
            1.0,
            1.0,
            1.0,
            false,
            false,
            0.1,
            0.1,
        ),
        Err(BindingError::UnknownPhysicalCode)
    ));
}

#[test]
fn ui_navigation_is_one_shot_and_does_not_retrigger_while_held() {
    let mut router = SemanticInputRouter::default();
    router.set_context(InputContext::UiFocused);
    let keyboard = KeyboardMouseFrame {
        activity_sequence: 1,
        keys: vec![0x52], // Up arrow
        ..KeyboardMouseFrame::default()
    };
    for expected_pressed in [true, false] {
        router
            .route(DeviceFrame {
                keyboard_mouse: Some(keyboard.clone()),
                ..DeviceFrame::default()
            })
            .unwrap();
        let phase = router.finalize().unwrap().phases[Action::UiUp as usize];
        assert_eq!(phase.pressed, expected_pressed);
        assert!(!phase.held);
        assert!(!phase.released);
    }
}

#[test]
fn controller_disconnect_does_not_release_keyboard_owned_actions() {
    let mut router = SemanticInputRouter::default();
    let keyboard = KeyboardMouseFrame {
        activity_sequence: 2,
        keys: vec![0x2c],
        ..KeyboardMouseFrame::default()
    };
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard.clone()),
            ..DeviceFrame::default()
        })
        .unwrap();
    router.finalize().unwrap();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard),
            disconnected_controllers: vec![7],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert!(snapshot.phases[Action::Jump as usize].held);
    assert!(!snapshot.phases[Action::Jump as usize].released);
    assert_eq!(snapshot.release_reasons[Action::Jump as usize], None);
}

#[test]
fn inverted_look_has_one_semantic_direction() {
    let settings = ControlSettings::new(
        ControlSettings::default().bindings().to_vec(),
        1.0,
        1.0,
        1.0,
        true,
        false,
        0.15,
        0.15,
    )
    .unwrap();
    let mut router = SemanticInputRouter::default();
    router.replace_bindings(settings).unwrap();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                mouse_motion: [0.0, 4.0],
                ..KeyboardMouseFrame::default()
            }),
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert!(snapshot.phases[Action::LookUp as usize].held);
    assert!(!snapshot.phases[Action::LookDown as usize].held);
}

#[test]
fn binding_replacement_revalidates_public_numeric_fields_atomically() {
    let mut router = SemanticInputRouter::default();
    let keyboard = KeyboardMouseFrame {
        activity_sequence: 1,
        keys: vec![0x2c],
        ..KeyboardMouseFrame::default()
    };
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard.clone()),
            ..DeviceFrame::default()
        })
        .unwrap();
    router.finalize().unwrap();

    let mut invalid = ControlSettings::default();
    invalid.mouse_sensitivity = f32::NAN;
    assert_eq!(
        router.replace_bindings(invalid),
        Err(BindingError::NonFiniteSensitivity)
    );

    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard),
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert!(snapshot.phases[Action::Jump as usize].held);
    assert!(!snapshot.phases[Action::Jump as usize].released);
    assert_eq!(snapshot.release_reasons[Action::Jump as usize], None);
}

#[test]
fn keyboard_key_samples_are_domain_bounded_and_unique() {
    let mut router = SemanticInputRouter::default();
    let oversized = (0..229).map(|index| 0x04 + (index % 228) as u16).collect();
    assert!(matches!(
        router.route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                keys: oversized,
                ..KeyboardMouseFrame::default()
            }),
            ..DeviceFrame::default()
        }),
        Err(RouterError::InvalidFrame(_))
    ));
    assert!(matches!(
        router.route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                keys: vec![0x04, 0x04],
                ..KeyboardMouseFrame::default()
            }),
            ..DeviceFrame::default()
        }),
        Err(RouterError::InvalidFrame(_))
    ));
}

#[test]
fn mouse_button_samples_are_domain_bounded_and_unique() {
    let mut router = SemanticInputRouter::default();
    for buttons in [(0..9).map(|index| 1 + index % 8).collect(), vec![1, 1]] {
        assert!(matches!(
            router.route(DeviceFrame {
                keyboard_mouse: Some(KeyboardMouseFrame {
                    mouse_buttons: buttons,
                    ..KeyboardMouseFrame::default()
                }),
                ..DeviceFrame::default()
            }),
            Err(RouterError::InvalidFrame(_))
        ));
    }
}

#[test]
fn controller_button_samples_are_domain_bounded_and_unique() {
    let mut router = SemanticInputRouter::default();
    for buttons in [(0..33).map(|index| index % 32).collect(), vec![0, 0]] {
        assert!(matches!(
            router.route(DeviceFrame {
                controllers: vec![ControllerFrame {
                    device_id: 1,
                    buttons,
                    ..ControllerFrame::default()
                }],
                ..DeviceFrame::default()
            }),
            Err(RouterError::InvalidFrame(_))
        ));
    }
}

#[test]
fn disconnected_controller_samples_are_slot_bounded_and_unique() {
    let mut router = SemanticInputRouter::default();
    for disconnected_controllers in [vec![0, 1, 2, 3, 4], vec![7, 7]] {
        assert!(matches!(
            router.route(DeviceFrame {
                disconnected_controllers,
                ..DeviceFrame::default()
            }),
            Err(RouterError::InvalidFrame(_))
        ));
    }
    assert!(matches!(
        router.route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 7,
                ..ControllerFrame::default()
            }],
            disconnected_controllers: vec![7],
            ..DeviceFrame::default()
        }),
        Err(RouterError::InvalidFrame(_))
    ));
}

#[test]
fn touch_layout_is_bounded_nonzero_and_unique() {
    assert_eq!(
        TouchControlLayout::new(
            (1..=(MAX_TOUCH_CONTROLS + 1) as u16)
                .map(touch_button)
                .collect()
        ),
        Err(TouchLayoutError::TooManyControls {
            actual: MAX_TOUCH_CONTROLS + 1,
            maximum: MAX_TOUCH_CONTROLS,
        })
    );
    assert_eq!(
        TouchControlLayout::new(vec![touch_button(0)]),
        Err(TouchLayoutError::ZeroControlId)
    );
    assert_eq!(
        TouchControlLayout::new(vec![touch_button(41), touch_button(41)]),
        Err(TouchLayoutError::DuplicateControlId(41))
    );
}

#[test]
fn default_layout_rejects_arbitrary_touch_binding_and_frame_ids() {
    let arbitrary = ActionBinding {
        action: Action::Jump,
        context: InputContext::Gameplay,
        chord: empty_chord(PhysicalControl::TouchControl(999)),
    };
    assert_eq!(
        ControlSettings::new(vec![arbitrary], 1.0, 1.0, 1.0, false, false, 0.1, 0.1),
        Err(BindingError::UnknownPhysicalCode)
    );

    let mut router = SemanticInputRouter::default();
    assert!(matches!(
        router.route(DeviceFrame {
            touches: vec![semantic_input::TouchContact {
                contact_id: 1,
                activity_sequence: 1,
                position: [0.75, 0.75],
                delta: [0.0, 0.0],
                hit_id: Some(999),
            }],
            ..DeviceFrame::default()
        }),
        Err(RouterError::InvalidFrame(FrameError::UnknownTouchControl(
            999
        )))
    ));
}

#[test]
fn keyboard_carriers_keep_digital_buttons_separate_from_analogue_axes() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                keys: vec![0x07, 0x1a], // D + W
                ..KeyboardMouseFrame::default()
            }),
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();

    assert_eq!(
        snapshot.input_mode,
        semantic_input::InputMode::KeyboardMouse
    );
    assert_eq!(snapshot.raw_movement, [1.0, 1.0]);
    assert_eq!(snapshot.analogue_movement, [0.0, 0.0]);
    assert!((snapshot.movement[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.000_001);
    assert!((snapshot.movement[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.000_001);
}

#[test]
fn gamepad_stick_carriers_keep_the_post_deadzone_analogue_sample() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 1,
                activity_sequence: 1,
                axes: [0.6, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();

    assert_eq!(snapshot.input_mode, semantic_input::InputMode::GamePad);
    assert_eq!(snapshot.raw_movement, [0.6, 0.8]);
    assert_eq!(snapshot.analogue_movement, [0.6, 0.8]);
    assert_eq!(snapshot.movement, [0.6, 0.8]);
}

#[test]
fn gamepad_sub_deadzone_stick_reports_zero_in_every_carrier() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                device_id: 1,
                activity_sequence: 1,
                axes: [0.05, 0.05, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ..ControllerFrame::default()
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();

    assert_eq!(snapshot.raw_movement, [0.0, 0.0]);
    assert_eq!(snapshot.analogue_movement, [0.0, 0.0]);
    assert_eq!(snapshot.movement, [0.0, 0.0]);
}

#[test]
fn gamepad_digital_buttons_separate_the_raw_and_analogue_carriers() {
    let mut bindings = ControlSettings::default().bindings().to_vec();
    bindings.push(ActionBinding {
        action: Action::MoveRight,
        context: InputContext::Gameplay,
        chord: empty_chord(PhysicalControl::GamepadButton(14)),
    });
    let settings = ControlSettings::new(bindings, 1.0, 1.0, 1.0, false, false, 0.15, 0.15).unwrap();
    let mut router = SemanticInputRouter::default();
    router.replace_bindings(settings).unwrap();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                button_edges: Default::default(),
                device_id: 1,
                activity_sequence: 1,
                axes: [0.6, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                buttons: vec![14],
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();

    assert_eq!(snapshot.input_mode, semantic_input::InputMode::GamePad);
    assert_eq!(snapshot.raw_movement, [1.0, 0.8]);
    assert_eq!(snapshot.analogue_movement, [0.6, 0.8]);
    let processed_magnitude = snapshot.movement[0].hypot(snapshot.movement[1]);
    assert!((processed_magnitude - 1.0).abs() < 0.000_001);
    assert_ne!(snapshot.movement, snapshot.raw_movement);
    assert_ne!(snapshot.analogue_movement, snapshot.raw_movement);
    assert_ne!(
        snapshot.analogue_movement[0].hypot(snapshot.analogue_movement[1]),
        0.0
    );
}

#[test]
fn right_stick_press_descends_slowly_by_default() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                button_edges: Default::default(),
                device_id: 1,
                activity_sequence: 1,
                axes: [0.0; 8],
                buttons: vec![9],
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();

    assert!(snapshot.phases[Action::FlyDownSlow as usize].held);
    assert!(!snapshot.phases[Action::FlyUpSlow as usize].held);
}

#[test]
fn all_digital_gamepad_layout_reports_an_empty_analogue_axis_sample() {
    let mut bindings = ControlSettings::default().bindings().to_vec();
    for (action, button) in [
        (Action::MoveRight, 14),
        (Action::MoveLeft, 13),
        (Action::MoveForward, 12),
        (Action::MoveBackward, 10),
    ] {
        bindings.push(ActionBinding {
            action,
            context: InputContext::Gameplay,
            chord: empty_chord(PhysicalControl::GamepadButton(button)),
        });
    }
    let settings = ControlSettings::new(bindings, 1.0, 1.0, 1.0, false, false, 0.15, 0.15).unwrap();
    let mut router = SemanticInputRouter::default();
    router.replace_bindings(settings).unwrap();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                button_edges: Default::default(),
                device_id: 1,
                activity_sequence: 1,
                axes: [0.0; 8],
                buttons: vec![12],
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();

    assert_eq!(snapshot.input_mode, semantic_input::InputMode::GamePad);
    assert_eq!(snapshot.raw_movement, [0.0, 1.0]);
    assert_eq!(snapshot.analogue_movement, [0.0, 0.0]);
    assert_eq!(snapshot.movement, [0.0, 1.0]);
}

#[test]
fn touch_joystick_carriers_equal_the_bounded_device_sample() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            touches: vec![semantic_input::TouchContact {
                contact_id: 1,
                activity_sequence: 1,
                position: [0.25, 0.5],
                delta: [0.0, 0.0],
                hit_id: None,
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();

    assert_eq!(snapshot.input_mode, semantic_input::InputMode::Touch);
    assert_eq!(snapshot.raw_movement, [0.0, 1.0]);
    assert_eq!(snapshot.analogue_movement, [0.0, 1.0]);
    assert_eq!(snapshot.movement, [0.0, 1.0]);
}

/// The stick and the look surface are separate fingers that route together, then release.
#[test]
fn stick_and_look_surface_fingers_route_together() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            touches: vec![
                semantic_input::TouchContact {
                    contact_id: 1,
                    activity_sequence: 1,
                    position: [0.8, 0.2],
                    delta: [0.0, 1.0],
                    hit_id: Some(semantic_input::touch::JOYSTICK),
                },
                semantic_input::TouchContact {
                    contact_id: 2,
                    activity_sequence: 2,
                    position: [0.6, 0.5],
                    delta: [0.01, -0.02],
                    hit_id: Some(semantic_input::touch::LOOK_SURFACE),
                },
            ],
            ..DeviceFrame::default()
        })
        .unwrap();
    let snapshot = router.finalize().unwrap();
    assert_eq!(snapshot.movement, [0.0, 1.0]);
    assert!(snapshot.look_delta[0] > 0.0 && snapshot.look_delta[1] < 0.0);
    router.route(DeviceFrame::default()).unwrap();
    let released = router.finalize().unwrap();
    assert_eq!(released.movement, [0.0, 0.0]);
    assert_eq!(released.look_delta, [0.0, 0.0]);
}

#[test]
fn custom_touch_layout_is_shared_by_settings_and_frame_validation() {
    let layout = TouchControlLayout::new(vec![touch_button(55)]).unwrap();
    let settings = ControlSettings::new_with_touch_layout(
        vec![ActionBinding {
            action: Action::Jump,
            context: InputContext::Gameplay,
            chord: empty_chord(PhysicalControl::TouchControl(55)),
        }],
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
                position: [0.75, 0.75],
                delta: [0.0, 0.0],
                hit_id: Some(55),
            }],
            ..DeviceFrame::default()
        })
        .unwrap();
    assert!(router.finalize().unwrap().phases[Action::Jump as usize].pressed);
}
