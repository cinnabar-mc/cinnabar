use sim::{
    Aabb, CollisionQuery, CollisionWorld, MotionOverlay, MovementEffects, MovementInput,
    PlayerState, PredictionError, PredictionHistory, Simulator, Vec3, WorldQueryError,
};

struct Floor;

impl CollisionWorld for Floor {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let floor = Aabb::new(Vec3::new(-64.0, 0.0, -64.0), Vec3::new(64.0, 1.0, 64.0));
        Ok(CollisionQuery::synthetic(
            floor
                .intersects(query)
                .then_some(floor)
                .into_iter()
                .collect(),
        ))
    }
}

fn initial_state() -> PlayerState {
    let mut state = PlayerState::new(Vec3::new(0.0, 1.0, 0.0));
    state.on_ground = true;
    state
}

fn forward() -> MovementInput {
    MovementInput {
        forward: 1.0,
        ..MovementInput::default()
    }
}

#[test]
fn replay_controls_come_from_retained_raw_input_and_item_modifier() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(8).unwrap();
    history
        .predict(&mut state, forward(), &simulator, &Floor)
        .unwrap();
    let input = MovementInput {
        strafe: 0.25,
        forward: 0.5,
        move_vector_is_raw: true,
        sneaking: true,
        item_use_movement_modifier: Some(0.5),
        movement_speed: Some(0.2),
        ..Default::default()
    };
    let live = history
        .predict_with_controls(&mut state, input, &simulator, &Floor)
        .unwrap();
    assert_eq!(
        live.controls.move_vector.map(|axis| axis as f32),
        [0.0375, 0.075]
    );
    let corrected = history.state_at(1).unwrap().clone();
    let (_, outputs) = history
        .rewind_and_replay_with_controls(&mut state, corrected, &simulator, &Floor, &[])
        .unwrap();
    assert_eq!(outputs, [live]);
    assert_eq!(history.input_at(2), Some(&input));
}

#[test]
fn bounded_history_evicts_whole_oldest_frames_in_tick_order() {
    let mut state = initial_state();
    let mut history = PredictionHistory::new(2).unwrap();
    for _ in 0..3 {
        history
            .predict(&mut state, forward(), &Simulator::default(), &Floor)
            .unwrap();
    }

    assert_eq!(history.len(), 2);
    assert_eq!(history.oldest_tick(), Some(2));
    assert_eq!(history.newest_tick(), Some(3));
}

#[test]
fn correction_replaces_post_tick_state_and_replays_every_later_input() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(8).unwrap();
    for _ in 0..3 {
        history
            .predict(&mut state, forward(), &simulator, &Floor)
            .unwrap();
    }

    let mut corrected = history.state_at(1).unwrap().clone();
    corrected.position.x = 0.25;
    let replay = history
        .rewind_and_replay(&mut state, corrected.clone(), &simulator, &Floor)
        .unwrap();

    let mut independently_replayed = corrected;
    simulator
        .tick(&mut independently_replayed, forward(), &Floor)
        .unwrap();
    simulator
        .tick(&mut independently_replayed, forward(), &Floor)
        .unwrap();
    assert_eq!(state, independently_replayed);
    assert_eq!(replay.corrected_tick, 1);
    assert_eq!(replay.replayed_ticks, 2);
    assert_eq!(history.state_at(3), Some(&state));
}

#[test]
fn traced_replay_returns_each_fresh_tick_result_in_order() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(8).unwrap();
    for _ in 0..3 {
        history
            .predict(&mut state, forward(), &simulator, &Floor)
            .unwrap();
    }

    let mut corrected = history.state_at(1).unwrap().clone();
    corrected.position.x = 0.25;
    let (replay, ticks) = history
        .rewind_and_replay_traced(&mut state, corrected, &simulator, &Floor)
        .unwrap();

    assert_eq!(replay.corrected_tick, 1);
    assert_eq!(replay.replayed_ticks, 2);
    assert_eq!(
        ticks.iter().map(|tick| tick.tick).collect::<Vec<_>>(),
        [2, 3]
    );
    assert!(
        ticks
            .iter()
            .all(|tick| tick.world_identity == ticks[0].world_identity)
    );
    assert_eq!(ticks.last().unwrap().position, state.position);
}

#[test]
fn replay_applies_same_tick_motion_overlays_in_arrival_order() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(8).unwrap();
    for _ in 0..2 {
        history
            .predict(&mut state, forward(), &simulator, &Floor)
            .unwrap();
    }
    let corrected = history.state_at(1).unwrap().clone();
    let final_velocity = Vec3::new(-0.25, 0.8, 0.3);
    let overlays = [
        MotionOverlay {
            tick: 2,
            velocity: Vec3::new(0.6, 0.5, -0.1),
        },
        MotionOverlay {
            tick: 2,
            velocity: final_velocity,
        },
    ];
    history
        .rewind_and_replay_traced_with_overlays(
            &mut state,
            corrected.clone(),
            &simulator,
            &Floor,
            &overlays,
        )
        .unwrap();

    let mut expected = corrected;
    expected.velocity = final_velocity;
    simulator.tick(&mut expected, forward(), &Floor).unwrap();
    assert_eq!(state, expected);
}

