//! A committed boat correction keeps the rider's tick clock and eases only the drawn position.

use std::time::Duration;

use super::*;
use crate::movement::PhysicsMovementSample;
use crate::test_support::lake::{Lake, boarded, correct, least_correction, row};
use simulation_clock::TICK_DURATION;

const FRAMES_PER_TICK: u32 = 4;
const FRAME: Duration = Duration::from_micros(12_500);

/// Rows forward for `elapsed`.
fn forward(
    movement: &mut MovementTicker,
    physics: &mut LocalPhysicsController,
    elapsed: Duration,
) -> Vec<PhysicsMovementSample> {
    let input = sim::MovementInput {
        forward: 1.0,
        ..sim::MovementInput::default()
    };
    row(movement, physics, elapsed, input)
}

fn assert_near(actual: [f32; 3], expected: [f32; 3]) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1.0e-3,
            "{actual:?} != {expected:?}"
        );
    }
}

/// The server keeps reporting ticks the boat has rowed past. Reports that barely differ from the
/// prediction neither jump, pause nor slow what the rider sees.
#[test]
fn least_corrections_leave_the_rowed_view_even() {
    let (mut movement, mut physics) = boarded();
    let mut samples = Vec::new();
    for _ in 0..12 {
        samples.extend(forward(&mut movement, &mut physics, TICK_DURATION));
    }
    let mut drawn = Vec::new();
    for frame in 0..18 * FRAMES_PER_TICK {
        if frame % (6 * FRAMES_PER_TICK) == 2 {
            let correction = least_correction(&samples[samples.len() - 5]);
            let (alpha, before) = (
                physics.tick_alpha(),
                physics.render_feet_position().unwrap(),
            );
            assert!(alpha > 0.4, "the correction arrives mid-tick: {alpha}");
            let [previous, position] = correct(&mut movement, &mut physics, correction);
            assert_near(position, previous);
            assert_near(physics.render_feet_position().unwrap(), before);
            assert_eq!(physics.tick_alpha(), alpha);
        }
        samples.extend(forward(&mut movement, &mut physics, FRAME));
        drawn.push(physics.render_feet_position().unwrap()[0]);
    }
    assert_eq!(samples.last().unwrap().tick, 130, "no elapsed time is lost");
    let steps: Vec<f32> = drawn.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let mean = steps.iter().sum::<f32>() / steps.len() as f32;
    for (frame, step) in steps.iter().enumerate() {
        assert!(
            (mean * 0.8..mean * 1.2).contains(step),
            "frame {frame} moved {step} against a mean of {mean}"
        );
    }
}

/// A report that disagrees draws the boat and its rider where they were, then eases both onto
/// the corrected position.
#[test]
fn a_disagreeing_correction_eases_the_rider_with_its_boat() {
    let (mut movement, mut physics) = boarded();
    let mut samples = Vec::new();
    for _ in 0..12 {
        samples.extend(forward(&mut movement, &mut physics, TICK_DURATION));
    }
    forward(&mut movement, &mut physics, FRAME * 2);
    let before = physics.render_feet_position().unwrap();
    let mut correction = least_correction(&samples[samples.len() - 2]);
    correction.position[2] += 1.0;
    correct(&mut movement, &mut physics, correction);
    let mut last = physics.render_feet_position().unwrap();
    assert_near(last, before);
    for _ in 0..3 * FRAMES_PER_TICK {
        forward(&mut movement, &mut physics, FRAME);
        let rider = physics.render_feet_position().unwrap();
        let boat = physics.predicted_vehicle_feed().unwrap().render_position;
        assert_near([rider[0], boat[1], rider[2]], boat);
        // The camera and body draw from the exact position, which has to ease alike.
        let exact = physics.exact_render_feet_position().unwrap();
        assert_near(exact.map(|value| value as f32), rider);
        let step = rider[2] - last[2];
        assert!((-1.0e-3..0.25).contains(&step), "{step}");
        last = rider;
    }
    assert!((last[2] - correction.position[2]).abs() < 1.0e-3);
}

