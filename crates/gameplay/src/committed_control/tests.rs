use super::*;
use crate::movement::MovementSource;
use crate::test_support::movement_speed_attribute as attribute;
use client_world::ResolvedServerPosition;

mod eased_move;
mod local_actor_movement;
mod turned_teleport;
mod vehicle_correction;

/// A world that rejects any unintended spatial query during non-replay controls.
struct NoQueries;

impl CollisionWorld for NoQueries {
    /// These fixtures only apply live impulses and unconditional anchor snaps.
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        panic!("control queried collisions without a retained replay");
    }
}

/// Creates one authorized owner at the initial server anchor.
fn owners() -> (
    MovementTicker,
    LocalPhysicsController,
    LocalMovementEffectTimeline,
    LocalMovementSpeedAuthority,
) {
    let position = [0.5, 2.620_01, 0.5];
    let mut movement = MovementTicker::default();
    movement.reset(7, 100, position);
    movement.set_source(MovementSource::Physics);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(position, 100, true);
    let mut effects = LocalMovementEffectTimeline::default();
    effects.begin_session(7);
    let mut speed = LocalMovementSpeedAuthority::default();
    speed.begin_session(7, 0);
    (movement, physics, effects, speed)
}

/// A dimension change discards an old-world server item-use write before the
/// item-use owner can adopt it in the destination.
#[test]
fn dimension_change_discards_a_pending_server_item_use() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    let using = client_world::MovementFlagUpdate {
        using_item: Some(true),
        ..Default::default()
    };
    physics.apply_server_movement_flags(0, using);
    let position = [10.0, 80.0, 20.0];
    let control = CommittedControlEvent::ChangeDimension {
        sequence: 1,
        change: protocol::ChangeDimensionEvent {
            dimension: 1,
            position,
            ..Default::default()
        },
        resolved: ResolvedServerPosition {
            position,
            surface_anchor: None,
        },
    };
    CommittedGameplayState {
        movement: &mut movement,
        physics: &mut physics,
        effects: &mut effects,
        speed: &mut speed,
        session_generation: 7,
        dimension: 1,
        dimension_transfer_active: true,
    }
    .apply(control, &NoQueries, |_| {});
    assert_eq!(physics.take_server_using_item(), None);
}

/// A local game-mode control stops item use only when it makes the player a
/// spectator, in its packet order with flag writes.
#[test]
fn a_spectator_game_mode_control_stops_item_use() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    for (sequence, spectator) in [(1, false), (2, true)] {
        CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(
            CommittedControlEvent::LocalGameMode {
                sequence,
                spectator,
            },
            &NoQueries,
            |_| {},
        );
        assert_eq!(physics.take_server_item_use_stop(), spectator);
    }
}

#[test]
fn a_dimension_change_keeps_the_ground_contact_until_the_first_tick() {
    let position = [10.0, 80.0, 20.0];
    for grounded in [false, true] {
        let (mut movement, mut physics, mut effects, mut speed) = owners();
        physics.reanchor_network_position([0.5, 72.0, 0.5], 100, grounded);
        CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 1,
            dimension_transfer_active: true,
        }
        .apply(
            CommittedControlEvent::ChangeDimension {
                sequence: 1,
                change: protocol::ChangeDimensionEvent {
                    dimension: 1,
                    position,
                    ..Default::default()
                },
                resolved: ResolvedServerPosition {
                    position,
                    surface_anchor: None,
                },
            },
            &NoQueries,
            |_| {},
        );
        assert_eq!(physics.network_position(), Some(position));
        assert_eq!(physics.state().unwrap().on_ground, grounded);
        assert_eq!(physics.state().unwrap().velocity, sim::Vec3::ZERO);
    }
}

