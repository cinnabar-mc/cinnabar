//! Wire flags follow the vanilla client input and jump-action lanes.

use std::time::Duration;

use protocol::PlayerInputFlags;
use sim::{Aabb, CollisionQuery, CollisionWorld, MovementInput, Vec3, WorldQueryError};

use super::integration_tests::{VersionedFloor, VersionedWall};
use super::settle_tests::settled_sample;
use super::state::ReplayJumpArcFold;
use super::{
    LocalPhysicsController, MovementSource, MovementTicker, PhysicsCorrectionMode,
    PhysicsMovementSample, ProcessedMovementState, physics_movement_input,
    reconcile_candidate_physics_correction, reconcile_timeline_rewind,
};

const TICK: Duration = Duration::from_millis(50);

/// Every raw and processed jump family the outbound encoder can emit.
fn all_jump_flags() -> u128 {
    (PlayerInputFlags::JUMP_DOWN
        | PlayerInputFlags::JUMP_CURRENT_RAW
        | PlayerInputFlags::START_JUMPING
        | PlayerInputFlags::JUMP_PRESSED_RAW
        | PlayerInputFlags::JUMP_RELEASED_RAW
        | PlayerInputFlags::JUMPING
        | PlayerInputFlags::WANT_UP)
        .bits()
}

/// Native processed keyboard jump occupies both Jumping and WantUp lanes.
fn processed_held_jump_mask() -> u128 {
    (PlayerInputFlags::JUMPING | PlayerInputFlags::WANT_UP).bits()
}

/// Floor plus a ceiling low enough that a held jump bonks and settles back
/// onto the floor while the simulator's ten-tick post-jump cooldown is still
/// running. A full-height hop outlives that window, so this is the plain
/// shape that reaches grounded-with-cooldown.
struct CooldownFloor;

impl CollisionWorld for CooldownFloor {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        let mut base = VersionedFloor(1).collision_boxes(query)?;
        let ceiling = Aabb::new(Vec3::new(-64.0, 2.9, -64.0), Vec3::new(64.0, 3.9, 64.0));
        if ceiling.intersects(query) {
            base.value.push(ceiling);
        }
        Ok(base)
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<sim::BlockPhysicsSample, WorldQueryError> {
        VersionedFloor(1).block_physics(block)
    }
}

/// Raw jump-button carriers that mean "the physical button is down" plus the
/// discrete press announcement. They track held input, never the arc.
fn raw_held_jump_mask() -> u128 {
    (PlayerInputFlags::JUMP_DOWN
        | PlayerInputFlags::JUMP_CURRENT_RAW
        | PlayerInputFlags::JUMP_PRESSED_RAW)
        .bits()
}

struct Harness {
    physics: LocalPhysicsController,
    ticker: MovementTicker,
}

