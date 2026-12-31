//! Destroy delays between blocks and the ground contact each tick mines with.

use super::*;

/// Releasing clears the delay, so a fresh press starts at once.
#[test]
fn release_clears_the_destroy_delay() {
    let torch = target([1, 1, 1], "minecraft:torch", None);
    let mut machine = DestroyMachine::default();
    held(&mut machine, &torch, Server);
    machine.step(DestroyInput::Released, STILL, Server);
    assert_eq!(
        kinds(&held(&mut machine, &torch, Server)),
        [(StartDestroy, [1, 1, 1], 1), (PredictDestroy, [1, 1, 1], 1)]
    );
}

/// After a multi-tick block, the next survival block starts on the tick the destroy
/// deadline is reached; a held Creative destroy repeats only once it has passed.
#[test]
fn the_next_block_starts_on_the_destroy_deadline_tick() {
    let shovel = Some("minecraft:golden_shovel");
    let mut machine = DestroyMachine::default();
    let dirt = target([0, 3, 0], "minecraft:dirt", shovel);
    while held(&mut machine, &dirt, Server).broken.is_none() {}
    let next = target([0, 2, 0], "minecraft:dirt", shovel);
    let started = (1u32..=20)
        .find(|_| !held(&mut machine, &next, Server).is_empty())
        .expect("the next block starts");
    assert_eq!(simulation_clock::TICK_DURATION * started, DESTROY_DELAY);

    let instant = |position| DestroyTarget {
        instant: true,
        ..target(position, "minecraft:stone", None)
    };
    let mut machine = DestroyMachine::default();
    held(&mut machine, &instant([0, 0, 0]), Server);
    let next = instant([0, -1, 0]);
    let repeated = (1u32..=20)
        .find(|_| !held(&mut machine, &next, Server).is_empty())
        .expect("the held Creative destroy repeats");
    assert_eq!(
        simulation_clock::TICK_DURATION * (repeated - 1),
        DESTROY_DELAY
    );
}

/// Standing on the ground reports a downward velocity but no displacement, so a held
/// Creative destroy waits out only the delay instead of a block of travel.
#[test]
fn standing_still_mines_with_the_displacement_not_the_velocity() {
    let mut ticker = crate::test_support::survival_mining::ticker_with_ticks(0);
    let mut standing = crate::test_support::survival_mining::completed(101);
    standing.velocity = [0.0, -0.0784, 0.0];
    ticker.enqueue_completed_physics(standing).unwrap();
    let ticks = ticker.unstepped_interaction_ticks(None);
    assert_eq!(ticks.len(), 1);
    assert_eq!(ticks[0].1.moved, 0.0, "standing still moves nowhere");

    let instant = |position| DestroyTarget {
        instant: true,
        ..target(position, "minecraft:stone", None)
    };
    let mut machine = DestroyMachine::default();
    held(&mut machine, &instant([0, 0, 0]), Server);
    let next = instant([0, -1, 0]);
    let repeated = (1u32..=40)
        .find(|_| {
            !machine
                .step(DestroyInput::Held(Some(&next)), ticks[0].1, Server)
                .is_empty()
        })
        .expect("the held Creative destroy repeats");
    assert_eq!(
        simulation_clock::TICK_DURATION * (repeated - 1),
        DESTROY_DELAY
    );
}

/// A tick that lands still mines at the airborne rate: its destroy step precedes movement.
#[test]
fn a_landing_tick_mines_at_the_airborne_rate() {
    let mut ticker = crate::test_support::survival_mining::ticker_with_ticks(0);
    let mut landing = crate::test_support::survival_mining::completed(101);
    landing.grounded_before_tick = false;
    landing.grounded_after_tick = true;
    ticker.enqueue_completed_physics(landing).unwrap();
    let ticks = ticker.unstepped_interaction_ticks(None);
    assert_eq!(ticks.len(), 1);
    assert!(!ticks[0].1.on_ground, "the landing tick mines airborne");
}