#[test]
fn dimension_observations_bracket_the_authoritative_snap_and_keep_the_speed() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    assert!(speed.apply(7, 1, 0, attribute(0.25, 0.25, None)));
    let before = speed.current();
    let position = [10.0, 80.0, 20.0];
    let control = CommittedControlEvent::ChangeDimension {
        sequence: 1,
        change: protocol::ChangeDimensionEvent {
            dimension: 1,
            position,
            ..Default::default()
        },
        resolved: ResolvedServerPosition {
            position,
            surface_anchor: None,
        },
    };
    let mut observations = Vec::new();
    let disposition = CommittedGameplayState {
        movement: &mut movement,
        physics: &mut physics,
        effects: &mut effects,
        speed: &mut speed,
        session_generation: 7,
        dimension: 1,
        dimension_transfer_active: true,
    }
    .apply(control, &NoQueries, |observation| {
        observations.push(observation)
    });
    assert_eq!(
        disposition,
        ControlDisposition::Spatial(SpatialReset::Dimension)
    );
    assert!(matches!(observations.as_slice(), [
        ControlObservation::BeforeSpatial(observed),
        ControlObservation::Dimension,
        ControlObservation::Correction { outcome: PhysicsCorrectionOutcome::Snapped { .. }, position: target, .. },
    ] if *observed == control && *target == position));
    assert!(before.is_some());
    assert_eq!(speed.current(), before);
    assert_eq!(physics.network_position(), Some(position));
    assert_eq!(movement.completed_tick(), 100);
    assert!(movement.physics_is_authorized());
    assert!(movement.can_advance_physics_frame());
}

/// The server need not repeat a flag it sent right before the change, and the last one counts.
#[test]
fn flags_right_before_a_dimension_change_cross_it_with_the_player() {
    let flags = |value| client_world::MovementFlagUpdate {
        gliding: Some(value),
        sprinting: Some(value),
        ..Default::default()
    };
    let position = [10.0, 80.0, 20.0];
    for (held, writes, crossed) in [
        (true, &[false][..], false),
        (false, &[true][..], true),
        (false, &[true, false][..], false),
        (true, &[false, true][..], true),
    ] {
        let (mut movement, mut physics, mut effects, mut speed) = owners();
        physics.apply_server_movement_flags(0, flags(held));
        physics.take_server_control_flags();
        let writes = writes
            .iter()
            .map(|&value| CommittedControlEvent::LocalMovementFlags {
                sequence: 1,
                tick: 0,
                flags: flags(value),
                replacement: false,
                dimensions: None,
            });
        let change = CommittedControlEvent::ChangeDimension {
            sequence: 2,
            change: protocol::ChangeDimensionEvent {
                dimension: 1,
                position,
                ..Default::default()
            },
            resolved: ResolvedServerPosition {
                position,
                surface_anchor: None,
            },
        };
        for control in writes.chain([change]) {
            CommittedGameplayState {
                movement: &mut movement,
                physics: &mut physics,
                effects: &mut effects,
                speed: &mut speed,
                session_generation: 7,
                dimension: 1,
                dimension_transfer_active: true,
            }
            .apply(control, &NoQueries, |_| {});
        }
        assert_eq!(physics.network_position(), Some(position));
        assert_eq!(
            physics.mode() == sim::MovementMode::Gliding,
            crossed,
            "held {held}"
        );
        let controls = physics.take_server_control_flags();
        assert_eq!(
            controls.and_then(|flags| flags.sprinting),
            Some(crossed),
            "held {held}"
        );
    }
}

/// The controls of one batch share the newest dimension, but each speed belongs to its own.
#[test]
fn a_speed_from_a_dimension_passed_in_one_batch_outlives_it() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    let position = [10.0, 80.0, 20.0];
    let change = |sequence, dimension| CommittedControlEvent::ChangeDimension {
        sequence,
        change: protocol::ChangeDimensionEvent {
            dimension,
            position,
            ..Default::default()
        },
        resolved: ResolvedServerPosition {
            position,
            surface_anchor: None,
        },
    };
    let faster = CommittedControlEvent::LocalMovementSpeed {
        sequence: 2,
        dimension: 1,
        movement: Some(attribute(0.25, 0.25, None)),
        movement_received: true,
        replacement: false,
        underwater: None,
        lava: None,
        modifiers: Default::default(),
        tick: 0,
    };
    for control in [change(1, 1), faster, change(3, 2)] {
        CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 2,
            dimension_transfer_active: true,
        }
        .apply(control, &NoQueries, |_| {});
    }
    assert_eq!(speed.reported_current(), Some(0.25));
}