fn flag_harness() -> Harness {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(1, 100, [0.0, 2.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);
    // Flag-sequence assertions are orthogonal to the provisional spawn-settle
    // window; dedicated gate coverage lives in `settle_tests`.
    Harness { physics, ticker }
}

/// Advances exactly one fixed tick, admits it for transmission, and returns
/// the wire-visible flag set alongside the completed simulator sample. The
/// admitted admission stays queued for correction witnesses that reconcile a
/// retained range.
fn step_retained(harness: &mut Harness, input: MovementInput) -> (u128, PhysicsMovementSample) {
    step_retained_in(harness, input, &VersionedFloor(1))
}

/// [`step_retained`] in `world`.
fn step_retained_in(
    harness: &mut Harness,
    input: MovementInput,
    world: &impl CollisionWorld,
) -> (u128, PhysicsMovementSample) {
    let previous = harness
        .physics
        .sample_at(harness.physics.state().unwrap().tick)
        .map(|s| s.input)
        .unwrap_or_default();
    let context = super::PhysicsSampleContext {
        input: super::TickInput {
            jump: semantic_input::ActionPhase {
                held: input.jumping,
                pressed: input.jumping && !previous.jump.held,
                released: !input.jumping && previous.jump.held,
            },
            sneak: semantic_input::ActionPhase {
                held: input.sneaking,
                pressed: input.sneaking && !previous.sneak.held,
                released: !input.sneaking && previous.sneak.held,
            },
            sneak_down: input.sneaking,
            sprint_down: input.sprinting,
            ..Default::default()
        },
        ..Default::default()
    };
    let frame = harness
        .physics
        .advance_with_context(TICK, input, context, world);
    assert!(
        frame.blocked.is_none(),
        "unexpected blocked tick: {:?}",
        frame.blocked
    );
    assert_eq!(frame.samples.len(), 1, "50 ms advances exactly one tick");
    let sample = frame
        .samples
        .into_iter()
        .next()
        .expect("one completed tick");
    harness
        .ticker
        .enqueue_completed_physics(sample.clone())
        .expect("completed tick is admissible");
    let snapshot = harness
        .ticker
        .pending_snapshots()
        .pop()
        .expect("queued admission");
    (snapshot.flags.bits(), sample)
}

/// [`step_retained`] that consumes the admission afterwards so bounded
/// outboxes can absorb the long sequences these witnesses drive.
fn step(harness: &mut Harness, input: MovementInput) -> (u128, PhysicsMovementSample) {
    let witnessed = step_retained(harness, input);
    harness.ticker.pop_pending().expect("queued admission");
    witnessed
}

fn jump_input(jumping: bool) -> MovementInput {
    MovementInput {
        jumping,
        ..MovementInput::default()
    }
}

fn sneak_input(sneaking: bool) -> MovementInput {
    MovementInput {
        sneaking,
        ..MovementInput::default()
    }
}

#[test]
fn jump_arc_opens_on_a_ground_takeoff_and_closes_on_landing() {
    let takeoff = ProcessedMovementState::next(false, true, false, false, false);
    assert!(takeoff.jump_initiated);
    assert!(takeoff.jump_arc_active);

    let airborne = ProcessedMovementState::next(true, false, false, false, false);
    assert!(!airborne.jump_initiated);
    assert!(
        airborne.jump_arc_active,
        "the arc rides the airborne window"
    );

    let landing = ProcessedMovementState::next(true, false, true, false, false);
    assert!(!landing.jump_arc_active, "ground contact closes the arc");

    let settled = ProcessedMovementState::next(false, false, true, false, false);
    assert!(!settled.jump_arc_active);
}

#[test]
fn requests_that_cannot_take_off_never_claim_a_jump_arc() {
    // An input edge consumed in mid-air initiates nothing: the simulator can
    // only act on a jump request from the ground.
    let air_tap = ProcessedMovementState::next(false, false, false, false, false);
    assert!(!air_tap.jump_arc_active);
    let free_fall = ProcessedMovementState::next(false, false, false, false, false);
    assert!(!free_fall.jump_arc_active);

    // A wall-blocked attempt may consume its initiation tick, and the fold
    // closes the arc on the next grounded report instead of sticking open.
    // This pins the fold rule only: no end-to-end witness drives
    // `Simulator::tick` to report an initiation and grounded-after contact on
    // one tick (an attempted takeoff leaves the tick airborne), so the fold
    // inputs below stay synthetic by construction.
    let blocked_attempt = ProcessedMovementState::next(false, true, true, false, false);
    assert!(blocked_attempt.jump_arc_active);
    let settled = ProcessedMovementState::next(true, false, true, false, false);
    assert!(!settled.jump_arc_active);
}

#[test]
fn released_jump_clears_wire_jumping_while_the_simulated_arc_continues() {
    let mut ticker = MovementTicker::default();
    ticker.reset(1, 40, [0.0; 3]);
    ticker.set_source(MovementSource::Physics);

    let mut takeoff = settled_sample(41, [0.0, 64.620_01, 0.0]);
    takeoff.jumping = true;
    takeoff.input.jump = semantic_input::ActionPhase {
        held: true,
        pressed: true,
        released: false,
    };
    takeoff.processed = ProcessedMovementState {
        spinning: false,
        spin_started: false,
        jump_initiated: true,
        jump_arc_active: true,
        sneaking: false,
        sprinting: false,
        mode: sim::MovementMode::Walking,
        pose_flags: None,
        forced_sneak: false,
        ride: None,
        flight_request: None,
        refused_sprint: false,
        sprinting_before: None,
        vehicle: None,
    };
    let mut released = settled_sample(42, [0.0, 64.9, 0.0]);
    // The button is up but the simulated arc is still in progress.
    released.processed.jump_arc_active = true;
    released.input.jump.released = true;

    ticker.enqueue_completed_physics(takeoff).unwrap();
    ticker.enqueue_completed_physics(released).unwrap();

    let takeoff_snapshot = ticker.pop_pending().expect("takeoff queued").snapshot;
    for mask in [
        PlayerInputFlags::JUMP_DOWN,
        PlayerInputFlags::JUMP_CURRENT_RAW,
        PlayerInputFlags::START_JUMPING,
        PlayerInputFlags::JUMP_PRESSED_RAW,
        PlayerInputFlags::JUMPING,
        PlayerInputFlags::WANT_UP,
    ] {
        assert_ne!(
            takeoff_snapshot.flags.bits() & mask.bits(),
            0,
            "takeoff must carry {mask:?}"
        );
    }

    let released_snapshot = ticker.pop_pending().expect("release queued").snapshot;
    assert_eq!(
        released_snapshot.flags.bits() & processed_held_jump_mask(),
        0,
        "Jumping follows the processed button, not the airborne arc"
    );
    assert_ne!(
        released_snapshot.flags.bits() & PlayerInputFlags::JUMP_RELEASED_RAW.bits(),
        0,
        "the raw release edge is reported exactly once"
    );
    assert_eq!(
        released_snapshot.flags.bits()
            & (PlayerInputFlags::JUMP_DOWN | PlayerInputFlags::JUMP_CURRENT_RAW).bits(),
        0,
        "raw held-button carriers drop when the button releases"
    );
    assert_eq!(
        released_snapshot.flags.bits() & raw_held_jump_mask(),
        0,
        "no fresh start edges exist after release"
    );
}

#[test]
fn tap_jump_flag_sequence_releases_jumping_before_landing() {
    let mut harness = flag_harness();

    let (takeoff_flags, takeoff) = step(&mut harness, jump_input(true));
    assert!(
        takeoff.grounded_before_tick && !takeoff.grounded_after_tick,
        "the witnessed tick is a real takeoff"
    );
    for mask in [
        PlayerInputFlags::JUMP_DOWN,
        PlayerInputFlags::JUMP_CURRENT_RAW,
        PlayerInputFlags::START_JUMPING,
        PlayerInputFlags::JUMP_PRESSED_RAW,
        PlayerInputFlags::JUMPING,
        PlayerInputFlags::WANT_UP,
    ] {
        assert_ne!(takeoff_flags & mask.bits(), 0);
    }

    let mut airborne_after_release = 0;
    let mut landing_seen = false;
    for _ in 0..40 {
        let (flags, sample) = step(&mut harness, jump_input(false));
        let jumping = flags & processed_held_jump_mask();
        let raw_held = flags & raw_held_jump_mask();
        if !landing_seen {
            if flags & PlayerInputFlags::JUMP_RELEASED_RAW.bits() != 0 {
                // The release tick clears held flags while the arc continues.
                assert_eq!(jumping, 0, "the processed button is released");
                assert_eq!(raw_held, 0);
            } else if !sample.grounded_after_tick {
                assert_eq!(jumping, 0, "airborne ticks keep the released button clear");
                assert_eq!(raw_held, 0, "released buttons carry no raw held flags");
                airborne_after_release += 1;
            } else {
                // First grounded report after the arc: the window closes.
                assert_eq!(jumping, 0, "the landing tick reports ground contact");
                assert_eq!(raw_held, 0);
                landing_seen = true;
            }
        } else {
            // Settled walking after landing claims nothing jump-related.
            assert_eq!(jumping, 0);
            assert_eq!(raw_held, 0);
        }
    }
    assert!(landing_seen, "a tap jump must land within 40 ticks");
    assert!(
        airborne_after_release >= 2,
        "the witness requires a real multi-tick arc, got {airborne_after_release}"
    );
}

#[test]
fn held_jump_keeps_jumping_asserted_on_landing_and_between_takeoffs() {
    let mut harness = flag_harness();

    let mut takeoffs = 0;
    let mut landing_ticks = 0;
    for _ in 0..75 {
        let (flags, sample) = step(&mut harness, jump_input(true));
        let jumping = flags & processed_held_jump_mask();
        assert_eq!(
            jumping,
            processed_held_jump_mask(),
            "held jump keeps both processed lanes"
        );
        if sample.processed.jump_initiated {
            takeoffs += 1;
            assert_ne!(jumping, 0, "an initiation always claims Jumping");
        } else if !sample.grounded_after_tick {
            assert_ne!(jumping, 0, "airborne continuations claim Jumping");
        } else {
            assert_ne!(jumping, 0, "ground contact does not release the button");
            if !sample.grounded_before_tick {
                landing_ticks += 1;
            }
        }
    }
    assert!(takeoffs >= 2, "holding jump repeats hops");
    assert!(
        landing_ticks >= 2,
        "each repeated hop must land before repeating"
    );
}

/// A replay leaves the movement request a blocked sprint is measured against, so the tick after
/// a knockback still refuses the sprint the wall refused before it.
#[test]
fn a_replayed_knockback_judges_a_blocked_sprint_by_the_live_tick() {
    let world = VersionedWall(1);
    let mut harness = flag_harness();
    let sprint_forward = physics_movement_input([0.0, 1.0], 180.0, true, false, false, true, None);
    let edges = (PlayerInputFlags::START_SPRINTING | PlayerInputFlags::STOP_SPRINTING).bits();
    let step = |harness: &mut Harness| {
        let (flags, _) = step_retained_in(harness, sprint_forward, &world);
        harness.ticker.pop_pending().expect("queued admission");
        flags & edges
    };
    let mut held = 0;
    for _ in 0..30 {
        held = step(&mut harness);
    }
    assert_eq!(
        held, edges,
        "a sprint held against a wall starts and stops every tick"
    );

    let tick = harness.physics.state().unwrap().tick;
    let rewind = harness
        .physics
        .queue_server_motion([0.6, 0.4, 0.0], tick - 1)
        .unwrap();
    reconcile_timeline_rewind(&mut harness.ticker, &mut harness.physics, rewind, &world).unwrap();

    assert_eq!(step(&mut harness), edges);
    assert_eq!(
        step(&mut harness),
        PlayerInputFlags::START_SPRINTING.bits(),
        "the knockback's own tick moved the player, so the sprint starts"
    );
}

#[test]
fn sprint_flags_keep_the_forward_gated_sequence_byte_identical() {
    let mut harness = flag_harness();
    let sprint_forward = physics_movement_input([0.0, 1.0], 180.0, true, false, false, true, None);
    let walk_forward = physics_movement_input([0.0, 1.0], 180.0, true, false, false, false, None);

    let (first, _) = step(&mut harness, sprint_forward);
    for mask in [
        PlayerInputFlags::START_SPRINTING,
        PlayerInputFlags::SPRINT_DOWN,
        PlayerInputFlags::SPRINTING,
    ] {
        assert_ne!(first & mask.bits(), 0);
    }
    for _ in 0..2 {
        let (held, _) = step(&mut harness, sprint_forward);
        assert_ne!(held & PlayerInputFlags::SPRINTING.bits(), 0);
        assert_ne!(held & PlayerInputFlags::SPRINT_DOWN.bits(), 0);
        assert_eq!(
            held & (PlayerInputFlags::START_SPRINTING | PlayerInputFlags::STOP_SPRINTING).bits(),
            0,
            "continuous sprint emits no repeat edges"
        );
    }

    let (kept, _) = step(&mut harness, walk_forward);
    assert_eq!(
        kept & (PlayerInputFlags::START_SPRINTING | PlayerInputFlags::STOP_SPRINTING).bits(),
        0,
        "a sprint outlives its request while forward stays held"
    );
    let still = physics_movement_input([0.0, 0.0], 180.0, true, false, false, false, None);
    let (stop, _) = step(&mut harness, still);
    assert_ne!(stop & PlayerInputFlags::STOP_SPRINTING.bits(), 0);
    assert_eq!(stop & PlayerInputFlags::SPRINTING.bits(), 0);
    assert_eq!(stop & PlayerInputFlags::SPRINT_DOWN.bits(), 0);
    for _ in 0..2 {
        let (walked, _) = step(&mut harness, walk_forward);
        assert_eq!(
            walked
                & (PlayerInputFlags::SPRINTING
                    | PlayerInputFlags::SPRINT_DOWN
                    | PlayerInputFlags::START_SPRINTING
                    | PlayerInputFlags::STOP_SPRINTING)
                    .bits(),
            0,
            "walking after stopping claims no sprint family"
        );
    }

    // The forward gate is untouched by processed-state routing: backward-held
    // sprint requests still never produce sprint flags.
    let mut backward_harness = flag_harness();
    let backward_sprint =
        physics_movement_input([0.0, -1.0], 180.0, true, false, false, true, None);
    for _ in 0..2 {
        let (flags, _) = step(&mut backward_harness, backward_sprint);
        assert_eq!(
            flags
                & (PlayerInputFlags::SPRINTING
                    | PlayerInputFlags::SPRINT_DOWN
                    | PlayerInputFlags::START_SPRINTING)
                    .bits(),
            0,
            "backward input cannot sprint"
        );
    }
}

#[test]
fn sneak_flags_track_the_simulator_state() {
    let mut harness = flag_harness();

    let (first, _) = step(&mut harness, sneak_input(true));
    for mask in [
        PlayerInputFlags::START_SNEAKING,
        PlayerInputFlags::SNEAK_DOWN,
        PlayerInputFlags::SNEAKING,
        PlayerInputFlags::WANT_DOWN,
    ] {
        assert_ne!(first & mask.bits(), 0);
    }
    for _ in 0..2 {
        let (held, _) = step(&mut harness, sneak_input(true));
        assert_ne!(held & PlayerInputFlags::SNEAKING.bits(), 0);
        assert_ne!(held & PlayerInputFlags::SNEAK_DOWN.bits(), 0);
        assert_ne!(held & PlayerInputFlags::WANT_DOWN.bits(), 0);
        assert_eq!(
            held & (PlayerInputFlags::START_SNEAKING | PlayerInputFlags::STOP_SNEAKING).bits(),
            0,
            "continuous sneak emits no repeat edges"
        );
    }

    let (stop, _) = step(&mut harness, sneak_input(false));
    assert_ne!(stop & PlayerInputFlags::STOP_SNEAKING.bits(), 0);
    assert_ne!(
        stop & PlayerInputFlags::SNEAK_RELEASED_RAW.bits(),
        0,
        "a physical sneak release retains its raw event"
    );
    assert_eq!(stop & PlayerInputFlags::SNEAKING.bits(), 0);
    assert_eq!(stop & PlayerInputFlags::WANT_DOWN.bits(), 0);
    let (settled, _) = step(&mut harness, sneak_input(false));
    assert_eq!(
        settled
            & (PlayerInputFlags::SNEAKING
                | PlayerInputFlags::SNEAK_DOWN
                | PlayerInputFlags::WANT_DOWN
                | PlayerInputFlags::START_SNEAKING
                | PlayerInputFlags::STOP_SNEAKING)
                .bits(),
        0,
    );
}

#[test]
fn session_resets_clear_an_open_jump_window_and_rearm_fresh_edges() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 0, true);

    let pressed = physics.advance(TICK, jump_input(true), &VersionedFloor(1));
    assert_eq!(pressed.samples.len(), 1);
    assert!(pressed.samples[0].processed.jump_arc_active);

    // A hard reset landing inside the airborne window clears the carried arc:
    // the next neutral tick reports no jump in progress.
    physics.reanchor_network_position([5.0, 65.620_01, 9.0], 200, true);
    let resumed = physics.advance(TICK, MovementInput::default(), &VersionedFloor(1));
    assert_eq!(resumed.samples.len(), 1);
    assert!(!resumed.samples[0].processed.jump_arc_active);

    // Holding jump across the reset reads as a fresh press on solid ground,
    // so a new arc legitimately opens instead of being silently swallowed.
    physics.reanchor_network_position([5.0, 65.620_01, 9.0], 300, true);
    let held_again = physics.advance(TICK, jump_input(true), &VersionedFloor(1));
    assert_eq!(held_again.samples.len(), 1);
    assert!(held_again.samples[0].processed.jump_initiated);
    assert!(held_again.samples[0].processed.jump_arc_active);
}

