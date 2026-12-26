//! Server-correction and replay semantics for retained prediction state.

use std::time::Duration;

use super::integration_tests::{
    VersionedFloor, VersionedWall, assert_replayed_state, evidence_context, forward_physics_input,
};
use super::{
    CorrectionShape, LocalPhysicsController, MovementSource, MovementTicker, PhysicsCorrectionMode,
    PhysicsCorrectionOutcome, PhysicsSampleContext, flush_player_auth_inputs,
    reconcile_candidate_physics_correction, reconcile_committed_correction,
    reconcile_timeline_rewind,
};
use sim::{Aabb, BlockPhysicsSample, CollisionQuery, CollisionWorld, WorldQueryError};
use world::{ChunkCollisionRevision, ChunkKey};

mod actor_placement;
mod prediction_packets;

fn collided_prediction(
    world: &impl CollisionWorld,
) -> (LocalPhysicsController, super::LocalPhysicsFrame) {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(400),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        world,
    );
    assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
    assert!(
        physics.state().unwrap().collisions.z,
        "the witness needs a retained horizontal collision"
    );
    (physics, frame)
}

fn ticker_with_samples(
    samples: impl IntoIterator<Item = super::PhysicsMovementSample>,
) -> MovementTicker {
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, [0.0, 2.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);
    // Correction suites assert byte-level transport behavior that is
    // orthogonal to the provisional spawn-settle window.
    for sample in samples {
        ticker.enqueue_completed_physics(sample).unwrap();
    }
    ticker
}

fn admit_all(ticker: &mut MovementTicker) -> Vec<protocol::PhysicsSendIdentity> {
    let mut identities = Vec::new();
    flush_player_auth_inputs(
        ticker,
        usize::MAX,
        Some(evidence_context()),
        |identity, _packet| {
            identities.push(identity);
            Ok::<_, &str>(())
        },
    )
    .unwrap();
    identities
}