#[test]
fn dimension_destination_and_ready_respawn_preserve_the_global_input_clock() {
    let position = [10.0, 80.0, 20.0];
    let resolved = ResolvedServerPosition {
        position,
        surface_anchor: None,
    };
    let controls = [
        CommittedControlEvent::MovePlayer {
            sequence: 1,
            riding_actor_resolved: false,
            source_cohort: None,
            movement: protocol::MovePlayerEvent {
                runtime_id: 42,
                position,
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
                teleported: true,
                source_tick: 0,
                ..Default::default()
            },
            resolved,
        },
        CommittedControlEvent::Respawn {
            sequence: 2,
            respawn: protocol::RespawnEvent {
                position,
                state: 1,
                runtime_entity_id: 0,
            },
            resolved,
        },
    ];
    for control in controls {
        let (mut movement, mut physics, mut effects, mut speed) = owners();
        let disposition = CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 1,
            dimension_transfer_active: true,
        }
        .apply(control, &NoQueries, |_| {});
        assert_eq!(
            disposition,
            ControlDisposition::Spatial(SpatialReset::Correction)
        );
        assert_eq!(movement.completed_tick(), 100);
        assert_eq!(physics.network_position(), Some(position));
    }
}

#[test]
fn motion_is_observed_without_a_frame_reset_and_only_updates_authorized_physics() {
    for authorized in [false, true] {
        let (mut movement, mut physics, mut effects, mut speed) = owners();
        if !authorized {
            movement.set_source(MovementSource::FreeCamera);
        }
        let motion = [0.25, 0.5, -0.125];
        let before = physics.state().unwrap().velocity;
        let mut observations = Vec::new();
        let disposition = CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(
            CommittedControlEvent::LocalActorMotion {
                sequence: 9,
                event: protocol::ActorMotionEvent {
                    actor_runtime_id: 42,
                    motion,
                    tick: 0,
                },
            },
            &NoQueries,
            |observation| observations.push(observation),
        );
        assert_eq!(disposition, ControlDisposition::Handled);
        assert_eq!(observations, [ControlObservation::Knockback { motion }]);
        let expected = if authorized {
            sim::Vec3::new(0.25, 0.5, -0.125)
        } else {
            before
        };
        assert_eq!(physics.state().unwrap().velocity, expected);
    }
}

#[test]
fn a_correction_outside_retained_history_keeps_prediction_and_still_resets_the_frame() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    let before = physics.network_position();
    let position = [99.0, 80.0, 99.0];
    let control = CommittedControlEvent::PlayerMovementCorrection {
        sequence: 4,
        correction: protocol::PlayerMovementCorrectionEvent {
            position,
            delta: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            subject: protocol::MovementCorrectionSubject::Player,
            on_ground: true,
            tick: 3,
            vehicle_angular_velocity: None,
        },
        resolved: ResolvedServerPosition {
            position,
            surface_anchor: None,
        },
    };
    let mut observations = Vec::new();
    let disposition = CommittedGameplayState {
        movement: &mut movement,
        physics: &mut physics,
        effects: &mut effects,
        speed: &mut speed,
        session_generation: 7,
        dimension: 0,
        dimension_transfer_active: false,
    }
    .apply(control, &NoQueries, |observation| {
        observations.push(observation)
    });
    assert_eq!(
        disposition,
        ControlDisposition::Spatial(SpatialReset::Correction)
    );
    assert_eq!(observations, [ControlObservation::BeforeSpatial(control)]);
    assert_eq!(physics.network_position(), before);
    assert!(movement.physics_is_authorized());
}

#[test]
fn world_clock_and_weather_cycle_controls_stay_with_the_environment_adapter() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    let position = physics.network_position();
    for control in [
        CommittedControlEvent::WorldClocks {
            sequence: 1,
            update: protocol::WorldClockUpdateEvent::Sync(protocol::WorldClockState {
                id: protocol::OVERWORLD_CLOCK_ID,
                time: 42,
                paused: false,
            }),
        },
        CommittedControlEvent::WeatherCycle {
            sequence: 2,
            enabled: false,
        },
    ] {
        let disposition = CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(control, &NoQueries, |_| {
            panic!("environment control emitted a spatial observation")
        });
        assert_eq!(disposition, ControlDisposition::Environment);
        assert_eq!(physics.network_position(), position);
        assert!(movement.physics_is_authorized());
    }
}