#[test]
fn exact_mid_air_correction_keeps_every_replayed_flag_byte_identical() {
    let mut harness = flag_harness();
    let (_, _) = step_retained(&mut harness, MovementInput::default());
    let (_, takeoff) = step_retained(&mut harness, jump_input(true));
    let mut airborne = vec![takeoff];
    for _ in 0..3 {
        let (_, sample) = step_retained(&mut harness, jump_input(false));
        assert!(!sample.grounded_after_tick, "witnessed ticks stay airborne");
        airborne.push(sample);
    }
    // Corrections drop queued work up to the corrected tick, so the stable
    // comparison range starts right after the anchor.
    let anchor_tick = airborne[0].tick;
    let expected: Vec<_> = harness
        .ticker
        .pending_snapshots()
        .into_iter()
        .filter(|snapshot| snapshot.tick > anchor_tick)
        .collect();

    // The server confirms the first airborne tick exactly where the client
    // predicted it and still airborne, so the replay reproduces the identical
    // trajectory and every replayed snapshot keeps its exact flag set.
    let anchor = &airborne[0];
    reconcile_candidate_physics_correction(
        &mut harness.ticker,
        &mut harness.physics,
        anchor.position,
        anchor.tick,
        false,
        PhysicsCorrectionMode::ReplayIfRetained,
        &VersionedFloor(1),
    )
    .expect("exact airborne correction replays");

    let replayed: Vec<_> = harness.ticker.pending_snapshots();
    assert_eq!(replayed.len(), expected.len());
    for (expected_snapshot, replayed_snapshot) in expected.iter().zip(replayed.iter()) {
        assert_eq!(expected_snapshot.tick, replayed_snapshot.tick);
        assert_eq!(
            expected_snapshot.flags, replayed_snapshot.flags,
            "tick {} must keep byte-identical flags across an exact replay",
            expected_snapshot.tick
        );
    }
}

