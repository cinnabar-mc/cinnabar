use super::*;

/// A server crawl survives a current-tick correction until the mounted tick stops it.
#[test]
fn mounted_tick_stops_accepted_crawl() {
    let (mut physics, mut ticker) = airborne();
    let context = PhysicsSampleContext {
        mode_intent: super::super::super::ModeIntent {
            ride: Some(crate::movement::RideKind::Boat),
            ..Default::default()
        },
        ..Default::default()
    };
    let anchor = tick(&mut physics, &mut ticker, context);
    physics.apply_server_movement_flags(0, flags(|flags| flags.crawling = Some(true)));
    assert!(physics.pose_flags().crawling);
    assert_eq!(physics.prediction_sync_flags().crawling, Some(true));
    assert_eq!(count(&ticker, PlayerInputFlags::START_CRAWLING), 0);
    assert_eq!(count(&ticker, PlayerInputFlags::STOP_CRAWLING), 0);
    reconcile_candidate_physics_correction(
        &mut ticker,
        &mut physics,
        anchor.position,
        anchor.tick,
        false,
        PhysicsCorrectionMode::ReplayIfRetained,
        &VersionedFloor(1),
    )
    .unwrap();
    assert!(physics.pose_flags().crawling);
    assert_eq!(physics.prediction_sync_flags().crawling, Some(true));
    assert_eq!(count(&ticker, PlayerInputFlags::STOP_CRAWLING), 0);
    for _ in 0..2 {
        let sample = tick(&mut physics, &mut ticker, context);
        assert_eq!(sample.processed.mode, sim::MovementMode::Riding);
        assert!(!physics.pose_flags().crawling);
        assert_eq!(physics.prediction_sync_flags().crawling, Some(false));
        assert_eq!(count(&ticker, PlayerInputFlags::START_CRAWLING), 0);
        assert_eq!(count(&ticker, PlayerInputFlags::STOP_CRAWLING), 1);
    }
    for _ in 0..2 {
        reconcile_timeline_rewind(&mut ticker, &mut physics, anchor.tick, &VersionedFloor(1))
            .unwrap();
        assert_eq!(physics.mode(), sim::MovementMode::Riding);
        assert!(!physics.pose_flags().crawling);
        assert_eq!(physics.prediction_sync_flags().crawling, Some(false));
        assert_eq!(count(&ticker, PlayerInputFlags::START_CRAWLING), 0);
        assert_eq!(count(&ticker, PlayerInputFlags::STOP_CRAWLING), 1);
    }
}

/// Independent server pose bits affect the swim blend even beside glide or flight.
#[test]
fn server_combination_keeps_swim_state_beside_glide_and_flight() {
    for flying in [false, true] {
        let (mut physics, mut ticker) = airborne();
        let context = PhysicsSampleContext {
            mode_intent: super::super::super::ModeIntent {
                can_fly: flying,
                flight: client_world::game_mode_capabilities::FlightAuthority::Mutable(flying),
                elytra_ready: true,
                ..Default::default()
            },
            ..Default::default()
        };
        tick(&mut physics, &mut ticker, context);
        physics.apply_server_movement_flags(
            0,
            flags(|flags| {
                flags.gliding = Some(true);
                flags.swimming = Some(true);
            }),
        );
        assert!(
            physics.state().unwrap().swim_pose_active,
            "the accepted swimming bit was lost with flying={flying}",
        );
        if flying {
            assert_eq!(physics.mode(), sim::MovementMode::Flying);
        }
    }
}

/// Each pose can produce its own stop action after a combined server write.
#[test]
fn server_combination_reports_each_local_stop_request() {
    let (mut physics, mut ticker) = airborne();
    tick(&mut physics, &mut ticker, elytra(false));
    physics.apply_server_movement_flags(
        0,
        flags(|flags| {
            flags.gliding = Some(true);
            flags.swimming = Some(true);
        }),
    );
    tick(&mut physics, &mut ticker, elytra(false));
    assert_eq!(count(&ticker, PlayerInputFlags::STOP_GLIDING), 1);
    assert_eq!(count(&ticker, PlayerInputFlags::STOP_SWIMMING), 1);
    assert_eq!(count(&ticker, PlayerInputFlags::START_GLIDING), 0);
    assert_eq!(count(&ticker, PlayerInputFlags::START_SWIMMING), 0);
}

