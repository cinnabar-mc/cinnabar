use super::*;
use assets::facts::ItemUseAnimationFact;

/// Starts a thirty-two-tick accepted food use independently of frame cadence.
fn eating() -> (ItemUseRuntime, FrozenMiningSelection) {
    let selection = stack(0, 300, 2);
    let mut runtime = ItemUseRuntime::default();
    runtime.synchronize(7);
    runtime.observe_press(true);
    assert!(
        runtime
            .step(&item_frame(
                100,
                true,
                selection.clone(),
                "minecraft:golden_apple"
            ))
            .started
    );
    (runtime, selection)
}

/// Sends one tick with the fixture's currently selected item and animation.
fn send(
    runtime: &mut ItemUseRuntime,
    tick: u64,
    selection: Option<&FrozenMiningSelection>,
    animation: Option<ItemUseAnimationFact>,
    packets: &mut Vec<protocol::Packet>,
) {
    runtime
        .send_progress_tick(tick, 42, selection, animation, |packet| {
            packets.push(packet);
            Ok::<_, ()>(())
        })
        .unwrap();
}

#[test]
fn use_progress_reports_remaining_duration_after_each_completed_tick() {
    for animation in [ItemUseAnimationFact::Eat, ItemUseAnimationFact::Drink] {
        let (mut runtime, selection) = eating();
        let mut ticks = Vec::new();
        let mut packets = Vec::new();
        for tick in 99..=140 {
            let before = packets.len();
            send(
                &mut runtime,
                tick,
                Some(&selection),
                Some(animation),
                &mut packets,
            );
            if packets.len() != before {
                ticks.push(tick);
            }
        }
        assert_eq!(ticks, [107, 111, 115, 119, 123, 127, 131]);
    }
}

/// The first bite or gulp waits until 24 use ticks are left, then one follows every four ticks.
/// A shorter use starts on its first multiple of four. The bite used to play on the first frame.
#[test]
fn consume_steps_follow_the_remaining_use_ticks() {
    use ItemUseAnimationFact::{Drink, Eat};
    for (identifier, animation, duration, expected) in [
        (
            "minecraft:golden_apple",
            Eat,
            32,
            vec![8, 12, 16, 20, 24, 28, 32],
        ),
        ("minecraft:dried_kelp", Eat, 16, vec![4, 8, 12, 16]),
        (
            "minecraft:potion",
            Drink,
            32,
            vec![8, 12, 16, 20, 24, 28, 32],
        ),
        (
            "minecraft:honey_bottle",
            Drink,
            40,
            vec![16, 20, 24, 28, 32, 36, 40],
        ),
    ] {
        let selection = stack(0, 300, 2);
        let mut runtime = ItemUseRuntime::default();
        runtime.observe_press(true);
        let start = UseFrame {
            air_use: classify(identifier, false, 0, Some(duration)),
            ..item_frame(100, true, selection.clone(), identifier)
        };
        assert!(runtime.step(&start).started, "{identifier}");
        assert_eq!(runtime.take_consume_step(), None, "{identifier}");
        let mut steps = Vec::new();
        for used in 1..=u64::from(duration) {
            let mut packets = Vec::new();
            send(
                &mut runtime,
                99 + used,
                Some(&selection),
                Some(animation),
                &mut packets,
            );
            let step = runtime.take_consume_step();
            assert_eq!(
                step.is_some(),
                !packets.is_empty(),
                "{identifier} at {used}"
            );
            if let Some(step) = step {
                assert_eq!(step.network_id, 300);
                assert_eq!(step.finishes, used == u64::from(duration), "{identifier}");
                steps.push(used);
            }
        }
        assert_eq!(steps, expected, "{identifier}");
    }
}

/// Food that also places a block sends no report, but its bites still sound once each.
#[test]
fn a_block_items_steps_sound_without_a_report() {
    let block_item = NetworkItemStack {
        network_id: 300,
        stack_network_id: 41,
        count: 2,
        block_runtime_id: 5,
        ..NetworkItemStack::empty()
    };
    let digest = block_item.nbt_digest;
    let selection = FrozenMiningSelection {
        slot: 0,
        item: VerifiedNetworkItemStack::try_new(block_item, digest).unwrap(),
    };
    let mut runtime = ItemUseRuntime::default();
    runtime.observe_press(true);
    let start = item_frame(100, true, selection.clone(), "minecraft:golden_apple");
    assert!(runtime.step(&start).started);
    let mut packets = Vec::new();
    let mut steps = 0;
    for tick in [107, 107, 111] {
        send(
            &mut runtime,
            tick,
            Some(&selection),
            Some(ItemUseAnimationFact::Eat),
            &mut packets,
        );
        steps += usize::from(runtime.take_consume_step().is_some());
    }
    assert!(packets.is_empty());
    assert_eq!(steps, 2);
}

