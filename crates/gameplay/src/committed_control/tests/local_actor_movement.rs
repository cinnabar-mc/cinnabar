use super::*;
use protocol::test_support::packets::{ActorAbsoluteFixture, move_actor_absolute_event};

/// Terrain resident below x = 64, with nothing to collide with.
struct ResidentAir;

impl CollisionWorld for ResidentAir {
    fn ensure_movement_origin(&self, feet: sim::Vec3) -> Result<(), sim::WorldQueryError> {
        if feet.x >= 64.0 {
            return Err(sim::WorldQueryError::UnloadedChunk(world::ChunkKey {
                dimension: 0,
                x: 4,
                z: 0,
            }));
        }
        Ok(())
    }

    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery::synthetic(Vec::new()))
    }
}

const ON_GROUND: u8 = 1;
const TELEPORT: u8 = 1 << 1;
const FORCE_LOCAL: u8 = 1 << 2;

fn actor_move(flags: u8, position: [f32; 3]) -> protocol::ActorMoveEvent {
    let protocol::WorldEvent::Actor(protocol::ActorEvent::Move(update)) =
        move_actor_absolute_event(ActorAbsoluteFixture {
            runtime_id: 1,
            flags,
            position,
            ..Default::default()
        })
        .unwrap()
        .unwrap()
    else {
        panic!("move")
    };
    update
}

fn apply_move(
    movement: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    update: protocol::ActorMoveEvent,
) -> ControlDisposition {
    let mut effects = LocalMovementEffectTimeline::default();
    effects.begin_session(7);
    let mut speed = LocalMovementSpeedAuthority::default();
    speed.begin_session(7, 0);
    CommittedGameplayState {
        movement,
        physics,
        effects: &mut effects,
        speed: &mut speed,
        session_generation: 7,
        dimension: 0,
        dimension_transfer_active: false,
    }
    .apply(
        CommittedControlEvent::LocalActorMove {
            sequence: 1,
            movement: update,
            aim: [0.0; 2],
            resolved: ResolvedServerPosition {
                position: update.position.map(|axis| axis.unwrap()),
                surface_anchor: None,
            },
        },
        &ResidentAir,
        |_| {},
    )
}

/// Advances a flying player, so only the ease moves it, and returns the sent x positions.
fn eased_x(physics: &mut LocalPhysicsController, ticks: u32) -> Vec<f32> {
    let frame = physics.advance(
        simulation_clock::TICK_DURATION * ticks,
        sim::MovementInput::default(),
        &ResidentAir,
    );
    assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
    frame
        .samples
        .iter()
        .map(|sample| sample.position[0])
        .collect()
}

fn assert_x(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(expected) {
        assert!((actual - expected).abs() < 1.0e-5, "{actual} != {expected}");
    }
}

#[test]
fn a_forced_local_move_eases_over_three_ticks_and_clears_velocity() {
    let (mut movement, mut physics, ..) = owners();
    let start = physics.network_position().unwrap();
    physics.replace_live_velocity([0.5, 0.0, 0.0]);
    let disposition = apply_move(
        &mut movement,
        &mut physics,
        actor_move(FORCE_LOCAL, [start[0] + 3.0, start[1], start[2]]),
    );
    assert_eq!(disposition, ControlDisposition::Aim);
    assert_eq!(physics.network_position(), Some(start));
    assert_x(
        &eased_x(&mut physics, 4),
        &[1.0, 2.0, 3.0, 3.0].map(|offset| start[0] + offset),
    );
    assert_eq!(movement.pending_teleport_ack_admitted_ticks(), None);
}