#[test]
fn early_landing_correction_closes_the_replayed_jump_arc() {
    let mut harness = flag_harness();
    let (_, _) = step_retained(&mut harness, MovementInput::default());
    let (_, takeoff) = step_retained(&mut harness, jump_input(true));
    let mut airborne = vec![takeoff];
    for _ in 0..3 {
        let (_, sample) = step_retained(&mut harness, jump_input(false));
        assert!(!sample.grounded_after_tick);
        airborne.push(sample);
    }

    // The server reports the player already landed at the second airborne
    // tick. The replayed remainder starts from a grounded anchor with no
    // initiation there. Released input must keep Jumping clear after replay.
    let anchor = &airborne[1];
    reconcile_candidate_physics_correction(
        &mut harness.ticker,
        &mut harness.physics,
        anchor.position,
        anchor.tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &VersionedFloor(1),
    )
    .expect("early-landing correction replays");

    let replayed = harness.ticker.pending_snapshots();
    let after_anchor = replayed
        .iter()
        .find(|snapshot| snapshot.tick > anchor.tick)
        .expect("replayed remainder exists");
    assert_eq!(
        after_anchor.flags.bits() & processed_held_jump_mask(),
        0,
        "replay preserves the released jump button"
    );
}

#[test]
fn a_fresh_edge_inside_the_post_jump_cooldown_initiates_nothing() {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 2.620_01, 0.0], 100, true);
    let mut ticker = MovementTicker::default();
    ticker.reset(1, 100, [0.0, 2.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);
    // Flag-sequence assertions are orthogonal to the provisional spawn-settle
    // window; dedicated gate coverage lives in `settle_tests`.

    // Take off under the low ceiling and hold the button through the bonk
    // until the controller reports ground contact again while the simulator's
    // post-jump cooldown is still running.
    let mut takeoff_seen = false;
    let mut grounded_in_cooldown = false;
    for _ in 0..30 {
        let mut frame = physics.advance(TICK, jump_input(true), &CooldownFloor);
        assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
        assert_eq!(frame.samples.len(), 1, "50 ms advances exactly one tick");
        let sample = frame.samples.pop().expect("one completed tick");
        let grounded_now = sample.grounded_after_tick;
        if !takeoff_seen {
            assert!(
                sample.processed.jump_arc_active,
                "the witnessed hop takes off"
            );
            takeoff_seen = true;
        } else if grounded_now {
            grounded_in_cooldown = true;
        }
        // Keep the admission stream contiguous so the refused tick below
        // enqueues against the ticker's expected sequence.
        ticker.enqueue_completed_physics(sample).unwrap();
        ticker.pop_pending().expect("queued admission");
        if grounded_in_cooldown {
            break;
        }
    }
    assert!(
        takeoff_seen && grounded_in_cooldown,
        "the fixture must land back inside the post-jump cooldown"
    );
    let delay = physics.state().expect("anchored controller").jump_delay;
    assert!(
        delay > 0,
        "the witness requires a live post-jump cooldown, got {delay}"
    );

    // Release and re-press across two zero-due-tick render frames: the edge
    // latch runs on every advance but no simulated tick observes the released
    // button, so the retained cooldown is never cleared before the re-press.
    let empty = physics.advance(Duration::from_millis(10), jump_input(false), &CooldownFloor);
    assert!(
        empty.samples.is_empty(),
        "zero-tick frames complete no ticks"
    );
    let repressed = physics.advance(Duration::from_millis(10), jump_input(true), &CooldownFloor);
    assert!(repressed.samples.is_empty());

    // The next due tick carries that fresh edge into a grounded cooldown
    // tick: the simulator refuses it, so StartJumping must stay clear.
    let mut refused = physics.advance(TICK, jump_input(true), &CooldownFloor);
    assert_eq!(refused.samples.len(), 1);
    let sample = refused.samples.pop().expect("one completed tick");
    assert!(sample.grounded_before_tick);
    assert!(
        sample.grounded_after_tick,
        "the refused tick stays grounded"
    );
    assert!(
        !sample.processed.jump_initiated,
        "a press edge inside the cooldown initiates nothing"
    );
    assert!(!sample.processed.jump_arc_active);
    ticker.enqueue_completed_physics(sample).unwrap();
    let snapshot = ticker.pending_snapshots().pop().expect("queued admission");
    assert_eq!(
        snapshot.flags.bits() & processed_held_jump_mask(),
        processed_held_jump_mask(),
        "Jumping still describes the held button during cooldown"
    );
    assert_eq!(
        snapshot.flags.bits() & PlayerInputFlags::START_JUMPING.bits(),
        0
    );

    // The gate is not a lockout: once the retained cooldown expires under a
    // held button, the simulator's own repeated-request path initiates again.
    let mut reinitiated = false;
    for _ in 0..15 {
        let frame = physics.advance(TICK, jump_input(true), &CooldownFloor);
        let Some(completed) = frame.samples.first() else {
            continue;
        };
        if completed.processed.jump_initiated {
            reinitiated = true;
            break;
        }
        assert!(!completed.processed.jump_arc_active);
    }
    assert!(
        reinitiated,
        "holding through the expired cooldown must initiate normally"
    );
}