#[test]
fn newest_tick_position_correction_preserves_retained_momentum() {
    let world = VersionedWall(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(100),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    let retained = physics.state().unwrap().clone();
    assert!(retained.velocity.length_squared() > 0.0);
    let mut corrected_position = frame.samples.last().unwrap().position;
    corrected_position[0] += 0.001;
    let mut ticker = ticker_with_samples(frame.samples);

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        corrected_position,
        retained.tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();

    let corrected = physics.state().unwrap();
    assert_eq!(corrected.tick, retained.tick);
    assert_eq!(corrected.velocity, retained.velocity);
    assert_eq!(corrected.movement, retained.movement);
    assert_eq!(corrected.jump_delay, retained.jump_delay);
    assert_ne!(corrected.position, retained.position);
}

#[test]
fn corrections_update_authority_immediately_and_smooth_only_the_presented_pose() {
    let world = VersionedFloor(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance(
        Duration::from_millis(125),
        sim::MovementInput::default(),
        &world,
    );
    let tick = physics.state().unwrap().tick;
    let before = physics.render_eye_position().unwrap();
    let mut corrected = frame.samples.last().unwrap().position;
    corrected[0] += 2.0;
    let mut ticker = ticker_with_samples(frame.samples);
    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        corrected,
        tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();
    assert_eq!(physics.state().unwrap().position.x, 2.0);
    assert_eq!(physics.render_eye_position().unwrap(), before);
    let frame = physics.advance(
        Duration::from_millis(25),
        sim::MovementInput::default(),
        &world,
    );
    assert_eq!(
        frame.completed_ticks, 1,
        "a correction preserves the partial simulation tick"
    );
    assert_eq!(
        frame.samples[0].position[0], 2.0,
        "network samples always use corrected authority"
    );
    physics.advance(
        Duration::from_millis(25),
        sim::MovementInput::default(),
        &world,
    );
    let halfway = physics.render_eye_position().unwrap()[0];
    assert!(halfway > before[0] && halfway < 2.0);
    physics.advance(
        Duration::from_millis(125),
        sim::MovementInput::default(),
        &world,
    );
    assert_eq!(physics.render_eye_position().unwrap()[0], 2.0);

    physics.reanchor_network_position([12.0, 2.620_01, 0.0], 200, true);
    assert_eq!(
        physics.render_eye_position().unwrap()[0],
        12.0,
        "explicit teleports have no stale correction offset"
    );
}

/// Axis collisions describe the motion that produced a position, so they cannot
/// be reconstructed from a corrected anchor alone. A server correction that
/// moves the player repudiates that motion, and now that retained collisions
/// gate the discrete ladder-climb branch, carrying stale flags across such a
/// correction would apply an upward impulse the server never sanctioned.
#[test]
fn a_position_changing_correction_clears_retained_axis_collisions() {
    let world = VersionedWall(1);
    let (physics, frame) = collided_prediction(&world);
    let corrected_tick = physics.state().unwrap().tick;
    for corrected in [[4.0, 2.620_01, 0.0], [0.0, 2.620_01, 4.0]] {
        let mut moved = physics.clone();
        let mut ticker = ticker_with_samples(frame.samples.clone());
        reconcile_candidate_physics_correction(
            &mut ticker,
            &mut moved,
            corrected,
            corrected_tick,
            true,
            PhysicsCorrectionMode::ReplayIfRetained,
            &world,
        )
        .unwrap();
        assert!(
            !moved.state().unwrap().collisions.z,
            "an X/Z-changing correction must not retain repudiated collisions"
        );
    }
}

/// A matching prediction is not server-confirmed until its packet has actually
/// crossed the transport boundary.
#[test]
fn a_predicted_but_unsent_tick_does_not_preserve_retained_axis_collisions() {
    let world = VersionedWall(1);
    let (mut physics, frame) = collided_prediction(&world);
    let corrected_tick = physics.state().unwrap().tick;
    let confirmed = frame
        .samples
        .iter()
        .find(|sample| sample.tick == corrected_tick)
        .expect("the correction tick is retained")
        .position;
    let mut ticker = ticker_with_samples(frame.samples);

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        confirmed,
        corrected_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();

    assert!(
        !physics.state().unwrap().collisions.z,
        "a pending outbox sample is not proof that the server received the position"
    );
}

/// Exact sent position plus unchanged, currently queryable collision identity
/// confirms the motion that produced the retained flags.
#[test]
fn an_actually_sent_tick_with_unchanged_identity_preserves_retained_axis_collisions() {
    let world = ChunkVersionedWall(1);
    let (mut physics, frame) = collided_prediction(&world);
    let corrected_tick = physics.state().unwrap().tick;
    let confirmed = frame
        .samples
        .iter()
        .find(|sample| sample.tick == corrected_tick)
        .unwrap()
        .position;
    let mut ticker = ticker_with_samples(frame.samples);
    let identities = admit_all(&mut ticker);
    assert!(
        identities
            .into_iter()
            .all(|identity| ticker.acknowledge_physics_send(identity))
    );

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        confirmed,
        corrected_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();

    assert!(
        physics.state().unwrap().collisions.z,
        "an exact actually-sent correction with current identity should preserve collision flags"
    );
}

#[test]
fn command_queue_admission_without_socket_send_does_not_confirm_collisions() {
    let world = ChunkVersionedWall(1);
    let (mut physics, frame) = collided_prediction(&world);
    let corrected_tick = physics.state().unwrap().tick;
    let confirmed = frame.samples.last().unwrap().position;
    let mut ticker = ticker_with_samples(frame.samples);
    admit_all(&mut ticker);

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        confirmed,
        corrected_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();

    assert!(
        !physics.state().unwrap().collisions.z,
        "command admission is not proof of a successful downstream socket write"
    );
}

#[test]
fn socket_acknowledgements_are_current_session_unique_and_fifo() {
    let world = VersionedWall(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance(Duration::from_millis(100), Default::default(), &world);
    let mut ticker = ticker_with_samples(frame.samples);
    let identities = admit_all(&mut ticker);
    assert_eq!(identities.len(), 2);

    assert!(
        !ticker.acknowledge_physics_send(identities[1]),
        "out-of-order acknowledgement must not skip the FIFO front"
    );
    let mut stale = identities[0];
    stale.session_generation = simulation_clock::identity::SessionGeneration::new(
        stale.session_generation.get().saturating_add(1),
    );
    assert!(
        !ticker.acknowledge_physics_send(stale),
        "stale-session acknowledgement must be ignored"
    );
    assert!(ticker.acknowledge_physics_send(identities[0]));
    assert!(
        !ticker.acknowledge_physics_send(identities[0]),
        "duplicate acknowledgement must not confirm twice"
    );
    assert!(ticker.acknowledge_physics_send(identities[1]));
    assert_eq!(ticker.sent_physics_packet_count(), 2);
    assert_eq!(ticker.queues.sent_history.len(), 2);
}

#[test]
fn newest_same_position_with_changed_identity_clears_retained_axis_collisions() {
    let predicted_world = ChunkVersionedWall(1);
    let (mut physics, frame) = collided_prediction(&predicted_world);
    let corrected_tick = physics.state().unwrap().tick;
    let confirmed = frame.samples.last().unwrap().position;
    let mut ticker = ticker_with_samples(frame.samples);
    let identities = admit_all(&mut ticker);
    assert!(
        identities
            .into_iter()
            .all(|identity| ticker.acknowledge_physics_send(identity))
    );

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        confirmed,
        corrected_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &ChunkVersionedWall(2),
    )
    .unwrap();

    assert!(
        !physics.state().unwrap().collisions.z,
        "a stale sent identity cannot authorize retained collisions"
    );
}

struct EvictedWorld;

impl CollisionWorld for EvictedWorld {
    fn collision_boxes(&self, _query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Err(WorldQueryError::UnloadedChunk(ChunkKey::new(0, 0, 0)))
    }

    fn block_physics(&self, _block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        Err(WorldQueryError::UnloadedChunk(ChunkKey::new(0, 0, 0)))
    }
}

struct ChunkVersionedWall(u64);

impl ChunkVersionedWall {
    fn identity(&self) -> sim::WorldCollisionIdentity {
        let registry = VersionedWall(1)
            .block_physics([0, 0, 0])
            .unwrap()
            .identity
            .registry;
        sim::WorldCollisionIdentity::new(
            registry,
            [ChunkCollisionRevision {
                chunk: ChunkKey::new(0, 0, 0),
                revision: self.0,
            }],
        )
        .unwrap()
    }
}

impl CollisionWorld for ChunkVersionedWall {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let mut result = VersionedWall(1).collision_boxes(query)?;
        result.identity = self.identity();
        Ok(result)
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let mut sample = VersionedWall(1).block_physics(block)?;
        sample.identity = self.identity();
        Ok(sample)
    }
}

#[test]
fn unavailable_current_chunk_clears_retained_axis_collisions_without_disconnect() {
    let predicted_world = ChunkVersionedWall(1);
    let (mut physics, frame) = collided_prediction(&predicted_world);
    let corrected_tick = physics.state().unwrap().tick;
    let confirmed = frame.samples.last().unwrap().position;
    let mut ticker = ticker_with_samples(frame.samples);
    let identities = admit_all(&mut ticker);
    assert!(
        identities
            .into_iter()
            .all(|identity| ticker.acknowledge_physics_send(identity))
    );

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        confirmed,
        corrected_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &EvictedWorld,
    )
    .unwrap();

    assert!(ticker.physics_is_authorized());
    assert!(physics.is_active());
    assert!(!physics.state().unwrap().collisions.z);
}

