//! Attack taps decide whether Use in the same frame may continue.

use super::*;
use gameplay::melee::{Crosshair, PressContext, resolve_and_send};

/// Resolves one attack against a supplied crosshair and admits its packets to the fixture FIFO.
pub(super) fn admit_attack(world: &mut World, crosshair: Crosshair, mode: PlayerInputMode) -> bool {
    let state = world
        .resource::<MovementTicker>()
        .build_action_state()
        .unwrap();
    let press = PressContext {
        refused_destroy: None,
        actor_life: None,
        tick: state.tick.saturating_add(1),
        player_position: state.position,
        input_mode: mode,
        local_runtime_id: 42,
        selection: verified_use_selection(
            world.resource::<client_state::PlayerRuntime>(),
            world.resource::<UiRuntimeResource>(),
        ),
        swing_duration: 6,
        creative: false,
        item_attack: None,
        attack_cooldown: None,
        now_millis: world.resource::<Time<Real>>().elapsed().as_millis() as u64,
    };
    world.resource_scope(|world, mut melee: Mut<MeleeRuntime>| {
        assert!(melee.observe_input(true, false));
        let network = world.resource::<NetworkHandle<PackApplication>>();
        resolve_and_send(
            &mut melee,
            &mut SwingTracker::default(),
            crosshair,
            &press,
            press.now_millis,
            |packets| network.send_inventory_packets(packets),
        )
    })
}

#[test]
fn post_attack_placement_still_waits_after_a_survival_touch_miss() {
    let (mut world, mut captured) =
        floor_fixture([4.5, 2.620_01, 8.32], Quat::from_rotation_x(-0.9601));
    assert!(admit_attack(
        &mut world,
        Crosshair::Miss,
        PlayerInputMode::Touch
    ));

    touch_tests::touch_use(&mut world, false);
    let press = touch_tests::touch_use(&mut world, true);
    assert_eq!(press.input_mode, semantic_input::InputMode::Touch);
    assert!(press.phases[Action::Use as usize].pressed);
    world.run_system_cached(produce_block_use).unwrap();
    assert!(transaction_targets(&mut captured).is_empty());

    touch_tests::touch_use(&mut world, false);
    world.run_system_cached(produce_block_use).unwrap();
    world
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(201));
    touch_tests::touch_use(&mut world, true);
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(
        captured
            .drain()
            .iter()
            .filter_map(frame_picks::successful_placement)
            .count(),
        1
    );
}

/// Drives a tapped attack plus a Use press in one frame; melee resolves the attack against
/// `crosshair` before the next frame. Returns the block transactions sent over both frames.
fn attack_tap_then_use(crosshair: gameplay::melee::Crosshair) -> Vec<[i32; 3]> {
    let (mut world, mut captured) = fixture();
    let mut router = crate::semantic_controls::SemanticInputRuntime::default();
    let frame = |router: &mut crate::semantic_controls::SemanticInputRuntime, tap: bool| {
        router
            .route_and_finalize(semantic_input::DeviceFrame {
                keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                    mouse_buttons: vec![2],
                    mouse_edges: semantic_input::ButtonEdges {
                        pressed: if tap { vec![1, 2] } else { Vec::new() },
                        released: if tap { vec![1] } else { Vec::new() },
                    },
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap()
    };
    let tapped = frame(&mut router, true);
    let attack = tapped.phases[Action::Attack as usize];
    assert!(
        attack.pressed && !attack.held,
        "the attack was tapped between frames"
    );
    assert!(tapped.phases[Action::Use as usize].pressed);
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(tapped),
    ));
    world.run_system_cached(produce_block_use).unwrap();
    // Melee runs later in the frame and resolves the same tap.
    let mut melee = world.resource_mut::<client_interaction::melee::MeleeRuntime>();
    assert!(melee.observe_input(true, false));
    melee.resolve(
        crosshair,
        &gameplay::melee::PressContext {
            refused_destroy: None,
            actor_life: None,
            tick: 102,
            player_position: [4.5, 2.620_01, 8.5],
            input_mode: protocol::PlayerInputMode::Mouse,
            local_runtime_id: 42,
            selection: None,
            swing_duration: 6,
            creative: false,
            item_attack: None,
            attack_cooldown: None,
            now_millis: 1_000,
        },
        &mut gameplay::melee::SwingTracker::default(),
    );
    let held = frame(&mut router, false);
    assert!(!held.phases[Action::Use as usize].pressed);
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(held),
    ));
    world.run_system_cached(produce_block_use).unwrap();
    transaction_targets(&mut captured)
}

/// An attack handled first holds off a Use pressed in the same frame: only the hit lands.
#[test]
fn a_tapped_actor_attack_holds_off_the_same_frame_use() {
    let hit = gameplay::melee::Crosshair::Actor(gameplay::melee::ActorHit {
        runtime_id: 9,
        distance: 2.0,
        point: [4.5, 2.5, 6.5],
    });
    assert!(attack_tap_then_use(hit).is_empty());
}

/// A tap that only swings at a block leaves the Use to resolve on the next frame.
#[test]
fn a_tapped_block_attack_lets_the_same_frame_use_follow() {
    assert_eq!(
        attack_tap_then_use(gameplay::melee::Crosshair::Block),
        [[4, 2, 6]]
    );
}
