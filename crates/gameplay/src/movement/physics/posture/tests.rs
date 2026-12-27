use super::*;

struct OpenWorld;

impl CollisionWorld for OpenWorld {
    /// Supplies empty terrain for the local pose and correction ticks.
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery::synthetic(Vec::new()))
    }
}

/// Starts and immediately stops a glide, applying its stamped start live or by replay.
fn stopped_glide(replay: bool) -> LocalPhysicsController {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 72.0, 0.5], 100, false);
    let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
    dimensions.record(
        &protocol::ActorMetadata {
            key: protocol_ids::ActorDataKey::Height.wire_value(),
            value: protocol::ActorMetadataValue::Float(0.7),
        },
        1,
    );
    physics.note_server_dimensions(dimensions);
    let anchor = physics
        .advance(
            simulation_clock::TICK_DURATION,
            MovementInput::default(),
            &OpenWorld,
        )
        .samples
        .remove(0);
    assert_eq!(
        physics.posture.sync_state.body_height(),
        Some(0.7_f32.into())
    );
    let start = client_world::MovementFlagUpdate {
        gliding: Some(true),
        ..Default::default()
    };
    if !replay {
        assert_eq!(
            physics.apply_server_movement_flags(anchor.tick, start),
            None
        );
    }
    let sample = physics
        .advance(
            simulation_clock::TICK_DURATION,
            MovementInput::default(),
            &OpenWorld,
        )
        .samples
        .remove(0);
    assert_eq!(sample.processed.mode, sim::MovementMode::Walking);
    if replay {
        assert_eq!(
            physics.apply_server_movement_flags(anchor.tick, start),
            Some(anchor.tick)
        );
        let plan = physics
            .apply_correction(
                crate::movement::PhysicsAnchor {
                    network_position: anchor.position,
                    tick: anchor.tick,
                    on_ground: false,
                    velocity: Some(anchor.velocity),
                },
                crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                &OpenWorld,
            )
            .unwrap();
        assert_eq!(plan.replayed_samples.len(), 1);
        assert_eq!(
            plan.replayed_samples[0].processed.mode,
            sim::MovementMode::Walking
        );
    }
    physics
}

#[test]
fn replayed_glide_start_and_immediate_stop_report_standing_height() {
    let physics = stopped_glide(true);
    assert_eq!(
        physics.prediction_sync_size(),
        Some([sim::PLAYER_WIDTH as f32, sim::PLAYER_HEIGHT as f32])
    );
}

/// Lying down waits for the server's new height, standing up does not.
#[test]
fn a_body_the_server_sizes_shrinks_only_when_the_server_says_so() {
    let height = |value: f32, revision| {
        let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
        dimensions.record(
            &protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::Height.wire_value(),
                value: protocol::ActorMetadataValue::Float(value),
            },
            revision,
        );
        dimensions
    };
    let swimming = super::super::super::PoseFlags {
        swimming: true,
        ..Default::default()
    };
    let upright = f64::from(sim::PLAYER_HEIGHT as f32);
    let lying = f64::from(sim::PLAYER_WIDTH as f32);
    let input = MovementInput::default();

    let mut sync = SyncState::default();
    sync.accept_poses(Default::default(), false);
    sync.accept_poses(swimming, false);
    assert_eq!(sync.body_height(), Some(lying), "no server size");

    let mut sync = SyncState::default();
    sync.receive_dimensions(height(1.8, 1));
    sync.accept_poses(Default::default(), false);
    for _ in 0..3 {
        let kept = sync.kept_body(&input, swimming, false);
        assert_eq!(kept.map(|body| body.height), Some(upright));
        sync.accept_poses(swimming, false);
        assert_eq!(sync.body_height(), Some(upright));
    }
    sync.receive_dimensions(height(0.6, 2));
    assert_eq!(sync.body_height(), Some(lying));
    sync.accept_poses(swimming, false);
    assert_eq!(sync.body_height(), Some(lying));
    sync.accept_poses(Default::default(), false);
    assert_eq!(
        sync.body_height(),
        Some(upright),
        "standing up is immediate"
    );

    sync.accept_poses(Default::default(), true);
    assert_eq!(
        sync.body_height(),
        Some(upright),
        "a riptide spin waits too"
    );
    sync.receive_dimensions(height(0.6, 3));
    assert_eq!(sync.body_height(), Some(lying));
}