#[test]
fn only_long_teleports_and_unloaded_targets_are_placed() {
    for (flags, offset, placed) in [
        (TELEPORT, 0.5, true),
        (TELEPORT, 0.499, false),
        (TELEPORT | FORCE_LOCAL, 2.0, true),
        (FORCE_LOCAL, 2.0, false),
        (FORCE_LOCAL, 100.0, true),
    ] {
        let (mut movement, mut physics, ..) = owners();
        physics.reanchor_network_position([0.0, 80.0, 0.0], 100, false);
        let target = [offset, 80.0, 0.0];
        let disposition = apply_move(
            &mut movement,
            &mut physics,
            actor_move(flags | ON_GROUND, target),
        );
        assert_eq!(
            disposition,
            if placed {
                ControlDisposition::Spatial(SpatialReset::Correction)
            } else {
                ControlDisposition::Aim
            },
            "flags {flags} offset {offset}"
        );
        assert_eq!(
            physics.network_position(),
            Some(if placed { target } else { [0.0, 80.0, 0.0] })
        );
        assert!(physics.state().unwrap().on_ground);
    }
}

#[test]
fn a_move_that_must_complete_holds_later_moves_until_it_lands() {
    let (mut movement, mut physics, ..) = owners();
    let start = physics.network_position().unwrap();
    let at = |offset: f32| [start[0] + offset, start[1], start[2]];
    let mut first = actor_move(FORCE_LOCAL, at(4.0));
    first.interpolation = protocol::ActorInterpolation {
        ticks: 4,
        force_completion: true,
    };
    apply_move(&mut movement, &mut physics, first);
    assert_x(&eased_x(&mut physics, 1), &[start[0] + 1.0]);
    apply_move(
        &mut movement,
        &mut physics,
        actor_move(FORCE_LOCAL, at(10.0)),
    );
    assert_x(
        &eased_x(&mut physics, 5),
        &[2.0, 3.0, 4.0, 10.0, 10.0].map(|offset| start[0] + offset),
    );
}

#[test]
fn a_newer_move_replaces_one_in_flight() {
    let (mut movement, mut physics, ..) = owners();
    let start = physics.network_position().unwrap();
    let at = |offset: f32| [start[0] + offset, start[1], start[2]];
    apply_move(
        &mut movement,
        &mut physics,
        actor_move(FORCE_LOCAL, at(3.0)),
    );
    assert_x(&eased_x(&mut physics, 1), &[start[0] + 1.0]);
    apply_move(
        &mut movement,
        &mut physics,
        actor_move(FORCE_LOCAL, at(7.0)),
    );
    assert_x(
        &eased_x(&mut physics, 3),
        &[3.0, 5.0, 7.0].map(|offset| start[0] + offset),
    );
}

#[test]
fn queued_actor_movement_from_an_old_dimension_cannot_reanchor_the_new_one() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    let initial = physics.network_position();
    let protocol::WorldEvent::Actor(protocol::ActorEvent::Move(update)) =
        move_actor_absolute_event(ActorAbsoluteFixture {
            runtime_id: 1,
            flags: 3,
            position: [10.0, 80.0, 20.0],
            ..Default::default()
        })
        .unwrap()
        .unwrap()
    else {
        panic!("move")
    };
    let mut observed = false;
    let disposition = CommittedGameplayState {
        movement: &mut movement,
        physics: &mut physics,
        effects: &mut effects,
        speed: &mut speed,
        session_generation: 7,
        dimension: 1,
        dimension_transfer_active: true,
    }
    .apply(
        CommittedControlEvent::LocalActorMove {
            sequence: 1,
            movement: update,
            aim: [0.0; 2],
            resolved: ResolvedServerPosition {
                position: [10.0, 80.0, 20.0],
                surface_anchor: None,
            },
        },
        &NoQueries,
        |_| observed = true,
    );
    assert_eq!(disposition, ControlDisposition::Handled);
    assert!(!observed);
    assert_eq!(physics.network_position(), initial);
    assert_eq!(movement.completed_tick(), 100);
}

#[test]
fn dimension_anchor_supersedes_a_pending_actor_move() {
    let (mut movement, mut physics, mut effects, mut speed) = owners();
    physics.apply_server_actor_position([4.0, 5.0, 6.0], Some(true));
    let position = [8.0, 80.0, 9.0];
    let disposition = CommittedGameplayState {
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
        },
        &NoQueries,
        |_| {},
    );
    assert_eq!(
        disposition,
        ControlDisposition::Spatial(SpatialReset::Dimension)
    );
    assert_eq!(physics.network_position(), Some(position));
    assert_eq!(movement.completed_tick(), 100);
}