#[test]
fn use_progress_retries_failed_admission_without_repeating_a_successful_event() {
    let (mut runtime, selection) = eating();
    assert_eq!(
        runtime.send_progress_tick(
            107,
            42,
            Some(&selection),
            Some(ItemUseAnimationFact::Eat),
            |_| Err("full")
        ),
        Err("full")
    );
    assert_eq!(
        runtime.take_consume_step(),
        None,
        "the retry sounds instead"
    );
    let mut packets = Vec::new();
    for tick in [107, 107, 106, 111] {
        send(
            &mut runtime,
            tick,
            Some(&selection),
            Some(ItemUseAnimationFact::Eat),
            &mut packets,
        );
    }
    assert_eq!(packets.len(), 2);
}

#[test]
fn use_progress_waits_for_a_rejected_release_before_reporting_a_new_use() {
    for animation in [ItemUseAnimationFact::Eat, ItemUseAnimationFact::Drink] {
        let (mut runtime, selection) = eating();
        let mut swings = SwingTracker::default();
        step_and_send(
            &mut runtime,
            &mut swings,
            &item_frame(106, false, selection.clone(), "minecraft:golden_apple"),
            42,
            6,
            |packets| {
                assert_eq!(packets.len(), 1);
                assert_eq!(use_kind(&packets[0]), "release");
                Err(BatchSendError::Full)
            },
        );
        assert!(runtime.is_using());
        let mut packets = Vec::new();
        for tick in [107, 111] {
            send(
                &mut runtime,
                tick,
                Some(&selection),
                Some(animation),
                &mut packets,
            );
        }
        assert!(packets.is_empty(), "a pending release has no new progress");

        runtime.observe_press(true);
        assert!(step_and_send(
            &mut runtime,
            &mut swings,
            &item_frame(112, true, selection.clone(), "minecraft:golden_apple"),
            42,
            6,
            |packets| {
                assert_eq!(
                    packets.iter().map(use_kind).collect::<Vec<_>>(),
                    ["release", "use"]
                );
                Ok(())
            },
        ));
        send(
            &mut runtime,
            119,
            Some(&selection),
            Some(animation),
            &mut packets,
        );
        assert_eq!(packets.len(), 1, "the admitted new use reports progress");
    }
}

#[test]
fn use_progress_stops_on_release_respawn_session_change_and_reselection() {
    for cancellation in 0..4 {
        let (mut runtime, selection) = eating();
        let mut selected = selection.clone();
        match cancellation {
            0 => {
                runtime.step(&item_frame(
                    106,
                    false,
                    selection.clone(),
                    "minecraft:golden_apple",
                ));
            }
            1 => runtime.cancel_for_respawn(),
            2 => runtime.synchronize(8),
            _ => selected.slot = 1,
        }
        let mut packets = Vec::new();
        send(
            &mut runtime,
            107,
            Some(&selected),
            Some(ItemUseAnimationFact::Eat),
            &mut packets,
        );
        send(
            &mut runtime,
            111,
            Some(&selection),
            Some(ItemUseAnimationFact::Eat),
            &mut packets,
        );
        assert!(packets.is_empty());
        assert_eq!(runtime.take_consume_step(), None);
    }
}

#[test]
fn use_progress_requires_a_verified_eating_or_drinking_selection() {
    let (mut runtime, selection) = eating();
    let mut packets = Vec::new();
    for animation in [
        None,
        Some(ItemUseAnimationFact::Bow),
        Some(ItemUseAnimationFact::Crossbow),
        Some(ItemUseAnimationFact::None),
    ] {
        send(&mut runtime, 107, Some(&selection), animation, &mut packets);
    }
    send(
        &mut runtime,
        107,
        None,
        Some(ItemUseAnimationFact::Eat),
        &mut packets,
    );
    assert!(packets.is_empty());
    send(
        &mut runtime,
        107,
        Some(&selection),
        Some(ItemUseAnimationFact::Eat),
        &mut packets,
    );
    assert_eq!(packets.len(), 1);
}

/// Reselecting an eating or drinking stack clears the report once, at cancellation.
#[test]
fn progress_cancellation_clears_reported_use() {
    for animation in [ItemUseAnimationFact::Eat, ItemUseAnimationFact::Drink] {
        for empty in [false, true] {
            let (mut runtime, selection) = eating();
            assert_eq!(runtime.reported_using_item(), Some(true));
            let mut changed = selection.clone();
            if empty {
                changed.item = selection.item.less_one(0).less_one(0);
            } else {
                changed.slot += 1;
            }
            let mut packets = Vec::new();
            send(
                &mut runtime,
                107,
                Some(&changed),
                Some(animation),
                &mut packets,
            );
            assert!(!runtime.is_using());
            assert_eq!(runtime.reported_using_item(), Some(false));
            assert!(
                packets.is_empty(),
                "cancellation does not send progress or a release"
            );
            runtime.adopt_server_using_item(Some(true));
            send(
                &mut runtime,
                111,
                Some(&changed),
                Some(animation),
                &mut packets,
            );
            runtime.step(&item_frame(112, false, changed, "minecraft:golden_apple"));
            assert_eq!(
                runtime.reported_using_item(),
                Some(true),
                "idle maintenance preserves a later server write"
            );
        }
    }
}