#[test]
fn correction_replay_retains_each_ticks_historical_effect_snapshot() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(8).unwrap();
    let inputs = [
        MovementInput::default(),
        MovementInput {
            jumping: true,
            jump_pressed: true,
            effects: MovementEffects {
                jump_boost: Some(1),
                ..MovementEffects::default()
            },
            ..MovementInput::default()
        },
        MovementInput {
            effects: MovementEffects {
                slow_falling: true,
                ..MovementEffects::default()
            },
            ..MovementInput::default()
        },
    ];
    for input in inputs {
        history
            .predict(&mut state, input, &simulator, &Floor)
            .unwrap();
    }

    let mut corrected = history.state_at(1).unwrap().clone();
    corrected.position.x = 0.25;
    history
        .rewind_and_replay(&mut state, corrected.clone(), &simulator, &Floor)
        .unwrap();

    let mut expected = corrected;
    simulator.tick(&mut expected, inputs[1], &Floor).unwrap();
    simulator.tick(&mut expected, inputs[2], &Floor).unwrap();
    assert_eq!(state, expected);
}

#[test]
fn correction_replay_retains_historical_movement_authority_after_a_later_update() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(8).unwrap();
    let inputs = [
        MovementInput {
            forward: 1.0,
            movement_speed: Some(0.1),
            ..MovementInput::default()
        },
        MovementInput {
            forward: 1.0,
            movement_speed: Some(0.2),
            ..MovementInput::default()
        },
        MovementInput {
            forward: 1.0,
            movement_speed: Some(0.4),
            ..MovementInput::default()
        },
    ];
    for input in inputs {
        history
            .predict(&mut state, input, &simulator, &Floor)
            .unwrap();
    }

    let mut corrected = history.state_at(1).unwrap().clone();
    corrected.position.x = 0.25;
    history
        .rewind_and_replay(&mut state, corrected.clone(), &simulator, &Floor)
        .unwrap();

    let mut expected = corrected;
    simulator.tick(&mut expected, inputs[1], &Floor).unwrap();
    simulator.tick(&mut expected, inputs[2], &Floor).unwrap();
    assert_eq!(state, expected);
}

#[test]
fn correction_replay_retains_historical_consumable_use_snapshots() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(8).unwrap();
    let inputs = [
        MovementInput::default(),
        MovementInput {
            forward: 1.0,
            using_consumable: true,
            ..MovementInput::default()
        },
        MovementInput {
            forward: 1.0,
            ..MovementInput::default()
        },
    ];
    for input in inputs {
        history
            .predict(&mut state, input, &simulator, &Floor)
            .unwrap();
    }

    let mut corrected = history.state_at(1).unwrap().clone();
    corrected.position.x = 0.25;
    history
        .rewind_and_replay(&mut state, corrected.clone(), &simulator, &Floor)
        .unwrap();

    let mut expected = corrected;
    simulator.tick(&mut expected, inputs[1], &Floor).unwrap();
    simulator.tick(&mut expected, inputs[2], &Floor).unwrap();
    assert_eq!(state, expected);
}

#[test]
fn correction_older_than_retained_history_is_rejected_transactionally() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(2).unwrap();
    for _ in 0..3 {
        history
            .predict(&mut state, forward(), &simulator, &Floor)
            .unwrap();
    }
    let before_state = state.clone();
    let before_history = history.clone();
    let mut stale = initial_state();
    stale.tick = 1;

    assert_eq!(
        history.rewind_and_replay(&mut state, stale, &simulator, &Floor),
        Err(PredictionError::CorrectionNotRetained {
            tick: 1,
            oldest: Some(2),
            newest: Some(3),
        })
    );
    assert_eq!(state, before_state);
    assert_eq!(history, before_history);
}

#[test]
fn zero_capacity_is_rejected_instead_of_silently_disabling_rewind() {
    assert_eq!(
        PredictionHistory::new(0),
        Err(PredictionError::ZeroCapacity)
    );
}

#[test]
fn newest_tick_non_finite_correction_is_rejected_transactionally() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(2).unwrap();
    history
        .predict(&mut state, forward(), &simulator, &Floor)
        .unwrap();
    let before_state = state.clone();
    let before_history = history.clone();
    let mut corrected = state.clone();
    corrected.position.x = f64::NAN;

    assert!(matches!(
        history.rewind_and_replay(&mut state, corrected, &simulator, &Floor),
        Err(PredictionError::Simulation(
            sim::SimulationError::NonFiniteState { .. }
        ))
    ));
    assert_eq!(state, before_state);
    assert_eq!(history, before_history);
}

#[test]
fn newest_tick_out_of_range_correction_is_rejected_transactionally() {
    let simulator = Simulator::default();
    let mut state = initial_state();
    let mut history = PredictionHistory::new(2).unwrap();
    history
        .predict(&mut state, forward(), &simulator, &Floor)
        .unwrap();
    let before_state = state.clone();
    let before_history = history.clone();
    let mut corrected = state.clone();
    corrected.position.x = f64::from(i32::MAX);

    assert_eq!(
        history.rewind_and_replay(&mut state, corrected, &simulator, &Floor),
        Err(PredictionError::Simulation(sim::SimulationError::World(
            WorldQueryError::CoordinateOutOfRange,
        )))
    );
    assert_eq!(state, before_state);
    assert_eq!(history, before_history);
}