struct ClimbableWall(VersionedWall);

impl CollisionWorld for ClimbableWall {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        self.0.collision_boxes(query)
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        let mut sample = self.0.block_physics(block)?;
        sample.layers[0].flags = sim::BlockPhysicsFlags::CLIMBABLE;
        Ok(sample)
    }
}

#[test]
fn a_correction_without_velocity_keeps_the_ladder_climb() {
    let world = ClimbableWall(VersionedWall(1));
    let (mut physics, frame) = collided_prediction(&world);
    let corrected_tick = physics.state().unwrap().tick;
    let confirmed = frame.samples.last().unwrap().position;
    let mut ticker = ticker_with_samples(frame.samples);

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        confirmed,
        corrected_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();
    let corrected_y = physics.state().unwrap().position.y;
    let next = physics.advance(Duration::from_millis(50), Default::default(), &world);
    assert!(next.blocked.is_none(), "{:?}", next.blocked);
    let climbed = physics.state().unwrap().position.y - corrected_y;
    assert!((climbed - 0.2).abs() < 1.0e-6, "{climbed}");
}

#[test]
fn transport_restore_does_not_confirm_a_tick_before_send_success() {
    let world = VersionedWall(1);
    let (mut physics, frame) = collided_prediction(&world);
    let corrected_tick = physics.state().unwrap().tick;
    let confirmed = frame.samples.last().unwrap().position;
    let mut ticker = ticker_with_samples(frame.samples);
    assert!(
        flush_player_auth_inputs(
            &mut ticker,
            usize::MAX,
            Some(evidence_context()),
            |_identity, _packet| Err("full"),
        )
        .is_err()
    );
    ticker.note_full_restore();

    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        confirmed,
        corrected_tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();

    assert!(ticker.physics_is_authorized());
    assert!(!physics.state().unwrap().collisions.z);
}