/// Open air that loads for prediction ticks.
struct OpenAir;

impl CollisionWorld for OpenAir {
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery::synthetic(Vec::new()))
    }
}

/// Terrain that is no longer loaded, so a timeline replay cannot run.
struct Unloaded;

impl CollisionWorld for Unloaded {
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Err(sim::WorldQueryError::InvalidBounds)
    }

    fn block_physics(&self, _: [i32; 3]) -> Result<sim::BlockPhysicsSample, sim::WorldQueryError> {
        Err(sim::WorldQueryError::InvalidBounds)
    }
}

/// A delayed boost whose replay fails stays in the boost timeline for later replays.
#[test]
fn a_failed_boost_replay_keeps_the_boost_for_later_replays() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    for _ in 0..4 {
        let frame = physics.advance(
            std::time::Duration::from_millis(50),
            sim::MovementInput::default(),
            &OpenAir,
        );
        assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
    }
    let disposition = CommittedGameplayState {
        movement: &mut movement,
        physics: &mut physics,
        effects: &mut effects,
        speed: &mut speed,
        session_generation: 7,
        dimension: 0,
        dimension_transfer_active: false,
    }
    .apply(
        CommittedControlEvent::LocalMovementBoost {
            sequence: 9,
            event: protocol::MovementEffectEvent {
                actor_runtime_id: 42,
                kind: protocol::MovementEffectKind::GlideBoost,
                duration_ticks: 2,
                tick: 102,
            },
        },
        &Unloaded,
        |_| {},
    );
    assert_eq!(disposition, ControlDisposition::Handled);
    let glide = crate::movement::MovementBoost::Glide;
    let boosted: Vec<u64> = (100..110)
        .filter(|tick| physics.boosted(glide, *tick))
        .collect();
    assert_eq!(boosted, [103, 104]);
    assert_eq!(
        physics.record_server_boost(glide, 102, crate::movement::BoostSpan::Ticks(2)),
        Some(102),
        "the unreplayed ticks still differ from the timeline"
    );
}

/// Open air that counts collision queries, so tests can tell how often history replays.
struct CountingAir(std::cell::Cell<usize>);

impl CollisionWorld for CountingAir {
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        self.0.set(self.0.get() + 1);
        Ok(sim::CollisionQuery::synthetic(Vec::new()))
    }
}

/// A delayed update that changes movement and liquid speeds replays history once.
#[test]
fn a_delayed_speed_update_replays_nothing_by_itself() {
    let replay_queries = |underwater: Option<f64>| {
        let (mut movement, mut physics, mut effects, mut speed) = owners();
        for _ in 0..4 {
            let frame = physics.advance(
                std::time::Duration::from_millis(50),
                sim::MovementInput::default(),
                &OpenAir,
            );
            assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
        }
        let world = CountingAir(std::cell::Cell::new(0));
        CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(
            CommittedControlEvent::LocalMovementSpeed {
                sequence: 9,
                dimension: 0,
                movement: Some(attribute(0.2, 0.2, None)),
                movement_received: true,
                replacement: false,
                underwater,
                lava: None,
                modifiers: Default::default(),
                tick: 102,
            },
            &world,
            |_| {},
        );
        world.0.get()
    };
    assert_eq!(replay_queries(None), 0);
    assert_eq!(replay_queries(Some(0.05)), 0);
}