#[test]
fn an_airborne_tap_opens_no_arc_and_gestates_no_later_initiation() {
    let mut harness = flag_harness();
    let (_, takeoff) = step(&mut harness, jump_input(true));
    assert!(takeoff.processed.jump_initiated);
    let (_, released) = step(&mut harness, jump_input(false));
    assert!(
        !released.grounded_after_tick,
        "the witness requires real airtime after takeoff"
    );

    // Tap the button for exactly one airborne tick: the fresh edge lands on a
    // tick the simulator cannot turn into a jump.
    let (tap_flags, tap) = step(&mut harness, jump_input(true));
    assert!(!tap.grounded_before_tick);
    assert!(
        !tap.processed.jump_initiated,
        "an air tap initiates nothing"
    );
    assert_eq!(
        tap_flags & processed_held_jump_mask(),
        processed_held_jump_mask(),
        "the airborne tap holds the processed button"
    );
    assert_eq!(tap_flags & PlayerInputFlags::START_JUMPING.bits(), 0);
    let _ = step(&mut harness, jump_input(false));

    // Fall back to rest: nothing may gestate into a later initiation, and the
    // landing itself keeps every processed jump family silent afterwards.
    let mut landed = false;
    for _ in 0..40 {
        let (flags, sample) = step(&mut harness, jump_input(false));
        assert!(
            !sample.processed.jump_initiated,
            "tick {} gestated a ghost initiation",
            sample.tick
        );
        if sample.grounded_after_tick {
            landed = true;
            assert_eq!(
                flags & processed_held_jump_mask(),
                0,
                "the released jump button remains clear on landing"
            );
        } else {
            assert!(!landed, "grounded report followed by airborne sample");
        }
    }
    assert!(landed, "the witnessed fall settles within 40 ticks");
}