/// The block is gone before the tick that finishes it moves, and that tick carries the break.
#[test]
fn a_held_break_precedes_the_movement_of_its_tick() {
    let mut mining = SurvivalMiningRuntime::default();
    let mut ticker = crate::test_support::survival_mining::ticker_with_ticks(0);
    let dirt = target([0, 0, 0], "minecraft:dirt", None);
    let input = DestroyInput::Held(Some(&dirt));
    let mut tick = 100;
    let broken = loop {
        tick += 1;
        assert!(tick < 200, "the block never broke");
        let broken = mining.predict_held(&ticker, input, true, Server);
        ticker
            .enqueue_completed_physics(crate::test_support::survival_mining::completed(tick))
            .unwrap();
        let mut late = Vec::new();
        mining.step_ticks(
            &mut ticker,
            input,
            Server,
            |_| {},
            |_, _| None,
            |position| late.push(position),
        );
        assert_eq!(
            late,
            [] as [[i32; 3]; 0],
            "tick {tick} moved before its break"
        );
        if broken.is_some() {
            break broken;
        }
    };
    assert_eq!(broken, Some([0, 0, 0]));
    let mut carried = Vec::new();
    crate::movement::flush_player_auth_inputs(
        &mut ticker,
        crate::movement::OUTBOX_CAPACITY,
        Some(crate::test_support::survival_mining::evidence()),
        |_, packet| {
            carried.push(packet);
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    let carrier = carried.last().unwrap();
    let sample = protocol::player_auth_input_trace_sample(carrier).unwrap();
    assert_eq!(sample.tick, tick);
    let breaks = protocol::test_support::packets::predicted_block_breaks(carrier);
    assert_eq!(breaks, [[0, 0, 0]]);
}

/// A click after the frame's tick breaks for the next tick, the first to move without the block.
#[test]
fn an_instant_press_after_a_tick_rides_the_next_one() {
    let mut mining = SurvivalMiningRuntime::default();
    let ticker = crate::test_support::survival_mining::ticker_with_ticks(1);
    let block = DestroyTarget {
        instant: true,
        ..target([0, 0, 0], "minecraft:stone", None)
    };
    let (tick, payload) = mining.predict_press(&ticker, &block, Server).unwrap();
    assert_eq!(tick, 102);
    assert_eq!(payload.broken, Some([0, 0, 0]));
}

/// Leaves a golden hoe mines in one held tick.
fn one_tick_leaves() -> DestroyTarget {
    target(
        [0, 0, 0],
        "minecraft:oak_leaves",
        Some("minecraft:golden_hoe"),
    )
}

/// Presses on `block` between ticks, then steps the next tick with `input` as its button state.
fn press_then_tick(block: &DestroyTarget, input: DestroyInput<'_>) -> MiningAdmission {
    let mut admission =
        MiningAdmission::new(crate::test_support::survival_mining::ticker_with_ticks(1));
    admission.frame(DestroyInput::Released, Server);
    admission.flush();
    admission.accept_block(block);
    admission.frame_with_attack(DestroyInput::Held(Some(block)), Server, None, false);
    admission
        .ticker
        .enqueue_completed_physics(crate::test_support::survival_mining::completed(102))
        .unwrap();
    admission.frame_with_attack(input, Server, None, false);
    admission
}

/// A press mines for its whole first tick only while the button still holds that block.
#[test]
fn a_press_mines_its_first_tick_only_while_held_on_the_block() {
    let leaves = one_tick_leaves();
    let other = target([0, 0, 1], "minecraft:stone", None);
    let replaced = DestroyTarget {
        runtime_id: leaves.runtime_id + 1,
        ..target([0, 0, 0], "minecraft:stone", None)
    };
    let held = press_then_tick(&leaves, DestroyInput::Held(Some(&leaves)));
    assert_eq!(held.predictions, [[0, 0, 0]]);
    for input in [
        DestroyInput::Pressed(&leaves),
        DestroyInput::Released,
        DestroyInput::Held(Some(&other)),
        DestroyInput::Held(Some(&replaced)),
        DestroyInput::Held(None),
    ] {
        let mut left = press_then_tick(&leaves, input);
        assert!(left.predictions.is_empty(), "{input:?}");
        assert_eq!(
            left.mining.destroying_target(),
            Some(([0, 0, 0], 1)),
            "{input:?}"
        );
        let abort = left
            .mining
            .machine
            .step(DestroyInput::Released, STILL, Server);
        assert_eq!(kinds(&abort), [(AbortDestroy, [0, 0, 0], 0)], "{input:?}");
    }
}

/// A press between ticks that breaks its block on the coming tick removes it before that tick
/// moves the player, and the tick carries the break once. The tick swings only if the press
/// could not, and a full send queue only delays that swing.
#[test]
fn a_press_that_breaks_on_its_first_tick_precedes_that_ticks_movement() {
    let stone = target([0, 0, 0], "minecraft:stone", None);
    for (block, breaks, press_swung, full) in [
        (one_tick_leaves(), true, true, false),
        (one_tick_leaves(), true, false, false),
        (one_tick_leaves(), true, false, true),
        (stone, false, true, false),
    ] {
        let mut admission =
            MiningAdmission::new(crate::test_support::survival_mining::ticker_with_ticks(1));
        let input = DestroyInput::Held(Some(&block));
        admission.frame(DestroyInput::Released, Server);
        admission.flush();
        admission.accept_block(&block);
        admission.frame_with_attack(input, Server, None, false);
        if !press_swung {
            // An earlier swing blocked the press's own and ends before the tick.
            admission.swings = Default::default();
        }
        // A block that replaced the pressed one never breaks at the pressed one's rate.
        let replaced = DestroyTarget {
            runtime_id: block.runtime_id + 1,
            ..block.clone()
        };
        assert_eq!(admission.predict_tick(&replaced, Server), None);
        assert_eq!(
            admission.predict_tick(&block, Server),
            breaks.then_some([0, 0, 0])
        );
        admission
            .ticker
            .enqueue_completed_physics(crate::test_support::survival_mining::completed(102))
            .unwrap();
        admission.packets.clear();
        admission.frame_with_attack(input, Server, None, full);
        assert_eq!(admission.packets.len(), usize::from(!press_swung && !full));
        assert!(admission.predictions.is_empty(), "nothing breaks twice");
        assert_eq!(
            admission.mining.take_break_cues().len(),
            usize::from(breaks)
        );
        admission.flush();
        let swing = protocol::swing_arm_packet(block.local_runtime_id, protocol::SwingSource::Mine);
        let swing = protocol::encode(&swing).unwrap();
        let (input, swings) = admission.packets.split_last().unwrap();
        assert_eq!(
            protocol::player_auth_input_trace_sample(input)
                .unwrap()
                .tick,
            102
        );
        let swings: Vec<_> = swings
            .iter()
            .map(|packet| protocol::encode(packet).unwrap())
            .collect();
        assert_eq!(swings, vec![swing; usize::from(!press_swung)]);
        let carried: Vec<_> = admission
            .packets
            .iter()
            .flat_map(protocol::test_support::packets::predicted_block_breaks)
            .collect();
        assert_eq!(carried, vec![[0, 0, 0]; usize::from(breaks)]);
    }
}

/// The first tick mines at the rate the player has then, not the one the press had.
#[test]
fn a_waiting_press_mines_with_the_effects_of_its_first_tick() {
    let plain = target([0, 0, 0], "minecraft:dirt", Some("minecraft:golden_shovel"));
    let hasty = DestroyTarget {
        conditions: DestroyConditions {
            haste_amplifier: Some(0),
            ..plain.conditions
        },
        ..plain.clone()
    };
    for (pressed, now, breaks) in [(&hasty, &plain, false), (&plain, &hasty, true)] {
        let broken = breaks.then_some([0, 0, 0]);
        // Once predicted before the tick and once only when the tick is admitted.
        for predicted in [true, false] {
            let mut admission =
                MiningAdmission::new(crate::test_support::survival_mining::ticker_with_ticks(1));
            admission.frame(DestroyInput::Released, Server);
            admission.flush();
            admission.accept_block(pressed);
            admission.frame_with_attack(DestroyInput::Held(Some(pressed)), Server, None, false);
            if predicted {
                assert_eq!(admission.predict_tick(now, Server), broken);
            }
            admission
                .ticker
                .enqueue_completed_physics(crate::test_support::survival_mining::completed(102))
                .unwrap();
            admission.frame_with_attack(DestroyInput::Held(Some(now)), Server, None, false);
            admission.packets.clear();
            admission.flush();
            let carried: Vec<_> = admission
                .packets
                .iter()
                .flat_map(protocol::test_support::packets::predicted_block_breaks)
                .collect();
            assert_eq!(
                carried,
                vec![[0, 0, 0]; usize::from(breaks)],
                "predicted={predicted}"
            );
        }
    }
}