/// Only a newest-tick speed change survives a rewind before the next tick.
#[test]
fn a_repeated_speed_counts_after_one_for_the_newest_tick() {
    let run = |state: &mut CommittedGameplayState<'_>| {
        let tick = std::time::Duration::from_millis(50);
        let frame = state
            .physics
            .advance(tick, sim::MovementInput::default(), &OpenAir);
        assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
        for sample in frame.samples {
            state.movement.enqueue_completed_physics(sample).unwrap();
        }
    };
    let rewind = |state: &mut CommittedGameplayState<'_>| {
        crate::movement::reconcile_timeline_rewind(state.movement, state.physics, 101, &OpenAir)
            .unwrap();
        state.physics.publish_replayed_movement_speed(state.speed);
    };
    let send = |state: &mut CommittedGameplayState<'_>, sequence, tick, attribute| {
        state.apply(
            CommittedControlEvent::LocalMovementSpeed {
                sequence,
                dimension: 0,
                movement: Some(attribute),
                movement_received: true,
                replacement: false,
                underwater: None,
                lava: None,
                modifiers: Default::default(),
                tick,
            },
            &OpenAir,
            |_| {},
        );
    };
    let slow = attribute(f64::from(0.1_f32), 0.1, None);
    let steady = attribute(f64::from(0.15_f32), 0.15, None);
    let fast = attribute(f64::from(0.2_f32), 0.2, None);
    for (stamp, expected) in [(104, slow), (105, steady)] {
        let (mut movement, mut physics, mut effects, mut speed) = owners();
        let mut state = CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        };
        // Establish the join speed before ticking so the first stamped update
        // records exact 0.1 rather than rounding from the 0.7 registered default.
        send(&mut state, 1, 0, slow);
        for _ in 0..4 {
            run(&mut state);
        }
        send(&mut state, 2, 101, slow);
        send(&mut state, 3, 103, steady);
        rewind(&mut state);
        assert!(state.physics.recorded_speed_matches(102, &slow));
        assert_eq!(state.speed.current(), Some(steady.current));

        send(&mut state, 4, stamp, fast);
        assert_eq!(state.speed.current(), Some(fast.current));
        assert_eq!(
            state.physics.recorded_speed_matches(102, &slow),
            stamp == 104
        );
        rewind(&mut state);
        assert!(state.physics.recorded_speed_matches(102, &slow));
        run(&mut state);
        assert_eq!(state.speed.current(), Some(steady.current));
        send(&mut state, 5, 102, slow);
        assert_eq!(
            state.speed.current(),
            Some(expected.current),
            "stamp {stamp}"
        );
    }
}

/// A Speed amplifier update refreshes the effective attribute without a sprint edge.
#[test]
fn speed_effect_updates_refresh_current_while_sprint_is_held() {
    use protocol::{ActorAttribute, ActorAttributeModifier, ActorEffectAction, ActorEffectEvent};
    use std::sync::Arc;

    let (mut movement, mut physics, mut effects, mut speed) = owners();
    let sprint_factor = sim::SPRINT_SPEED_MULTIPLIER as f32;
    let event = |action, amplifier| ActorEffectEvent {
        dimension: 0,
        actor_runtime_id: 42,
        action,
        effect_id: protocol_ids::Effect::Speed.wire_value(),
        amplifier,
        particles: false,
        ambient: false,
        duration_ticks: 600,
        tick: 100,
    };
    speed.apply_effect(7, 1, event(ActorEffectAction::Add, 0));
    let packet = ActorAttribute {
        name: Arc::from(protocol_ids::Attribute::Movement.wire_name()),
        min: 0.0,
        max: f32::MAX,
        current: 0.1 * 1.6 * sprint_factor,
        default: Some(0.1),
        modifiers: Arc::from([
            ActorAttributeModifier {
                id: Arc::from(protocol_ids::SPEED_EFFECT_MODIFIER_ID),
                name: Arc::from("speed"),
                amount: 0.6,
                operation: 2,
                operand: 2,
                serializable: false,
            },
            ActorAttributeModifier {
                id: Arc::from(protocol_ids::SPRINT_SPEED_MODIFIER_ID),
                name: Arc::from("sprint"),
                amount: sprint_factor - 1.0,
                operation: 2,
                operand: 2,
                serializable: false,
            },
        ]),
    };
    assert!(speed.apply(
        7,
        2,
        0,
        client_world::MovementSpeedAttribute::from_attribute(&packet).unwrap()
    ));
    speed.adopt_server_sprinting(Some(true));
    for (sequence, amplifier, factor) in [(3, 1, 1.4), (4, 3, 1.8), (5, 1, 1.8)] {
        let event = event(ActorEffectAction::Update, amplifier);
        CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(
            CommittedControlEvent::LocalMovementEffect { sequence, event },
            &NoQueries,
            |_| {},
        );
        speed.set_sprinting(true);
        let expected = 0.1 * factor * sprint_factor;
        assert!(
            (speed.current().unwrap() as f32 - expected).abs() < 1e-7,
            "amplifier {amplifier}: {:?}, expected {expected}",
            speed.current()
        );
    }
}