#[test]
fn plain_falls_never_assert_any_jump_family() {
    let mut physics = LocalPhysicsController::default();
    // Spawn mid-air with the button untouched: gravity-only free fall.
    physics.reanchor_network_position([0.0, 12.620_01, 0.0], 100, false);
    let mut ticker = MovementTicker::default();
    ticker.reset(1, 100, [0.0, 12.620_01, 0.0]);
    ticker.set_source(MovementSource::Physics);

    let mut landed_ticks = 0;
    for _ in 0..90 {
        let mut frame = physics.advance(TICK, MovementInput::default(), &VersionedFloor(1));
        assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
        assert_eq!(frame.samples.len(), 1, "50 ms advances exactly one tick");
        let sample = frame.samples.pop().expect("one completed tick");
        assert!(!sample.processed.jump_initiated);
        assert!(
            !sample.processed.jump_arc_active,
            "a plain fall never carries a processed arc"
        );
        let grounded = sample.grounded_after_tick;
        ticker.enqueue_completed_physics(sample).unwrap();
        let snapshot = ticker.pending_snapshots().pop().expect("queued admission");
        ticker.pop_pending().expect("queued admission");
        assert_eq!(
            snapshot.flags.bits() & all_jump_flags(),
            0,
            "tick {} asserted a jump family during a buttonless fall",
            snapshot.tick
        );
        if grounded {
            landed_ticks += 1;
        }
    }
    assert!(
        landed_ticks >= 3,
        "the fall must reach and hold ground contact, got {landed_ticks} grounded ticks"
    );
}

#[test]
fn grounded_correction_at_the_initiation_tick_outranks_the_retained_initiation() {
    let mut harness = flag_harness();
    let _ = step_retained(&mut harness, MovementInput::default());
    let (_, takeoff) = step_retained(&mut harness, jump_input(true));
    assert!(takeoff.processed.jump_initiated);
    for _ in 0..3 {
        let (_, sample) = step_retained(&mut harness, jump_input(false));
        assert!(!sample.grounded_after_tick);
    }

    // The server corrects the initiated takeoff tick itself and reports
    // ground contact there, contradicting this client's takeoff prediction.
    // The replay seed clears the internal arc; released input stays clear.
    reconcile_candidate_physics_correction(
        &mut harness.ticker,
        &mut harness.physics,
        takeoff.position,
        takeoff.tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &VersionedFloor(1),
    )
    .expect("correction at the initiated tick replays");

    let replayed = harness.ticker.pending_snapshots();
    assert!(
        !replayed.is_empty(),
        "the replayed remainder past the anchor exists"
    );
    assert!(
        replayed.iter().all(|snapshot| snapshot.tick > takeoff.tick),
        "queued work up to the corrected anchor is dropped"
    );
    for snapshot in &replayed {
        assert_eq!(
            snapshot.flags.bits() & processed_held_jump_mask(),
            0,
            "tick {} must keep the released jump button clear",
            snapshot.tick
        );
    }
}

#[test]
fn correction_upstream_of_the_initiation_asserts_no_phantom_arc() {
    let mut harness = flag_harness();
    let _ = step_retained(&mut harness, MovementInput::default());
    let (_, takeoff) = step_retained(&mut harness, jump_input(true));
    assert!(takeoff.processed.jump_initiated);
    for _ in 0..3 {
        let (_, sample) = step_retained(&mut harness, jump_input(false));
        assert!(!sample.grounded_after_tick);
    }

    // The server contradicts this client's prediction one tick BEFORE the
    // recorded initiation: it reports the player already airborne there at an
    // elevated position. The replayed timeline therefore starts falling and
    // cannot consume the takeoff edge. The held button still survives replay.
    let anchor = [0.0, takeoff.position[1] + 6.0, 0.0];
    reconcile_candidate_physics_correction(
        &mut harness.ticker,
        &mut harness.physics,
        anchor,
        takeoff.tick - 1,
        false,
        PhysicsCorrectionMode::ReplayIfRetained,
        &VersionedFloor(1),
    )
    .expect("the upstream correction is retained and replays");

    let replayed = harness.ticker.pending_snapshots();
    assert!(
        replayed
            .iter()
            .all(|snapshot| snapshot.tick >= takeoff.tick),
        "queued work up to the corrected anchor is dropped"
    );
    assert!(
        replayed.len() >= 4,
        "the witness requires the whole post-anchor window, got {}",
        replayed.len()
    );
    for snapshot in &replayed {
        assert_eq!(
            snapshot.flags.bits() & processed_held_jump_mask(),
            if snapshot.tick == takeoff.tick {
                processed_held_jump_mask()
            } else {
                0
            },
            "tick {} must preserve the recorded held button",
            snapshot.tick
        );
    }
    // The rebuilt timeline genuinely falls from the elevated anchor.
    for pair in replayed.windows(2) {
        assert!(
            pair[1].position[1] < pair[0].position[1],
            "tick {} did not descend across the replayed fall",
            pair[1].tick
        );
    }
}