#[test]
fn sent_confirmation_history_is_bounded_and_cleared_by_authority_boundaries() {
    let world = VersionedWall(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 100, [0.0, 2.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);
    for _ in 0..=super::OUTBOX_CAPACITY {
        let sample = physics
            .advance(Duration::from_millis(50), Default::default(), &world)
            .samples
            .pop()
            .unwrap();
        ticker.enqueue_completed_physics(sample).unwrap();
        let identity = admit_all(&mut ticker).pop().unwrap();
        assert!(ticker.acknowledge_physics_send(identity));
        assert_eq!(ticker.take_tick_evidence().len(), 1);
    }
    assert_eq!(ticker.queues.sent_history.len(), super::OUTBOX_CAPACITY);
    assert_eq!(ticker.queues.sent_history.front().unwrap().tick, 102);

    ticker.set_source(MovementSource::FreeCamera);
    assert!(ticker.queues.sent_history.is_empty());

    ticker.set_source(MovementSource::Physics);
    let sample = physics
        .advance(Duration::from_millis(50), Default::default(), &world)
        .samples
        .pop()
        .unwrap();
    ticker.enqueue_completed_physics(sample).unwrap();
    let identity = admit_all(&mut ticker).pop().unwrap();
    assert!(ticker.acknowledge_physics_send(identity));
    assert_eq!(ticker.queues.sent_history.len(), 1);
    ticker.reset(
        8,
        physics.state().unwrap().tick,
        physics.network_position().unwrap(),
    );
    assert!(ticker.queues.sent_history.is_empty());

    // The replacement StartGame anchors a fresh settle episode; lift it so
    // the bounded-history accounting below keeps its original meaning.
    ticker.set_source(MovementSource::Physics);
    let sample = physics
        .advance(Duration::from_millis(50), Default::default(), &world)
        .samples
        .pop()
        .unwrap();
    ticker.enqueue_completed_physics(sample).unwrap();
    let identity = admit_all(&mut ticker).pop().unwrap();
    assert!(ticker.acknowledge_physics_send(identity));
    assert_eq!(ticker.queues.sent_history.len(), 1);
    let next_tick = ticker.next_tick();
    ticker.reanchor_surface_spawn(
        physics.state().unwrap().tick,
        physics.network_position().unwrap(),
    );
    assert!(ticker.queues.sent_history.is_empty());
    assert_eq!(
        ticker.next_tick(),
        next_tick,
        "surface-spawn reanchor invalidation must not alter scheduling"
    );
}

/// Agreement within the vanilla epsilon confirms; every displacement mismatch replays.
#[test]
fn correction_shapes_classify_from_epsilon_agreement_without_a_distance_cutoff() {
    let world = VersionedWall(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    physics.advance_with_context(
        Duration::from_millis(100),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    let network_position = physics.network_position().unwrap();
    let state = physics.state().unwrap();
    let tick = state.tick;
    let on_ground = state.on_ground;

    assert_eq!(
        physics.correction_shape(network_position, tick, on_ground, None),
        CorrectionShape::Confirmed,
        "the server echoing the exact predicted position confirms it"
    );
    // A ground-flag disagreement is real information: it must replay instead
    // of being silently absorbed by the confirming path.
    assert_eq!(
        physics.correction_shape(network_position, tick, !on_ground, None),
        CorrectionShape::Replay
    );
    let mut nearby = network_position;
    nearby[0] += 0.01;
    assert_eq!(
        physics.correction_shape(nearby, tick, on_ground, None),
        CorrectionShape::Replay
    );
    let mut distant = network_position;
    distant[2] += 32.0;
    assert_eq!(
        physics.correction_shape(distant, tick, on_ground, None),
        CorrectionShape::Replay
    );
    // Reconciliation rejects invalid anchors before either history or live state changes.
    assert_eq!(
        physics.correction_shape([f32::NAN; 3], tick, on_ground, None),
        CorrectionShape::Replay
    );
}

#[test]
fn correction_shape_uses_the_prediction_retained_at_the_correction_tick() {
    let world = VersionedWall(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(100),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    let retained = &frame.samples[0];
    assert_ne!(physics.network_position(), Some(retained.position));

    assert_eq!(
        physics.correction_shape(
            retained.position,
            retained.tick,
            retained.grounded_after_tick,
            None,
        ),
        CorrectionShape::Confirmed,
    );
    assert_eq!(
        physics.correction_shape(retained.position, 99, retained.grounded_after_tick, None),
        CorrectionShape::Replay,
        "a missing retained tick must not be classified from unrelated current state",
    );
}

#[test]
fn a_rotation_only_correction_leaves_prediction_history_and_outbox_untouched() {
    let world = VersionedWall(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    physics.queue_server_motion([0.75, 4.5, -0.25], 103);
    let frame = physics.advance_with_context(
        Duration::from_millis(100),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    assert!(frame.blocked.is_none(), "{:?}", frame.blocked);

    let state_before = physics.state().unwrap().clone();
    let history_before = physics.history_len();
    let network_position = physics.network_position().unwrap();
    let on_ground = state_before.on_ground;
    let mut ticker = ticker_with_samples(frame.samples.clone());
    let next_tick_before = ticker.next_tick();

    let reconciled = reconcile_committed_correction(
        &mut ticker,
        &mut physics,
        network_position,
        state_before.tick,
        on_ground,
        None,
        &world,
    )
    .expect("a confirming correction cannot fault");

    assert_eq!(reconciled, None, "nothing spatial was applied");
    assert_eq!(physics.state().unwrap(), &state_before);
    assert_eq!(physics.history_len(), history_before);
    assert_eq!(ticker.next_tick(), next_tick_before);
    assert_eq!(
        ticker.pending_count(),
        frame.samples.len(),
        "the outbound stream stays contiguous"
    );
}

#[test]
fn knockback_overlays_evolve_identically_through_a_confirming_correction() {
    let build_twin = |world: &VersionedWall| {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
        let frame = physics.advance_with_context(
            Duration::from_millis(100),
            forward_physics_input(),
            PhysicsSampleContext::default(),
            world,
        );
        // Pending for the next tick: a newer impulse supersedes nothing here.
        physics.queue_server_motion([0.5, 6.0, 0.125], 103);
        (physics, ticker_with_samples(frame.samples))
    };
    let world = VersionedWall(1);
    let (mut corrected, mut ticker) = build_twin(&world);
    let (mut untouched, _) = build_twin(&world);
    let network_position = corrected.network_position().unwrap();
    let tick = corrected.state().unwrap().tick;
    let on_ground = corrected.state().unwrap().on_ground;

    let reconciled = reconcile_committed_correction(
        &mut ticker,
        &mut corrected,
        network_position,
        tick,
        on_ground,
        None,
        &world,
    )
    .expect("a confirming correction cannot fault");
    assert!(
        matches!(
            reconciled,
            Some(PhysicsCorrectionOutcome::Replayed {
                replayed_ticks: 0,
                ..
            })
        ),
        "only the impulse asks for a rewind, and no tick follows it: {reconciled:?}"
    );

    let corrected_frame = corrected.advance_with_context(
        Duration::from_millis(50),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    let untouched_frame = untouched.advance_with_context(
        Duration::from_millis(50),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );

    assert_eq!(corrected.state(), untouched.state());
    assert_eq!(
        corrected_frame.samples.last().map(|sample| sample.velocity),
        untouched_frame.samples.last().map(|sample| sample.velocity),
        "the queued impulse must drive the next tick exactly as without the correction"
    );
}

#[test]
fn a_distant_move_player_teleport_clears_queued_knockback_overlays() {
    let world = VersionedWall(1);
    let build_twin = |world: &VersionedWall| {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
        let frame = physics.advance_with_context(
            Duration::from_millis(100),
            forward_physics_input(),
            PhysicsSampleContext::default(),
            world,
        );
        let ticker = ticker_with_samples(frame.samples.iter().cloned());
        (physics, ticker)
    };
    let (mut overlaid, mut overlaid_ticker) = build_twin(&world);
    let (mut plain, mut plain_ticker) = build_twin(&world);
    // Pending for the next tick when no correction intervenes.
    overlaid.queue_server_motion([0.5, 6.0, 0.125], 103);

    let mut distant = overlaid.network_position().unwrap();
    distant[2] += 32.0;
    let tick = overlaid.state().unwrap().tick;
    super::reconcile_move_player_teleport(
        &mut overlaid_ticker,
        &mut overlaid,
        distant,
        tick,
        false,
        &world,
    )
    .unwrap();
    super::reconcile_move_player_teleport(
        &mut plain_ticker,
        &mut plain,
        distant,
        tick,
        false,
        &world,
    )
    .unwrap();

    let overlaid_frame = overlaid.advance_with_context(
        Duration::from_millis(50),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    let plain_frame = plain.advance_with_context(
        Duration::from_millis(50),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );

    assert_eq!(
        overlaid.state(),
        plain.state(),
        "the snap must clear the queued impulse exactly as if it never existed"
    );
    assert_eq!(
        overlaid_frame.samples.last().map(|sample| sample.velocity),
        plain_frame.samples.last().map(|sample| sample.velocity)
    );
}

#[test]
fn nearby_and_distant_prediction_corrections_both_replay() {
    let world = VersionedWall(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(100),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    let retained_tick = frame.samples.last().unwrap().tick;
    let mut ticker = ticker_with_samples(frame.samples.iter().cloned());

    // The retained-tick small/full path keeps its established semantics:
    // replace position+ground, retain velocity/movement/jump, replay later
    // inputs.
    let mut nearby = physics.network_position().unwrap();
    nearby[0] += 0.01;
    assert_eq!(
        physics.correction_shape(nearby, retained_tick, true, None),
        CorrectionShape::Replay
    );
    let replay_outcome = reconcile_committed_correction(
        &mut ticker,
        &mut physics,
        nearby,
        retained_tick,
        true,
        None,
        &world,
    )
    .unwrap()
    .expect("nearby corrections apply");
    assert!(matches!(
        replay_outcome,
        PhysicsCorrectionOutcome::Replayed { .. }
    ));

    // Prediction corrections can replace the anchor by any distance without teleporting.
    let mut distant = physics.network_position().unwrap();
    distant[2] += 32.0;
    assert_eq!(
        physics.correction_shape(distant, retained_tick, false, None),
        CorrectionShape::Replay
    );
    let distant_outcome = reconcile_committed_correction(
        &mut ticker,
        &mut physics,
        distant,
        retained_tick,
        false,
        None,
        &world,
    )
    .unwrap()
    .expect("distant corrections apply");
    assert_eq!(
        distant_outcome,
        PhysicsCorrectionOutcome::Replayed {
            corrected_tick: retained_tick,
            replayed_ticks: 0,
        }
    );
    assert_eq!(
        ticker.pending_count(),
        0,
        "the newest corrected tick acknowledges all queued movement"
    );
}

/// A correction whose position matches but whose motion differs must replay from the server's velocity.
#[test]
fn a_correction_restores_the_server_velocity_even_when_the_position_matches() {
    let world = VersionedFloor(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(200),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
    let corrected = frame.samples[1].clone();
    let uncorrected_final = physics.state().unwrap().position;
    let server_velocity = [0.0, 0.5, 0.0];
    assert_eq!(
        physics.correction_shape(
            corrected.position,
            corrected.tick,
            corrected.grounded_after_tick,
            Some(server_velocity),
        ),
        CorrectionShape::Replay,
        "a velocity mismatch is real information"
    );

    let mut ticker = ticker_with_samples(frame.samples.iter().cloned());
    let outcome = reconcile_committed_correction(
        &mut ticker,
        &mut physics,
        corrected.position,
        corrected.tick,
        corrected.grounded_after_tick,
        Some(server_velocity),
        &world,
    )
    .unwrap();
    assert!(matches!(
        outcome,
        Some(PhysicsCorrectionOutcome::Replayed {
            replayed_ticks: 2,
            ..
        })
    ));
    assert!(
        physics.state().unwrap().position.y > uncorrected_final.y + 0.5,
        "the replay must follow the restored upward motion"
    );
}

#[test]
fn a_correction_matching_position_and_velocity_within_the_vanilla_epsilon_confirms() {
    let world = VersionedFloor(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(100),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    let sample = &frame.samples[0];
    let mut velocity = sample.velocity;
    velocity[0] += 0.001;
    assert_eq!(
        physics.correction_shape(
            sample.position,
            sample.tick,
            sample.grounded_after_tick,
            Some(velocity),
        ),
        CorrectionShape::Confirmed
    );
}

/// Vanilla drops zero and older-than-history ticks without changing prediction.
#[test]
fn corrections_below_the_history_floor_are_dropped_without_touching_prediction() {
    let world = VersionedFloor(1);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(150),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    let mut ticker = ticker_with_samples(frame.samples.iter().cloned());
    let state = physics.state().cloned();
    let pending = ticker.pending_count();
    for tick in [0, 50, 100] {
        let outcome = super::reconcile_prediction_correction(
            &mut ticker,
            &mut physics,
            [30.0, 12.0, 30.0],
            tick,
            false,
            [0.0; 3],
            &world,
        )
        .unwrap();
        assert_eq!(outcome, None, "tick {tick}");
    }
    assert_eq!(physics.state().cloned(), state);
    assert_eq!(ticker.pending_count(), pending);
}

fn three_predicted_ticks(world: &VersionedWall) -> (LocalPhysicsController, MovementTicker) {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = physics.advance_with_context(
        Duration::from_millis(150),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        world,
    );
    assert_eq!(physics.state().unwrap().tick, 103);
    (physics, ticker_with_samples(frame.samples))
}

/// A motion stamped with an already-simulated tick must move the player now, exactly as if
/// it had arrived at that tick.
#[test]
fn a_late_server_motion_replays_from_its_tick_into_current_prediction() {
    let world = VersionedWall(1);
    let motion = [0.6, 0.4, 0.0];
    let mut on_time = LocalPhysicsController::default();
    on_time.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    on_time.advance_with_context(
        Duration::from_millis(100),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    assert_eq!(on_time.queue_server_motion(motion, 102), None);
    on_time.advance_with_context(
        Duration::from_millis(50),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );

    let (mut late, mut ticker) = three_predicted_ticks(&world);
    let before = late.state().unwrap().position;
    let rewind = late.queue_server_motion(motion, 102).unwrap();
    reconcile_timeline_rewind(&mut ticker, &mut late, rewind, &world).unwrap();

    let after = late.state().unwrap();
    assert_eq!(after.tick, 103);
    assert!(after.position.x > before.x + 0.3, "{:?}", after.position);
    assert_replayed_state(&late, &on_time);
}

/// A motion older than the replay horizon clamps to the oldest retained frame.
#[test]
fn an_unretained_server_motion_replays_from_the_oldest_retained_frame() {
    let world = VersionedWall(1);
    let (mut physics, mut ticker) = three_predicted_ticks(&world);
    let before = physics.state().unwrap().position;
    assert_eq!(physics.queue_server_motion([0.6, 0.4, 0.0], 12), Some(101));
    reconcile_timeline_rewind(&mut ticker, &mut physics, 101, &world).unwrap();
    assert!(physics.state().unwrap().position.x > before.x + 0.3);
}

#[test]
fn review_wall_jump_correction_keeps_ordinary_upward_momentum() {
    let world = VersionedWall(1);
    let (mut physics, frame) = collided_prediction(&world);
    let mut input = forward_physics_input();
    input.jumping = true;
    let jumped = physics.advance(Duration::from_millis(50), input, &world);
    assert!(jumped.blocked.is_none());
    let retained = physics.state().unwrap().clone();
    assert!(retained.velocity.y > 0.0);
    assert!(retained.collisions.z);
    let corrected = jumped.samples.last().unwrap().position;
    let mut ticker = ticker_with_samples(frame.samples.into_iter().chain(jumped.samples));
    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        corrected,
        retained.tick,
        false,
        PhysicsCorrectionMode::ReplayIfRetained,
        &world,
    )
    .unwrap();
    assert_eq!(physics.state().unwrap().velocity.y, retained.velocity.y);
    assert!(!physics.state().unwrap().collisions.z);
}

/// Replayed and snapped corrections keep an action flag latched for the next tick, as vanilla's
/// action state survives correction replay.
#[test]
fn a_correction_keeps_a_flag_latched_for_the_next_tick() {
    for mode in [
        PhysicsCorrectionMode::ReplayIfRetained,
        PhysicsCorrectionMode::Snap,
    ] {
        let world = VersionedFloor(1);
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
        let frame = physics.advance(
            Duration::from_millis(100),
            sim::MovementInput::default(),
            &world,
        );
        let tick = physics.state().unwrap().tick;
        let mut corrected = frame.samples.last().unwrap().position;
        corrected[0] += 2.0;
        let mut ticker = ticker_with_samples(frame.samples);
        for identity in admit_all(&mut ticker) {
            assert!(ticker.acknowledge_physics_send(identity));
        }
        let next = ticker.completed_tick() + 1;
        assert!(ticker.mark_missed_swing(next));
        assert!(ticker.mark_offhand_swap());
        reconcile_candidate_physics_correction(
            &mut ticker,
            &mut physics,
            corrected,
            tick,
            true,
            mode,
            &world,
        )
        .unwrap();
        while ticker.pending_snapshots().is_empty() {
            let frame = physics.advance(
                Duration::from_millis(25),
                sim::MovementInput::default(),
                &world,
            );
            for sample in frame.samples {
                ticker.enqueue_completed_physics(sample).unwrap();
            }
        }
        let flags = ticker.pending_snapshots()[0].flags;
        let latched = protocol::PlayerInputFlags::MISSED_SWING.bits()
            | protocol::PlayerInputFlags::SWAP_OFFHAND.bits();
        assert_eq!(flags.bits() & latched, latched, "{mode:?}");
    }
}

/// Whether the 200-tick prediction-sync countdown is running.
fn prediction_sync_scheduled(physics: &mut LocalPhysicsController) -> bool {
    for _ in 0..400 {
        if physics.prediction_sync.due() {
            return true;
        }
        physics.prediction_sync.tick();
    }
    false
}

/// A server motion that rewinds retained frames schedules the sync, as any vanilla rewind does.
#[test]
fn a_timeline_rewind_schedules_the_prediction_sync() {
    let world = VersionedWall(1);
    let (mut physics, mut ticker) = three_predicted_ticks(&world);
    let rewind = physics.queue_server_motion([0.6, 0.4, 0.0], 102).unwrap();
    reconcile_timeline_rewind(&mut ticker, &mut physics, rewind, &world).unwrap();
    assert!(prediction_sync_scheduled(&mut physics));
}

/// A retained correction still schedules the sync when the local replay fails and snaps.
#[test]
fn a_failed_replay_fallback_keeps_the_prediction_sync() {
    let world = VersionedWall(1);
    let (mut physics, mut ticker) = three_predicted_ticks(&world);
    let outcome = reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        [4.0, 2.620_01, 0.0],
        102,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &EvictedWorld,
    )
    .unwrap();
    assert!(
        matches!(outcome, PhysicsCorrectionOutcome::Snapped { .. }),
        "{outcome:?}"
    );
    assert!(prediction_sync_scheduled(&mut physics));
}

/// A timeline rewind whose replay succeeds but whose queued samples reject it still schedules the sync.
#[test]
fn a_rejected_queue_after_a_timeline_rewind_keeps_the_prediction_sync() {
    let world = VersionedWall(1);
    let (mut physics, _) = three_predicted_ticks(&world);
    let mut longer = LocalPhysicsController::default();
    longer.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let frame = longer.advance_with_context(
        Duration::from_millis(250),
        forward_physics_input(),
        PhysicsSampleContext::default(),
        &world,
    );
    // Queued ticks beyond the replayed history make the queue reject the rebuilt plan.
    let mut ticker = ticker_with_samples(frame.samples);
    let rewind = physics.queue_server_motion([0.6, 0.4, 0.0], 102).unwrap();
    let result = reconcile_timeline_rewind(&mut ticker, &mut physics, rewind, &world);
    assert!(
        matches!(
            result,
            Err(super::PhysicsAuthorityFault::PendingTickMismatch { .. })
        ),
        "{result:?}"
    );
    assert!(prediction_sync_scheduled(&mut physics));
}
