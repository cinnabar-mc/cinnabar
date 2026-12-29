use std::time::Duration;

use super::coordination::physics_authority_fault_for_frame;
use super::{
    LocalPhysicsController, MAX_LOCAL_PHYSICS_TICKS_PER_FRAME, MovementOutboxReconciliation,
    MovementSendError, MovementSource, MovementTicker, OUTBOX_CAPACITY, PhysicsAuthorityFault,
    PhysicsAuthorityGate, PhysicsCollisionRegistries, PhysicsCorrectionMode,
    PhysicsCorrectionOutcome, PhysicsMovementSample, PhysicsSampleContext,
    PhysicsTickEvidenceContext, ProcessedMovementState, flush_player_auth_inputs,
    physics_movement_input, reconcile_candidate_physics_correction, reconcile_timeline_rewind,
};
use crate::test_support::movement_speed_attribute as attribute;
use assets::{NetworkIdMode, RegistryRecord, read_registry_for_protocol};
use protocol::{PlayerInputFlags, PlayerInputMode};
use sha2::{Digest, Sha256};
use sim::{
    Aabb, CollisionIdSpace, CollisionQuery, CollisionRegistryIdentity, CollisionWorld,
    MovementInput, Vec3, WorldCollisionIdentity, WorldQueryError,
};

#[path = "transport_tests.rs"]
mod transport_tests;

mod auto_jump;
mod batch_order;
#[path = "integration_tests/crouch_camera.rs"]
mod crouch_camera;
mod far_from_origin;
mod frame_sprint_speed;
mod geyser;
mod held_correction;
mod input_lock_sources;
mod interact_rotation;
mod kept_body;
mod refused_sprint;
mod replay_live_speed;
mod riptide;
mod server_flags;
mod sneak_sync;
mod swim_sprint_replay;

/// Asserts a rewound controller holds the state on-time delivery reaches, apart from the movement
/// request, which a rewind leaves at the live tick's value.
#[track_caller]
pub(super) fn assert_replayed_state(
    replayed: &LocalPhysicsController,
    on_time: &LocalPhysicsController,
) {
    let on_time = on_time.state().expect("on-time state");
    let mut replayed = replayed.state().expect("replayed state").clone();
    replayed.requested_movement = on_time.requested_movement;
    assert_eq!(&replayed, on_time);
}

pub(super) fn evidence_context() -> PhysicsTickEvidenceContext {
    PhysicsTickEvidenceContext {
        fifo_sequence: 40,
        pose_generation: 101,
        dimension: 0,
        perspective: semantic_input::PerspectiveMode::FirstPerson,
        camera_blocked: false,
        camera_fallback: false,
        local_avatar_visible: false,
        look_delta: [0.25, -0.5],
        outbound_authorized: true,
        outbox_depth: 1,
        outbox_drops: 0,
        free_camera_packet_count: 0,
    }
}

fn fixture_world_identity(seed: u8) -> WorldCollisionIdentity {
    WorldCollisionIdentity::new(
        CollisionRegistryIdentity {
            protocol: 1001,
            id_space: CollisionIdSpace::Sequential,
            preg_sha256: [seed; 32],
        },
        [],
    )
    .unwrap()
}

fn completed_sample(tick: u64, position: [f32; 3]) -> PhysicsMovementSample {
    PhysicsMovementSample {
        tick,
        position,
        movement: [0.125, -0.0784, -0.25],
        velocity: [0.125, -0.0784, -0.25],
        move_vector: [0.0, 1.0],
        raw_move_vector: [0.0, 1.0],
        analogue_move_vector: [0.0, 1.0],
        pitch: 10.0,
        yaw: 20.0,
        head_yaw: 20.0,
        camera_orientation: [0.0, 0.0, 1.0],
        jumping: false,
        sneaking: false,
        input: Default::default(),
        sprinting: false,
        input_mode: PlayerInputMode::Mouse,
        grounded_before_tick: false,
        grounded_after_tick: false,
        horizontal_collision: false,
        vertical_collision: false,
        jump_repeated: false,
        processed: ProcessedMovementState::default(),
        world_identity: fixture_world_identity(1),
    }
}

fn replay_with_admitted_future_ticks(
    mut ticker: MovementTicker,
) -> (
    MovementTicker,
    LocalPhysicsController,
    Vec<protocol::PhysicsSendIdentity>,
) {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(150),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &VersionedFloor(1),
    );
    ticker.reset(7, 100, [0.0, 2.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);
    // Retry/cancellation suites assert byte-level transport behavior that is
    // orthogonal to the provisional spawn-settle window.
    for sample in frame.samples {
        ticker.enqueue_completed_physics(sample).unwrap();
    }

    let mut confirmed = None;
    flush_player_auth_inputs(
        &mut ticker,
        1,
        Some(evidence_context()),
        |identity, _packet| {
            confirmed = Some(identity);
            Ok::<_, &str>(())
        },
    )
    .unwrap();
    assert!(ticker.acknowledge_physics_send(confirmed.unwrap()));

    let mut admitted = Vec::new();
    flush_player_auth_inputs(
        &mut ticker,
        2,
        Some(evidence_context()),
        |identity, _packet| {
            admitted.push(identity);
            Ok::<_, &str>(())
        },
    )
    .unwrap();
    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        [0.25, 2.620_01, 0.0],
        101,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &VersionedFloor(1),
    )
    .unwrap();
    (ticker, physics, admitted)
}

include!("integration_tests/basics.rs");
include!("integration_tests/replay_controls.rs");
include!("integration_tests/replay_retry.rs");
include!("integration_tests/authority_reanchor.rs");
include!("integration_tests/simulation.rs");
include!("integration_tests/vector_carriers.rs");
include!("integration_tests/timeline.rs");
include!("integration_tests/frame_speed.rs");
mod mod_sprint_controls;
mod sample_time;
mod sprint_hold;
mod touch_sprint_button;
include!("integration_tests/dismount.rs");
include!("integration_tests/dismount_placement.rs");
include!("integration_tests/mounted_ticks.rs");
include!("integration_tests/immobile.rs");
include!("integration_tests/input_locks.rs");
include!("integration_tests/connected_shapes.rs");
include!("integration_tests/pre_tick.rs");
include!("integration_tests/teleport.rs");

/// Reads the checked-in protocol target used to stamp synthetic physics registries.
fn active_content_registry_protocol() -> u32 {
    let target: serde_json::Value =
        serde_json::from_str(include_str!("../../../../assets/bedrock-target.json")).unwrap();
    u32::try_from(target["wire_protocol"].as_u64().unwrap()).unwrap()
}