#[test]
fn early_grounded_correction_replays_a_recorded_mid_air_tap() {
    let mut harness = {
        let mut physics = LocalPhysicsController::default();
        // Spawn mid-air: a plain fall records no jump cooldown anywhere.
        physics.reanchor_network_position([0.0, 12.620_01, 0.0], 100, false);
        let mut ticker = MovementTicker::default();
        ticker.reset(1, 100, [0.0, 12.620_01, 0.0]);
        ticker.set_source(MovementSource::Physics);
        // Correction witnesses reconcile retained ranges directly; dedicated
        // gate coverage lives in `settle_tests`.
        Harness { physics, ticker }
    };
    let _ = step_retained(&mut harness, MovementInput::default());
    let (_, anchor_sample) = step_retained(&mut harness, MovementInput::default());
    let (_, tap) = step_retained(&mut harness, jump_input(true));
    assert!(
        !tap.grounded_before_tick && !tap.processed.jump_initiated,
        "premise: the witnessed press was recorded mid-air"
    );
    let _ = step_retained(&mut harness, jump_input(false));
    let _ = step_retained(&mut harness, MovementInput::default());

    // The server reports ground contact back at the earlier fall tick while
    // the tap's press edge survives in the retained inputs, so the replayed
    // timeline can genuinely consume that press from the corrected ground.
    reconcile_candidate_physics_correction(
        &mut harness.ticker,
        &mut harness.physics,
        anchor_sample.position,
        anchor_sample.tick,
        true,
        PhysicsCorrectionMode::ReplayIfRetained,
        &VersionedFloor(1),
    )
    .expect("the early-grounding correction is retained and replays");

    // Replay preserves the recorded button and rebuilds the takeoff action.
    let replayed = harness.ticker.pending_snapshots();
    assert_eq!(
        replayed.first().map(|snapshot| snapshot.tick),
        Some(tap.tick),
        "the replayed remainder starts at the recorded tap"
    );
    assert!(
        replayed[0].position[1] > anchor_sample.position[1],
        "the replayed tap must leave the corrected ground upward"
    );
    for snapshot in &replayed {
        assert_eq!(
            snapshot.flags.bits() & processed_held_jump_mask(),
            if snapshot.tick == tap.tick {
                processed_held_jump_mask()
            } else {
                0
            },
            "tick {} must preserve the recorded held button",
            snapshot.tick
        );
    }
}

#[test]
fn the_replay_jump_fold_uses_actual_simulator_initiations() {
    let mut fresh = ReplayJumpArcFold::seed(true, false, false);
    assert_eq!(fresh.step(true, false), (true, true));
    assert_eq!(fresh.step(false, false), (false, true));
    assert_eq!(fresh.step(false, true), (false, false));

    let mut refused = ReplayJumpArcFold::seed(true, false, false);
    assert_eq!(refused.step(false, false), (false, false));

    let mut carried = ReplayJumpArcFold::seed(false, false, true);
    assert_eq!(carried.step(false, false), (false, true));
    assert_eq!(carried.step(false, true), (false, false));

    let mut outranked = ReplayJumpArcFold::seed(true, true, true);
    assert_eq!(outranked.step(false, false), (false, false));
}