#[test]
fn replayed_glide_start_and_immediate_stop_match_live_sync_state() {
    assert_eq!(
        stopped_glide(true).posture.sync_state,
        stopped_glide(false).posture.sync_state
    );
}

#[test]
fn a_future_server_pose_keeps_the_size_of_the_intervening_local_stop() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 72.0, 0.5], 100, false);
    let anchor = physics
        .advance(
            simulation_clock::TICK_DURATION,
            MovementInput::default(),
            &OpenWorld,
        )
        .samples
        .remove(0);
    physics.apply_server_movement_flags(
        anchor.tick,
        client_world::MovementFlagUpdate {
            gliding: Some(true),
            ..Default::default()
        },
    );
    let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
    dimensions.record(
        &protocol::ActorMetadata {
            key: protocol_ids::ActorDataKey::Height.wire_value(),
            value: protocol::ActorMetadataValue::Float(0.7),
        },
        1,
    );
    physics.note_server_dimensions(dimensions);
    physics.advance(
        simulation_clock::TICK_DURATION,
        MovementInput::default(),
        &OpenWorld,
    );
    assert_eq!(
        physics.prediction_sync_size().unwrap()[1],
        sim::PLAYER_HEIGHT as f32
    );
    physics.apply_server_movement_flags(
        physics.state().unwrap().tick + 1,
        client_world::MovementFlagUpdate {
            spinning: Some(true),
            ..Default::default()
        },
    );
    let live = physics.posture.sync_state;
    assert_eq!(live.body_height(), Some((sim::PLAYER_HEIGHT as f32).into()));
    // The replayed tick meets the spin, which keeps the height the server sent last.
    let replayed = SyncState {
        size: Some([sim::PLAYER_WIDTH as f32, 0.7]),
        body: Some([sim::PLAYER_WIDTH as f32, 0.7]),
        ..live
    };
    physics
        .apply_correction(
            crate::movement::PhysicsAnchor {
                network_position: anchor.position,
                tick: anchor.tick,
                on_ground: false,
                velocity: Some(anchor.velocity),
            },
            crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
            &OpenWorld,
        )
        .unwrap();
    assert_eq!(physics.posture.sync_state, replayed);
}

#[test]
fn pending_dimensions_keep_their_order_with_retained_and_future_resizes() {
    for retained in [false, true] {
        for dimensions_first in [false, true] {
            let mut physics = stopped_glide(false);
            let anchor = physics.sample_at(101).unwrap().clone();
            let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
            dimensions.record(
                &protocol::ActorMetadata {
                    key: protocol_ids::ActorDataKey::Height.wire_value(),
                    value: protocol::ActorMetadataValue::Float(0.7),
                },
                2,
            );
            if dimensions_first {
                physics.note_server_dimensions(dimensions);
            }
            physics.apply_server_movement_flags(
                if retained {
                    anchor.tick
                } else {
                    physics.state().unwrap().tick + 1
                },
                client_world::MovementFlagUpdate {
                    spinning: Some(true),
                    ..Default::default()
                },
            );
            if !dimensions_first {
                physics.note_server_dimensions(dimensions);
            }
            let live = physics.posture.sync_state;
            for _ in 0..2 {
                physics
                    .apply_correction(
                        crate::movement::PhysicsAnchor {
                            network_position: anchor.position,
                            tick: anchor.tick,
                            on_ground: false,
                            velocity: Some(anchor.velocity),
                        },
                        crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                        &OpenWorld,
                    )
                    .unwrap();
                assert_eq!(
                    physics.posture.sync_state, live,
                    "retained {retained}, dimensions first {dimensions_first}"
                );
            }
        }
    }
}

