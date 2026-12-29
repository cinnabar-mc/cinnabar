use super::eased_move::Floor;
use super::*;

/// Teleports the player to `position` facing `yaw`, stamped `tick`.
fn teleport(position: [f32; 3], yaw: f32, tick: u64) -> CommittedControlEvent {
    CommittedControlEvent::MovePlayer {
        sequence: 3,
        riding_actor_resolved: false,
        source_cohort: None,
        movement: protocol::MovePlayerEvent {
            runtime_id: 42,
            position,
            yaw,
            head_yaw: yaw,
            mode: protocol::MovePlayerMode::Teleport,
            teleported: true,
            on_ground: true,
            source_tick: tick,
            ..Default::default()
        },
        resolved: ResolvedServerPosition {
            position,
            surface_anchor: None,
        },
    }
}

/// Corrects the player to rest at `position` after `tick`.
fn correction(position: [f32; 3], tick: u64) -> CommittedControlEvent {
    CommittedControlEvent::PlayerMovementCorrection {
        sequence: 4,
        correction: protocol::PlayerMovementCorrectionEvent {
            position,
            delta: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            subject: protocol::MovementCorrectionSubject::Player,
            on_ground: true,
            tick,
            vehicle_angular_velocity: None,
        },
        resolved: ResolvedServerPosition {
            position,
            surface_anchor: None,
        },
    }
}

/// The last tick before a turning teleport arrived already walks the new way when a later
/// correction replays it, as in retail recordings of such teleports.
#[test]
fn a_replay_walks_the_way_the_teleport_turned_the_player() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    let walk = |movement: &mut MovementTicker, physics: &mut LocalPhysicsController, yaw| {
        crate::movement::settle_server_writes(movement, physics, &Floor);
        let input = sim::MovementInput {
            forward: 1.0,
            yaw_degrees: yaw,
            ..sim::MovementInput::default()
        };
        let frame = physics.advance(simulation_clock::TICK_DURATION, input, &Floor);
        for sample in frame.samples {
            movement.enqueue_completed_physics(sample).unwrap();
        }
    };
    let mut apply = |movement: &mut MovementTicker, physics: &mut LocalPhysicsController, event| {
        CommittedGameplayState {
            movement,
            physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(event, &Floor, |_| {});
    };
    for _ in 0..4 {
        walk(&mut movement, &mut physics, 0.0);
    }
    let newest = physics.state().unwrap().tick;
    let target = [2.5, physics.network_position().unwrap()[1], 2.5];
    apply(
        &mut movement,
        &mut physics,
        teleport(target, 90.0, newest - 2),
    );
    walk(&mut movement, &mut physics, 90.0);
    apply(&mut movement, &mut physics, correction(target, newest - 1));
    walk(&mut movement, &mut physics, 90.0);

    let [x, _, z] = physics.network_position().unwrap();
    assert!((z - target[2]).abs() < 1.0e-6, "{z}");
    // Three steps from rest: the turned tick, the one after it and the live one.
    assert!((target[0] - x - 0.430_231).abs() < 1.0e-5, "{x}");
}