#[test]
fn processed_sneak_and_sprint_lanes_never_repeat_stop_edges_while_raw_buttons_stay_held() {
    let mut ticker = MovementTicker::default();
    ticker.reset(1, 40, [0.0; 3]);
    ticker.set_source(MovementSource::Physics);

    // Both buttons physically held while the processed states are active.
    let mut held = settled_sample(41, [0.0; 3]);
    held.sneaking = true;
    held.input.sneak.held = true;
    held.input.sneak.pressed = true;
    held.input.sneak_down = true;
    held.input.sprint_down = true;
    held.sprinting = true;
    held.processed.sneaking = true;
    held.processed.sprinting = true;

    // The pose-gated divergence these lanes must survive: the raw buttons
    // stay physically held while a future rule narrows the processed states.
    let mut narrowed = held.clone();
    narrowed.tick = 42;
    narrowed.input.sneak.pressed = false;
    narrowed.processed.sneaking = false;
    narrowed.processed.sprinting = false;

    // ...and they stay narrowed on the next tick without any physical change.
    let still_narrowed = {
        let mut sample = narrowed.clone();
        sample.tick = 43;
        sample
    };

    ticker.enqueue_completed_physics(held).unwrap();
    ticker.enqueue_completed_physics(narrowed).unwrap();
    ticker.enqueue_completed_physics(still_narrowed).unwrap();

    let held_snapshot = ticker.pop_pending().expect("held queued").snapshot;
    for mask in [
        PlayerInputFlags::START_SNEAKING,
        PlayerInputFlags::SNEAK_DOWN,
        PlayerInputFlags::SNEAKING,
        PlayerInputFlags::WANT_DOWN,
        PlayerInputFlags::SNEAK_PRESSED_RAW,
        PlayerInputFlags::START_SPRINTING,
        PlayerInputFlags::SPRINT_DOWN,
        PlayerInputFlags::SPRINTING,
    ] {
        assert_ne!(
            held_snapshot.flags.bits() & mask.bits(),
            0,
            "held must carry {mask:?}"
        );
    }

    let narrowed_snapshot = ticker.pop_pending().expect("narrowed queued").snapshot;
    assert_ne!(
        narrowed_snapshot.flags.bits() & PlayerInputFlags::STOP_SNEAKING.bits(),
        0,
        "the first processed drop reports stop edges exactly once"
    );
    assert_eq!(
        narrowed_snapshot.flags.bits() & PlayerInputFlags::SNEAK_RELEASED_RAW.bits(),
        0,
        "the raw carriers follow the physical button, which stays held"
    );
    assert_ne!(
        narrowed_snapshot.flags.bits() & PlayerInputFlags::SNEAK_CURRENT_RAW.bits(),
        0
    );
    assert_ne!(
        narrowed_snapshot.flags.bits() & PlayerInputFlags::STOP_SPRINTING.bits(),
        0
    );
    assert_ne!(
        narrowed_snapshot.flags.bits() & PlayerInputFlags::WANT_DOWN.bits(),
        0
    );

    let still_snapshot = ticker
        .pop_pending()
        .expect("still-narrowed queued")
        .snapshot;
    assert_eq!(
        still_snapshot.flags.bits()
            & (PlayerInputFlags::STOP_SNEAKING
                | PlayerInputFlags::SNEAK_RELEASED_RAW
                | PlayerInputFlags::STOP_SPRINTING)
                .bits(),
        0,
        "no repeated stop edges while the raw buttons stay physically held"
    );
    assert_eq!(
        still_snapshot.flags.bits()
            & (PlayerInputFlags::START_SNEAKING | PlayerInputFlags::START_SPRINTING).bits(),
        0,
        "no fresh start edges exist without a physical change"
    );
    assert_ne!(
        still_snapshot.flags.bits() & PlayerInputFlags::WANT_DOWN.bits(),
        0
    );
}

/// Raw sneak carriers follow the physical button, not toggled or forced sneak.
#[test]
fn raw_sneak_carriers_follow_the_physical_button() {
    let encode = |sample: &PhysicsMovementSample, previous: &PhysicsMovementSample| {
        super::encoding::input_flags(sample, super::encoding::HeldInput::from(previous)).bits()
    };
    let idle = settled_sample(41, [0.0; 3]);
    let mut toggled = settled_sample(42, [0.0; 3]);
    toggled.sneaking = true;
    toggled.processed.sneaking = true;
    toggled.input.sneak_down = true;
    let toggled_flags = encode(&toggled, &idle);
    assert_ne!(toggled_flags & PlayerInputFlags::SNEAKING.bits(), 0);
    let raw = (PlayerInputFlags::SNEAK_PRESSED_RAW
        | PlayerInputFlags::SNEAK_CURRENT_RAW
        | PlayerInputFlags::SNEAK_RELEASED_RAW)
        .bits();
    assert_eq!(toggled_flags & raw, 0, "a latched sneak holds no button");

    let mut pressed = toggled.clone();
    pressed.input.sneak.held = true;
    pressed.input.sneak.pressed = true;
    let pressed_flags = encode(&pressed, &toggled);
    assert_ne!(
        pressed_flags & PlayerInputFlags::SNEAK_PRESSED_RAW.bits(),
        0
    );
    assert_ne!(
        pressed_flags & PlayerInputFlags::SNEAK_CURRENT_RAW.bits(),
        0
    );
    toggled.input.sneak.released = true;
    let released_flags = encode(&toggled, &pressed);
    assert_ne!(
        released_flags & PlayerInputFlags::SNEAK_RELEASED_RAW.bits(),
        0
    );
    assert_eq!(
        released_flags & PlayerInputFlags::SNEAK_CURRENT_RAW.bits(),
        0
    );
}

#[test]
fn airborne_jump_press_sends_held_and_raw_flags_without_start_jumping() {
    let mut sample = settled_sample(41, [0.0, 64.620_01, 0.0]);
    sample.jumping = true;
    sample.input.jump = semantic_input::ActionPhase {
        held: true,
        pressed: true,
        released: false,
    };
    sample.grounded_before_tick = false;
    sample.grounded_after_tick = false;
    sample.processed.jump_initiated = false;
    sample.processed.jump_arc_active = false;
    let flags = super::encoding::input_flags(&sample, super::encoding::HeldInput::default());
    assert_eq!(flags.bits() & PlayerInputFlags::START_JUMPING.bits(), 0);
    for bit in [
        PlayerInputFlags::JUMPING,
        PlayerInputFlags::WANT_UP,
        PlayerInputFlags::JUMP_DOWN,
        PlayerInputFlags::JUMP_CURRENT_RAW,
        PlayerInputFlags::JUMP_PRESSED_RAW,
    ] {
        assert_ne!(flags.bits() & bit.bits(), 0, "missing {bit:?}");
    }
}

/// The stride scale follows held jump on the ground and in the air, but never ability flight.
#[test]
fn held_jump_is_the_jumping_state_except_in_flight() {
    let mut sample = settled_sample(1, [0.0; 3]);
    assert!(!sample.jumping_state());
    sample.jumping = true;
    for grounded in [true, false] {
        sample.grounded_after_tick = grounded;
        assert!(sample.jumping_state(), "grounded {grounded}");
    }
    sample.processed.mode = sim::MovementMode::Flying;
    assert!(!sample.jumping_state());
}