#[test]
fn pending_pose_sizes_follow_replay_copy_back_and_newer_dimensions() {
    for stamped in [false, true] {
        for spinning in [false, true] {
            let mut physics = stopped_glide(false);
            let anchor = physics.sample_at(101).unwrap().clone();
            physics.apply_server_movement_flags(
                if stamped {
                    physics.state().unwrap().tick
                } else {
                    0
                },
                client_world::MovementFlagUpdate {
                    gliding: (!spinning).then_some(true),
                    spinning: spinning.then_some(true),
                    ..Default::default()
                },
            );
            let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
            dimensions.record(
                &protocol::ActorMetadata {
                    key: protocol_ids::ActorDataKey::Width.wire_value(),
                    value: protocol::ActorMetadataValue::Float(0.8),
                },
                2,
            );
            physics.note_server_dimensions(dimensions);
            physics
                .apply_correction(
                    crate::movement::PhysicsAnchor {
                        network_position: anchor.position,
                        tick: anchor.tick,
                        on_ground: false,
                        velocity: Some(anchor.velocity),
                    },
                    crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                    &OpenWorld,
                )
                .unwrap();
            assert_eq!(physics.prediction_sync_flags().gliding, Some(false));
            assert_eq!(physics.prediction_sync_flags().spinning, Some(false));
            assert_eq!(
                physics.prediction_sync_size(),
                Some([0.8, sim::PLAYER_HEIGHT as f32])
            );
            if !stamped {
                let anchor = physics.sample_at(102).unwrap().clone();
                physics.advance(
                    simulation_clock::TICK_DURATION,
                    MovementInput::default(),
                    &OpenWorld,
                );
                let live = physics.posture.sync_state;
                physics
                    .apply_correction(
                        crate::movement::PhysicsAnchor {
                            network_position: anchor.position,
                            tick: anchor.tick,
                            on_ground: false,
                            velocity: Some(anchor.velocity),
                        },
                        crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                        &OpenWorld,
                    )
                    .unwrap();
                assert_eq!(physics.posture.sync_state, live);
            }
        }
    }
}

#[test]
fn pose_correction_and_dimension_order_survives_replay() {
    for dimensions_first in [false, true] {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, 72.0, 0.5], 100, false);
        let anchor = physics
            .advance(
                simulation_clock::TICK_DURATION,
                MovementInput::default(),
                &OpenWorld,
            )
            .samples
            .remove(0);
        let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
        dimensions.record(
            &protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::Width.wire_value(),
                value: protocol::ActorMetadataValue::Float(0.8),
            },
            1,
        );
        if dimensions_first {
            physics.note_server_dimensions(dimensions);
        }
        physics.apply_server_movement_flags(
            0,
            client_world::MovementFlagUpdate {
                gliding: Some(true),
                ..Default::default()
            },
        );
        if !dimensions_first {
            physics.note_server_dimensions(dimensions);
        }
        physics.advance_with_context(
            simulation_clock::TICK_DURATION,
            MovementInput::default(),
            PhysicsSampleContext {
                mode_intent: ModeIntent {
                    elytra_ready: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            &OpenWorld,
        );
        let live = physics.posture.sync_state;
        assert_eq!(
            live.size,
            Some([0.8, sim::PLAYER_HEIGHT as f32]),
            "a glide the server started keeps the size"
        );
        physics
            .apply_correction(
                crate::movement::PhysicsAnchor {
                    network_position: anchor.position,
                    tick: anchor.tick,
                    on_ground: false,
                    velocity: Some(anchor.velocity),
                },
                crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                &OpenWorld,
            )
            .unwrap();
        assert_eq!(
            physics.posture.sync_state, live,
            "dimensions first: {dimensions_first}"
        );
    }
}

#[test]
fn replacement_resets_every_sync_field_and_replays_as_one_write() {
    let flags = client_world::MovementFlagUpdate::default();
    let dimensions = client_world::ExplicitDimensions::for_spawn(2);
    let mut dirty = SyncState {
        flags: client_world::MovementFlagUpdate {
            moving: Some(true),
            spinning: Some(true),
            ..Default::default()
        },
        size: Some([0.9, 0.7]),
        body: Some([0.9, 0.7]),
        dimensions: client_world::ExplicitDimensions::for_spawn(1),
        last_poses: BodyPoses {
            sneaking: true,
            spinning: true,
            ..Default::default()
        },
        previous_mode: sim::MovementMode::Gliding,
        sneak_profile: sim::SneakProfile::default(),
    };
    let mut fresh = SyncState::default();
    fresh.replace_actor(flags, dimensions);
    dirty.replay_server(&[ServerWrite::Replacement(flags, dimensions)], true);
    assert_eq!(dirty, fresh);
    assert_eq!(
        dirty.size,
        Some([sim::PLAYER_WIDTH as f32, sim::PLAYER_HEIGHT as f32])
    );
}

#[test]
fn moving_threshold_keeps_the_small_vertical_and_horizontal_contributions() {
    assert!(moving_between(
        Vec3::ZERO,
        Vec3::new(0.005, 0.025, 0.01870828866958618),
    ));
}
