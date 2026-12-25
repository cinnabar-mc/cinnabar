use super::*;
use semantic_input::{
    ControllerFrame, DeviceFrame, InputMode, KeyboardMouseFrame, TouchContact, touch,
};

/// Publishes the touch Use button through the same router as physical contacts.
fn touch_use(world: &mut World, held: bool) -> semantic_input::ActionSnapshot {
    let snapshot = world
        .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
        .route_and_finalize(DeviceFrame {
            touches: if held {
                vec![TouchContact {
                    contact_id: 1,
                    activity_sequence: 0,
                    position: [0.8, 0.8],
                    delta: [0.0; 2],
                    hit_id: Some(touch::USE),
                }]
            } else {
                Vec::new()
            },
            ..Default::default()
        })
        .unwrap();
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot.clone()),
    ));
    publish_fixed_pick(world);
    snapshot
}

#[test]
fn touch_use_places_a_block_and_release_ends_the_hold() {
    let (mut world, mut captured) =
        floor_fixture([4.5, 2.620_01, 8.32], Quat::from_rotation_x(-0.9601));
    let input = touch_use(&mut world, true);
    assert_eq!(input.input_mode, InputMode::Touch);
    assert!(input.phases[Action::Use as usize].pressed);
    assert!(input.ordered.is_none());

    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 0, 7]]);
    assert_eq!(
        world
            .resource::<BlockUseRuntime>()
            .last_success_destination(),
        Some([4, 1, 7])
    );

    let input = touch_use(&mut world, false);
    assert!(input.phases[Action::Use as usize].released);
    world.run_system_cached(produce_block_use).unwrap();
    assert!(transaction_targets(&mut captured).is_empty());
    assert_eq!(
        world
            .resource::<BlockUseRuntime>()
            .last_success_destination(),
        None
    );

    let input = touch_use(&mut world, true);
    assert!(input.phases[Action::Use as usize].pressed);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 1, 7]]);
}

#[test]
fn held_touch_use_repeats_without_another_press() {
    let (mut world, mut captured) =
        floor_fixture([4.5, 2.620_01, 8.32], Quat::from_rotation_x(-0.9601));
    touch_use(&mut world, true);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 0, 7]]);

    let mut targets = Vec::new();
    for _ in 0..8 {
        let input = touch_use(&mut world, true);
        assert!(!input.phases[Action::Use as usize].pressed);
        assert!(input.phases[Action::Use as usize].held);
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(50));
        world.run_system_cached(produce_block_use).unwrap();
        targets.extend(transaction_targets(&mut captured));
        world
            .run_system_cached(crate::movement::advance_local_physics)
            .unwrap();
    }
    assert_eq!(targets.first(), Some(&[4, 1, 7]));
}

/// Walks forward for one tick from standing and returns whether that tick sprinted.
fn forward_tick_sprints(always_sprint: bool, device: DeviceFrame) -> bool {
    let (mut world, _captured) = floor_fixture([4.5, 2.620_01, 8.32], Quat::IDENTITY);
    assert!(
        world
            .resource_mut::<client_state::PlayerRuntime>()
            .facts
            .apply_hunger_attribute(&protocol::ActorAttribute {
                name: protocol_ids::Attribute::PlayerHunger.wire_name().into(),
                min: 0.0,
                max: 20.0,
                current: 20.0,
                default: Some(20.0),
                modifiers: [].into(),
            })
    );
    let mut settings = client_state::RuntimeSettings::default();
    let mut user = settings.user_settings_update().1.clone();
    user.gameplay.always_sprint = always_sprint;
    settings.replace_user_settings(user);
    world.insert_resource(settings);
    let snapshot = crate::semantic_controls::SemanticInputRuntime::default()
        .route_and_finalize(device)
        .unwrap();
    assert!(snapshot.movement[1] > 0.9, "the device walks forward");
    assert!(!snapshot.phases[Action::Sprint as usize].held);
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
    ));
    world
        .resource_mut::<Time<Real>>()
        .advance_by(simulation_clock::TICK_DURATION);
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
    world
        .resource::<client_interaction::movement::LocalPhysicsController>()
        .sample_at(101)
        .expect("the frame simulated a tick")
        .processed
        .sprinting
}

#[test]
fn always_sprint_applies_to_touch_and_keyboard_but_not_gamepads() {
    let stick = DeviceFrame {
        touches: vec![TouchContact {
            contact_id: 1,
            activity_sequence: 1,
            position: [0.2, 0.8],
            delta: [0.0, 1.0],
            hit_id: Some(touch::JOYSTICK),
        }],
        ..Default::default()
    };
    let keyboard = DeviceFrame {
        keyboard_mouse: Some(KeyboardMouseFrame {
            activity_sequence: 1,
            keys: vec![0x1a],
            ..Default::default()
        }),
        ..Default::default()
    };
    let gamepad = DeviceFrame {
        controllers: vec![ControllerFrame {
            activity_sequence: 1,
            axes: [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(forward_tick_sprints(true, stick.clone()));
    assert!(!forward_tick_sprints(false, stick));
    assert!(forward_tick_sprints(true, keyboard));
    assert!(!forward_tick_sprints(true, gamepad));
}