/// A correction beyond the offset cap leaves the eye, and so its picks, at most four blocks
/// from the corrected seat, and that offset still eases out.
#[test]
fn a_large_correction_draws_the_rider_within_the_offset_cap() {
    let (mut movement, mut physics) = boarded();
    let mut samples = Vec::new();
    for _ in 0..12 {
        samples.extend(forward(&mut movement, &mut physics, TICK_DURATION));
    }
    forward(&mut movement, &mut physics, FRAME * 2);
    let mut correction = least_correction(&samples[samples.len() - 2]);
    correction.position[2] += 30.0;
    let [_, seat] = correct(&mut movement, &mut physics, correction);
    let behind = seat[2] - physics.render_feet_position().unwrap()[2];
    assert!((3.9..4.001).contains(&behind), "{behind}");
    for _ in 0..3 {
        forward(&mut movement, &mut physics, TICK_DURATION);
    }
    let drawn = physics.render_feet_position().unwrap();
    assert!((drawn[2] - seat[2]).abs() < 1.0e-3, "{drawn:?} {seat:?}");
}

/// A snap earlier in the frame still drops the frame's elapsed time after a boat correction.
#[test]
fn a_vehicle_correction_keeps_an_earlier_elapsed_discard() {
    let (mut movement, mut physics) = boarded();
    let samples = forward(&mut movement, &mut physics, TICK_DURATION * 4);
    let position = physics.network_position().unwrap();
    physics.reanchor_network_position_before_advance(position, movement.completed_tick(), false);
    assert_eq!(physics.ticks_due(TICK_DURATION * 2), 0);
    let correction = least_correction(&samples[samples.len() - 2]);
    correct(&mut movement, &mut physics, correction);
    assert_eq!(physics.ticks_due(TICK_DURATION * 2), 0);
}

/// A server move on the ridden boat that matches a ridden tick changes nothing. One that differs
/// snaps the rider, as no replay crosses a ride.
#[test]
fn a_matching_move_on_the_ridden_boat_keeps_the_rider_and_its_unsent_inputs() {
    let (mut movement, mut physics) = boarded();
    let samples = forward(&mut movement, &mut physics, TICK_DURATION * 4);
    let ridden = physics.state().cloned();
    let mut place = |sample: &PhysicsMovementSample, position| {
        let mut applied = None;
        CommittedGameplayState {
            movement: &mut movement,
            physics: &mut physics,
            effects: &mut LocalMovementEffectTimeline::default(),
            speed: &mut LocalMovementSpeedAuthority::default(),
            session_generation: 7,
            dimension: 0,
            dimension_transfer_active: false,
        }
        .apply(
            CommittedControlEvent::MovePlayer {
                sequence: 1,
                movement: protocol::MovePlayerEvent {
                    position,
                    mode: protocol::MovePlayerMode::Normal,
                    on_ground: sample.grounded_after_tick,
                    source_tick: sample.tick,
                    riding_runtime_id: 7,
                    ..Default::default()
                },
                riding_actor_resolved: true,
                resolved: ResolvedServerPosition {
                    position,
                    surface_anchor: None,
                },
                source_cohort: None,
            },
            &Lake,
            |observed| {
                if let ControlObservation::Correction { outcome, .. } = observed {
                    applied = Some(outcome);
                }
            },
        );
        (applied, physics.state().cloned(), movement.pending_count())
    };
    for sample in &samples {
        let kept = (None, ridden.clone(), samples.len());
        assert_eq!(place(sample, sample.position), kept, "tick {}", sample.tick);
    }
    let [x, y, z] = samples[1].position;
    let (applied, _, unsent) = place(&samples[1], [x, y, z + 1.0]);
    assert_eq!(
        applied,
        Some(PhysicsCorrectionOutcome::Snapped { tick: 104 })
    );
    assert_eq!(unsent, 0);
}

/// The boats of another dimension are new ones, so none goes on from a ride in the last one.
#[test]
fn a_dimension_change_forgets_the_boats_left_behind() {
    for crossed in [false, true] {
        let (mut movement, mut physics) = boarded();
        for _ in 0..12 {
            forward(&mut movement, &mut physics, TICK_DURATION);
        }
        let walked = physics.advance(TICK_DURATION, Default::default(), &Lake);
        for sample in walked.samples {
            movement.enqueue_completed_physics(sample).unwrap();
        }
        if crossed {
            let position = physics.network_position().unwrap();
            CommittedGameplayState {
                movement: &mut movement,
                physics: &mut physics,
                effects: &mut LocalMovementEffectTimeline::default(),
                speed: &mut LocalMovementSpeedAuthority::default(),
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
                &Lake,
                |_| {},
            );
            // The frame the change arrived in runs no tick.
            assert!(forward(&mut movement, &mut physics, TICK_DURATION).is_empty());
        }
        let boarded = forward(&mut movement, &mut physics, TICK_DURATION).remove(0);
        let speed = boarded.processed.vehicle.unwrap().velocity[0];
        assert_eq!(speed > 0.05, !crossed, "{speed}");
    }
}