/// A vehicle correction that snaps the rider resets presentation and reports the snap like
/// any correction; one already applied changes nothing.
#[test]
fn an_applied_vehicle_correction_resets_presentation() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    let mut observations = Vec::new();
    physics.steer_completed(
        crate::movement::vehicle::SteeredVehicle {
            runtime_id: 7,
            unique_id: -7,
            body: sim::BoatBody {
                width: 1.4,
                height: 0.455,
                height_offset: 0.375,
            }
            .into(),
            position: [0.5, 2.0, 0.5],
            yaw: 0.0,
            velocity: [0.0; 3],
            seat: [0.0, -0.2, 0.0],
            revision: client_world::VehicleRevision { pose: 0, motion: 0 },
            placed_at: 0,
        },
        100,
    );
    let control = CommittedControlEvent::VehicleMovementCorrection {
        sequence: 1,
        correction: protocol::PlayerMovementCorrectionEvent {
            position: [4.5, 2.0, 0.5],
            delta: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            subject: protocol::MovementCorrectionSubject::Vehicle,
            on_ground: false,
            tick: 101,
            vehicle_angular_velocity: None,
        },
        vehicle_runtime_id: 7,
        vehicle_revision: client_world::VehicleRevision { pose: 0, motion: 0 },
    };
    let mut apply = || {
        CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(control, &NoQueries, |observed| observations.push(observed))
    };
    assert_eq!(
        apply(),
        ControlDisposition::Spatial(SpatialReset::Correction)
    );
    assert_eq!(apply(), ControlDisposition::Handled);
    // The applied snap reaches movement evidence once, from the rider's place to its seat.
    let [
        ControlObservation::Correction {
            outcome: PhysicsCorrectionOutcome::Snapped { .. },
            previous,
            position,
        },
    ] = observations.as_slice()
    else {
        panic!("{observations:?}");
    };
    assert_eq!(*previous, [0.5, 2.620_01, 0.5]);
    let seat = [
        4.5,
        2.0 - 0.375 - 0.2 + protocol::PLAYER_NETWORK_OFFSET,
        0.5,
    ];
    for (axis, expected) in position.iter().zip(seat) {
        assert!((axis - expected).abs() < 1.0e-5, "{position:?}");
    }
}

/// An effect id no client knows leaves history alone, so a later correction still rewinds from
/// its own tick. A known one that starts rewinds from its stamp.
#[test]
fn an_unknown_effect_does_not_move_the_start_of_a_rewind() {
    for (effect_id, rewinds_from) in [
        (1_000, 103),
        (protocol_ids::Effect::Levitation.wire_value(), 101),
    ] {
        let (mut movement, mut physics, mut effects, mut speed) = owners();
        for _ in 0..4 {
            let frame = physics.advance(
                simulation_clock::TICK_DURATION,
                Default::default(),
                &eased_move::Floor,
            );
            for sample in frame.samples {
                movement.enqueue_completed_physics(sample).unwrap();
            }
        }
        let effect = protocol::ActorEffectEvent {
            dimension: 0,
            actor_runtime_id: 42,
            action: protocol::ActorEffectAction::Add,
            effect_id,
            amplifier: 0,
            particles: false,
            ambient: false,
            duration_ticks: 100,
            tick: 101,
        };
        CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut effects,
            speed: &mut speed,
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(
            CommittedControlEvent::LocalMovementEffect {
                sequence: 1,
                event: effect,
            },
            &eased_move::Floor,
            |_| {},
        );
        let [x, y, z] = physics.sample_at(103).unwrap().position;
        let correction = crate::movement::PhysicsAnchor {
            network_position: [x + 1.0, y, z],
            tick: 103,
            on_ground: true,
            velocity: Some([0.0; 3]),
        };
        crate::movement::record_prediction_correction(&movement, &mut physics, correction).unwrap();
        assert_eq!(
            crate::movement::settle_server_writes(&mut movement, &mut physics, &eased_move::Floor),
            Some(PhysicsCorrectionOutcome::Replayed {
                corrected_tick: rewinds_from,
                replayed_ticks: 104 - rewinds_from as usize,
            }),
            "effect {effect_id}"
        );
    }
}