/// A compact accepted pose keeps a flying player beneath a low roof.
#[test]
fn server_combination_flight_uses_the_crawling_body() {
    let (mut physics, mut ticker) = airborne();
    let context = PhysicsSampleContext {
        mode_intent: super::super::super::ModeIntent {
            can_fly: true,
            flight: client_world::game_mode_capabilities::FlightAuthority::Mutable(true),
            ..Default::default()
        },
        ..Default::default()
    };
    tick(&mut physics, &mut ticker, context);
    physics.apply_server_movement_flags(0, flags(|flags| flags.crawling = Some(true)));
    // The body changes shape after its next move, here beneath a roof that keeps it crawling.
    let roof = LowRoof(physics.state().unwrap().position.y + 1.0);
    physics.advance_with_context(
        simulation_clock::TICK_DURATION,
        MovementInput::default(),
        context,
        &roof,
    );
    let before = physics.state().unwrap().position;
    let eye_before =
        physics.render_eye_position().unwrap()[1] - physics.render_feet_position().unwrap()[1];
    let frame = physics.advance_with_context(
        simulation_clock::TICK_DURATION,
        MovementInput {
            forward: 1.0,
            ..Default::default()
        },
        context,
        &LowRoof(before.y + 0.8),
    );
    assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
    let after = physics.state().unwrap().position;
    assert!((after.x - before.x).abs() < 1.0e-6);
    assert!((after.y - before.y).abs() < 1.0e-5);
    assert!(after.z > before.z);
    assert_eq!(physics.mode(), sim::MovementMode::Flying);
    assert!(physics.pose_flags().crawling);
    physics.advance_with_context(
        simulation_clock::TICK_DURATION / 2,
        MovementInput::default(),
        context,
        &LowRoof(before.y + 0.8),
    );
    let eye_after =
        physics.render_eye_position().unwrap()[1] - physics.render_feet_position().unwrap()[1];
    assert!(eye_after < eye_before);
}

/// A current-tick correction and a spatial snap preserve every live pose bit.
#[test]
fn server_combination_survives_corrections_without_replayed_ticks() {
    for mode in [
        PhysicsCorrectionMode::ReplayIfRetained,
        PhysicsCorrectionMode::Snap,
    ] {
        let (mut physics, mut ticker) = airborne();
        let sample = tick(&mut physics, &mut ticker, elytra(true));
        physics.apply_server_movement_flags(
            0,
            flags(|flags| {
                flags.gliding = Some(true);
                flags.swimming = Some(true);
            }),
        );
        let expected = physics.pose_flags();
        assert!(expected.gliding && expected.swimming);
        reconcile_candidate_physics_correction(
            &mut ticker,
            &mut physics,
            sample.position,
            sample.tick,
            false,
            mode,
            &VersionedFloor(1),
        )
        .unwrap();
        assert_eq!(physics.pose_flags(), expected);
        assert!(physics.state().unwrap().swim_pose_active);
    }
}

struct LowRoof(f64);

impl sim::CollisionWorld for LowRoof {
    /// Places one roof above the compact body while leaving horizontal travel open.
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery::synthetic(vec![sim::Aabb::new(
            sim::Vec3::new(-8.0, self.0, -8.0),
            sim::Vec3::new(8.0, self.0 + 1.0, 8.0),
        )]))
    }
}

#[test]
fn a_server_sneak_in_flight_stops_once() {
    let (mut physics, mut ticker) = airborne();
    let context = PhysicsSampleContext {
        mode_intent: super::super::super::ModeIntent {
            can_fly: true,
            flight: client_world::game_mode_capabilities::FlightAuthority::Mutable(true),
            ..Default::default()
        },
        ..Default::default()
    };
    tick(&mut physics, &mut ticker, context);
    physics.apply_server_movement_flags(0, flags(|flags| flags.sneaking = Some(true)));
    for _ in 0..3 {
        tick(&mut physics, &mut ticker, context);
        assert_eq!(count(&ticker, PlayerInputFlags::STOP_SNEAKING), 1);
        assert_eq!(count(&ticker, PlayerInputFlags::START_SNEAKING), 0);
    }
}

/// A jump press right after the server ended a long glide reports a start and a stop.
#[test]
fn a_press_after_a_server_ended_glide_reports_both_edges() {
    let (mut physics, mut ticker) = airborne();
    let press = MovementInput {
        jumping: true,
        ..MovementInput::default()
    };
    for tick in 0..14 {
        let input = if tick == 1 {
            press
        } else {
            MovementInput::default()
        };
        tick_with(&mut physics, &mut ticker, input, elytra(true));
    }
    assert_eq!(physics.mode(), sim::MovementMode::Gliding);
    let clear = flags(|flags| flags.gliding = Some(false));
    assert_eq!(physics.apply_server_movement_flags(0, clear), None);
    let sample = tick_with(&mut physics, &mut ticker, press, elytra(true));
    assert_eq!(sample.processed.mode, sim::MovementMode::Walking);
    assert_eq!(count(&ticker, PlayerInputFlags::START_GLIDING), 2);
    assert_eq!(count(&ticker, PlayerInputFlags::STOP_GLIDING), 1);
}
