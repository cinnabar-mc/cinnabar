/// A complete physical tap retains both edges without pretending the button is still held.
#[test]
fn a_subframe_jump_tap_preserves_both_raw_edges() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                key_edges: semantic_input::ButtonEdges {
                    pressed: vec![0x2c],
                    released: vec![0x2c],
                },
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let input = router.finalize().unwrap();
    let jump = input.phases[Action::Jump as usize];
    assert!(jump.pressed && jump.released);
    assert!(!jump.held);
}

/// Opposing and diagonal keyboard buttons remain independent of their normalized vector.
#[test]
fn digital_directions_survive_vector_cancellation() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                keys: vec![0x1a, 0x16, 0x07],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let input = router.finalize().unwrap();
    assert_eq!(input.movement, [1.0, 0.0]);
    assert!(
        input.movement_buttons.forward
            && input.movement_buttons.backward
            && input.movement_buttons.right
    );
    assert!(!input.movement_buttons.left);
}

/// Analogue stick movement never fabricates a digital direction button.
#[test]
fn analogue_movement_has_no_digital_directions() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                activity_sequence: 1,
                axes: [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let input = router.finalize().unwrap();
    assert!(input.movement[0] > 0.0 && input.movement[1] > 0.0);
    assert_eq!(
        input.movement_buttons,
        semantic_input::MovementButtons::default()
    );
}

/// A controller tap ending within one frame can select its device and publish both edges.
#[test]
fn a_subframe_controller_tap_preserves_both_raw_edges() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            controllers: vec![ControllerFrame {
                activity_sequence: 1,
                button_edges: semantic_input::ButtonEdges {
                    pressed: vec![0],
                    released: vec![0],
                },
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let input = router.finalize().unwrap();
    assert_eq!(input.input_mode, semantic_input::InputMode::GamePad);
    let jump = input.phases[Action::Jump as usize];
    assert!(jump.pressed && jump.released);
    assert!(!jump.held);
}

/// A completed tap is already released and cannot quarantine a new authority's fresh press.
#[test]
fn finalized_tap_does_not_quarantine_the_next_authority_press() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                key_edges: semantic_input::ButtonEdges {
                    pressed: vec![0x2c],
                    released: vec![0x2c],
                },
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let tap = router.finalize().unwrap();
    assert!(tap.phases[Action::Jump as usize].released);
    router.replace_authority(InputAuthorityGeneration::new(NonZeroU64::new(2).unwrap()));
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 2,
                keys: vec![0x2c],
                key_edges: semantic_input::ButtonEdges {
                    pressed: vec![0x2c],
                    released: vec![],
                },
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    let next = router.finalize().unwrap();
    assert_eq!(next.authority_generation.get(), NonZeroU64::new(2).unwrap());
    assert!(next.phases[Action::Jump as usize].pressed);
    assert!(next.phases[Action::Jump as usize].held);
}

/// A pending tap belongs to the old authority and must not leak into its replacement.
#[test]
fn pending_tap_is_quarantined_when_authority_changes_before_finalize() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                activity_sequence: 1,
                key_edges: semantic_input::ButtonEdges {
                    pressed: vec![0x2c],
                    released: vec![0x2c],
                },
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    router.replace_authority(InputAuthorityGeneration::new(NonZeroU64::new(2).unwrap()));
    let next = router.finalize().unwrap();
    assert_eq!(next.phases[Action::Jump as usize], Default::default());
}
/// The D-pad moves the player at full strength, and a diagonal keeps a unit vector.
#[test]
fn dpad_directions_route_as_touch_movement() {
    for (delta, expected) in [
        ([0.0, 1.0], [0.0, 1.0]),
        ([-1.0, 0.0], [-1.0, 0.0]),
        (
            [1.0, 1.0],
            [std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2],
        ),
    ] {
        let mut router = SemanticInputRouter::default();
        router
            .route(DeviceFrame {
                touches: vec![semantic_input::TouchContact {
                    contact_id: 1,
                    activity_sequence: 1,
                    position: [0.1, 0.8],
                    delta,
                    hit_id: Some(semantic_input::touch::DPAD),
                }],
                ..Default::default()
            })
            .unwrap();
        let input = router.finalize().unwrap();
        assert!(
            input
                .raw_movement
                .iter()
                .zip(expected)
                .all(|(actual, expected)| (actual - expected).abs() < 0.000_1),
            "{delta:?}: {:?}",
            input.raw_movement
        );
    }
}

/// Joystick and processed movement retain their separately rounded float products.
#[test]
fn touch_movement_normalization_keeps_float_product_rounding() {
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            touches: vec![semantic_input::TouchContact {
                contact_id: 1,
                activity_sequence: 1,
                position: [0.25, 0.75],
                delta: [0.701, 0.714],
                hit_id: Some(semantic_input::touch::JOYSTICK),
            }],
            ..Default::default()
        })
        .unwrap();
    let input = router.finalize().unwrap();
    let expected = [0x3f33_5945, 0x3f36_acbb];
    assert_eq!(input.movement.map(f32::to_bits), [0x3f33_5944, 0x3f36_acba]);
    assert_eq!(input.raw_movement.map(f32::to_bits), expected);
    assert_eq!(input.analogue_movement.map(f32::to_bits), expected);
}

#[test]
fn dpad_directions_are_digital_buttons() {
    let button = semantic_input::MovementButtons::default;
    for (delta, expected) in [
        (
            [0.0, 1.0],
            semantic_input::MovementButtons {
                forward: true,
                ..button()
            },
        ),
        (
            [-1.0, 1.0],
            semantic_input::MovementButtons {
                forward_left: true,
                ..button()
            },
        ),
        (
            [1.0, 1.0],
            semantic_input::MovementButtons {
                forward_right: true,
                ..button()
            },
        ),
        (
            [-1.0, 0.0],
            semantic_input::MovementButtons {
                left: true,
                ..button()
            },
        ),
        (
            [0.0, -1.0],
            semantic_input::MovementButtons {
                backward: true,
                ..button()
            },
        ),
        ([0.0, 0.0], button()),
    ] {
        let mut router = semantic_input::SemanticInputRouter::default();
        router
            .route(semantic_input::DeviceFrame {
                touches: vec![semantic_input::TouchContact {
                    contact_id: 1,
                    activity_sequence: 1,
                    position: [0.2, 0.8],
                    delta,
                    hit_id: Some(semantic_input::touch::DPAD),
                }],
                ..Default::default()
            })
            .unwrap();
        let snapshot = router.finalize().unwrap();
        assert_eq!(snapshot.movement_buttons, expected, "{delta:?}");
        assert_eq!(snapshot.analogue_movement, [0.0; 2]);
        assert_eq!(
            snapshot.movement,
            semantic_input::clamp_movement_vector(delta)
        );
    }
}
