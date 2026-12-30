use super::*;
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};

/// Exercises gameplay against explicit bounded admission outcomes.
fn send_use(
    runtime: &mut ItemUseRuntime,
    swings: &mut SwingTracker,
    frame: &UseFrame,
    network: &AdmissionQueue,
) -> bool {
    step_and_send(runtime, swings, frame, 7, 6, |packets| {
        network.send_inventory_packets(packets)
    })
}

/// A rejected throw of the last item leaves the slot for the ledger untouched.
#[test]
fn a_rejected_last_throw_reports_no_inventory_change() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let (ready, _open) = AdmissionQueue::with_command_capacity(2);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let last = item_frame(100, false, stack(4, SNOWBALL, 1), "minecraft:snowball");
    runtime.observe_press(true);
    send_use(&mut runtime, &mut swings, &last, &full);
    assert!(runtime.take_inventory_change().is_none());
    send_use(&mut runtime, &mut swings, &last, &ready);
    let (slot, revision, change) = runtime.take_inventory_change().unwrap();
    assert_eq!((slot, revision), (4, 1));
    assert!(change.to.is_empty());
}

#[test]
fn a_throw_never_queues_its_swing_without_its_transaction() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let throw = |tick, held| item_frame(tick, held, stack(4, SNOWBALL, 16), "minecraft:snowball");
    runtime.observe_press(true);
    assert!(!send_use(
        &mut runtime,
        &mut swings,
        &throw(100, true),
        &full
    ));
    assert_eq!(
        full.pending_command_count(),
        0,
        "the whole batch is rejected"
    );
    assert_eq!(swings.take_started(), None);
    assert!(runtime.predicted.is_none());
    assert!(runtime.rearm_millis.is_none());
    assert!(runtime.inventory_change.is_none());

    let (ready, _open) = AdmissionQueue::with_command_capacity(2);
    let mut sent = Vec::new();
    step_and_send(
        &mut runtime,
        &mut swings,
        &throw(105, false),
        7,
        6,
        |packets| {
            sent = packets.iter().map(wire).collect();
            ready.send_inventory_packets(packets)
        },
    );
    assert_eq!(ready.pending_command_count(), 2);
    assert_eq!(swings.take_started(), Some(6));
    assert_eq!(format!("{:?}", sent[0].kind()), "AnimatePacket");
    let first_id = transaction(&sent[1]).legacy_request_id;
    assert!(protocol::is_legacy_request_id(first_id));
    assert_eq!(
        summary(&transaction(&sent[1])),
        (first_id, 1, vec![16, 15, 16], vec![None; 3])
    );
    assert!(
        !runtime.has_work(false),
        "the admitted press does not repeat"
    );

    runtime.observe_press(true);
    send_use(&mut runtime, &mut swings, &throw(110, false), &full);
    assert_eq!(runtime.predicted.as_ref().unwrap().stack.count(), 15);
    assert_eq!(
        runtime.predicted.as_ref().unwrap().stack.stack_network_id(),
        first_id
    );
    let (ready, _open) = AdmissionQueue::with_command_capacity(2);
    step_and_send(
        &mut runtime,
        &mut swings,
        &throw(111, false),
        7,
        6,
        |packets| {
            let (id, _, sizes, ids) = summary(&transaction(packets.last().unwrap()));
            assert!(id < first_id && protocol::is_legacy_request_id(id));
            assert_eq!((sizes[0], ids[0]), (15, None));
            ready.send_inventory_packets(packets)
        },
    );
    assert_eq!(runtime.predicted.as_ref().unwrap().stack.count(), 14);
}

#[test]
fn a_fishing_rod_use_queues_its_swing_before_the_transaction() {
    let (ready, _open) = AdmissionQueue::with_command_capacity(2);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let rod = item_frame(100, false, stack(4, MENU_ITEM, 1), "minecraft:fishing_rod");
    let mut sent = Vec::new();

    runtime.observe_press(true);
    assert!(!step_and_send(
        &mut runtime,
        &mut swings,
        &rod,
        7,
        6,
        |packets| {
            sent = packets.iter().map(wire).collect();
            ready.send_inventory_packets(packets)
        },
    ));

    assert_eq!(ready.pending_command_count(), 2);
    assert_eq!(format!("{:?}", sent[0].kind()), "AnimatePacket");
    assert_eq!(
        format!("{:?}", sent[1].kind()),
        "InventoryTransactionPacket"
    );
    assert!(runtime.take_inventory_change().is_none());
}

#[test]
fn a_rejected_pearl_does_not_start_its_cooldown() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let pearl = |tick| item_frame(tick, false, stack(2, 422, 16), "minecraft:ender_pearl");
    let cooldown = pearl(100).air_use.unwrap().cooldown().unwrap();
    runtime.observe_press(true);
    send_use(&mut runtime, &mut swings, &pearl(100), &full);
    assert!(runtime.cooldowns.is_empty());
    assert_eq!(runtime.cooldown_progress(cooldown, 100), 0.0);
    let (ready, _open) = AdmissionQueue::with_command_capacity(2);
    send_use(&mut runtime, &mut swings, &pearl(110), &ready);
    assert_eq!(
        runtime.cooldowns,
        [(cooldown.category, 130, cooldown.ticks)]
    );
    assert_eq!(ready.pending_command_count(), 2);
    assert_eq!(runtime.predicted.as_ref().unwrap().stack.count(), 15);
    assert_eq!(runtime.cooldown_progress(cooldown, 110), 1.0);
    let half = 110 + u64::from(cooldown.ticks) / 2;
    assert_eq!(runtime.cooldown_progress(cooldown, half), 0.5);
    assert_eq!(runtime.cooldown_progress(cooldown, 130), 0.0);
    let wind = classify("minecraft:wind_charge", false, 0, None)
        .unwrap()
        .cooldown()
        .unwrap();
    assert_eq!(runtime.cooldown_progress(wind, 110), 0.0);
    runtime.synchronize(1);
    runtime.synchronize(2);
    assert_eq!(runtime.cooldown_progress(cooldown, 110), 0.0);
}

#[test]
fn a_rejected_hold_starts_only_on_the_admitted_tick() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    full.send_inventory_packet(protocol::swing_arm_packet(
        7,
        protocol::SwingSource::ThrowItem,
    ))
    .unwrap();
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    runtime.observe_press(true);
    assert!(!send_use(
        &mut runtime,
        &mut swings,
        &frame(100, true),
        &full
    ));
    assert!(!runtime.is_using());
    assert_eq!(runtime.movement_modifier(), None);
    assert!(runtime.has_work(false));

    let (ready, _open) = AdmissionQueue::with_command_capacity(1);
    assert!(send_use(
        &mut runtime,
        &mut swings,
        &frame(105, true),
        &ready
    ));
    assert_eq!(runtime.active.as_ref().unwrap().started_tick, 105);
    assert_eq!(runtime.movement_modifier(), Some(0.35));
}

#[test]
fn a_rejected_release_still_precedes_a_subsequent_press() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let bread = |tick, held| item_frame(tick, held, stack(0, 257, 8), "minecraft:bread");
    runtime.observe_press(true);
    assert!(send_use(
        &mut runtime,
        &mut swings,
        &bread(100, true),
        &full
    ));
    assert!(!send_use(
        &mut runtime,
        &mut swings,
        &bread(110, false),
        &full
    ));
    assert!(runtime.is_using());

    runtime.observe_press(true);
    let (ready, _open) = AdmissionQueue::with_command_capacity(2);
    let mut sent = Vec::new();
    assert!(step_and_send(
        &mut runtime,
        &mut swings,
        &bread(111, true),
        7,
        6,
        |packets| {
            sent = packets.iter().map(wire).collect();
            ready.send_inventory_packets(packets)
        }
    ));
    assert_eq!(sent.len(), 2);
    assert_eq!(use_kind(&sent[0]), "release");
    assert_eq!(use_kind(&sent[1]), "use");
    assert_eq!(runtime.active.as_ref().unwrap().started_tick, 111);
    assert!(!runtime.has_pending_release());
    let (ready, _open) = AdmissionQueue::with_command_capacity(1);
    assert!(send_use(
        &mut runtime,
        &mut swings,
        &bread(143, true),
        &ready
    ));
    assert_eq!(runtime.active.as_ref().unwrap().started_tick, 143);
}

#[test]
fn a_release_can_be_admitted_while_its_deferred_restart_waits_for_verification() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let crossbow = |tick, held| UseFrame {
        air_use: classify("minecraft:crossbow", false, 0, None),
        ..frame(tick, held)
    };
    runtime.observe_press(true);
    assert!(send_use(
        &mut runtime,
        &mut swings,
        &crossbow(100, true),
        &full
    ));
    send_use(&mut runtime, &mut swings, &crossbow(110, false), &full);
    runtime.observe_press(true);
    send_use(&mut runtime, &mut swings, &crossbow(111, true), &full);

    let hidden = UseFrame {
        selection: None,
        ..crossbow(112, true)
    };
    let (release_queue, _open) = AdmissionQueue::with_command_capacity(1);
    assert!(!step_and_send(
        &mut runtime,
        &mut swings,
        &hidden,
        7,
        6,
        |packets| {
            assert_eq!(packets.len(), 1);
            assert_eq!(use_kind(&wire(&packets[0])), "release");
            release_queue.send_inventory_packets(packets)
        }
    ));
    assert!(!runtime.is_using());
    assert!(runtime.has_work(false));
    assert!(!runtime.has_pending_release());
    assert!(!step_and_send(
        &mut runtime,
        &mut swings,
        &hidden,
        7,
        6,
        |_| { panic!("the deferred restart still needs its verified selection") }
    ));

    let (ready, _open) = AdmissionQueue::with_command_capacity(1);
    assert!(send_use(
        &mut runtime,
        &mut swings,
        &crossbow(113, true),
        &ready
    ));
    assert_eq!(runtime.active.as_ref().unwrap().started_tick, 113);
    assert!(!runtime.pending.latched_press);
    assert!(runtime.pending.deferred_selection.is_none());
}

#[test]
fn a_deferred_click_waits_for_verification_and_cancels_on_selection_change() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let original = item_frame(100, true, stack(4, SNOWBALL, 16), "minecraft:snowball");
    runtime.observe_press(true);
    send_use(&mut runtime, &mut swings, &original, &full);
    assert!(!step_and_send(
        &mut runtime,
        &mut swings,
        &UseFrame {
            selection: None,
            ..original.clone()
        },
        7,
        6,
        |_| panic!("an unverified click must wait")
    ));
    assert!(runtime.has_work(false));

    let replaced = item_frame(105, false, stack(4, SNOWBALL, 15), "minecraft:snowball");
    assert!(!step_and_send(
        &mut runtime,
        &mut swings,
        &replaced,
        7,
        6,
        |_| { panic!("a replaced stack must not receive the old press") }
    ));
    assert!(!runtime.has_work(false));
    assert!(runtime.predicted.is_none());
}

#[test]
fn focus_loss_cancels_a_deferred_click_but_releases_an_admitted_use() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    runtime.observe_press(true);
    send_use(
        &mut runtime,
        &mut swings,
        &item_frame(100, true, stack(4, SNOWBALL, 16), "minecraft:snowball"),
        &full,
    );
    runtime.cancel_pending_input();
    assert!(!runtime.has_work(false));

    runtime.observe_press(true);
    assert!(send_use(
        &mut runtime,
        &mut swings,
        &frame(105, true),
        &full
    ));
    runtime.cancel_pending_input();
    let (ready, _open) = AdmissionQueue::with_command_capacity(1);
    assert!(!send_use(
        &mut runtime,
        &mut swings,
        &frame(110, false),
        &ready
    ));
    assert_eq!(ready.pending_command_count(), 1);
    assert!(!runtime.is_using());
}

#[test]
fn a_closed_connection_drops_a_deferred_use_without_starting_it() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    full.send_inventory_packet(protocol::swing_arm_packet(
        7,
        protocol::SwingSource::ThrowItem,
    ))
    .unwrap();
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    runtime.observe_press(true);
    send_use(&mut runtime, &mut swings, &frame(100, true), &full);
    assert!(!send_use(
        &mut runtime,
        &mut swings,
        &frame(105, true),
        &AdmissionQueue::disconnected()
    ));
    assert!(!runtime.is_using());
    assert!(!runtime.has_work(false));
    assert_eq!(runtime.movement_modifier(), None);
    assert_eq!(swings.take_started(), None);
}

#[test]
fn a_new_session_cancels_a_deferred_click() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    runtime.synchronize(1);
    runtime.observe_press(true);
    send_use(
        &mut runtime,
        &mut swings,
        &item_frame(100, true, stack(4, SNOWBALL, 16), "minecraft:snowball"),
        &full,
    );
    runtime.synchronize(2);
    assert!(!runtime.has_work(false));
    assert!(runtime.pending.deferred_selection.is_none());
    assert!(!runtime.has_pending_release());
}

/// An accepted use marks its own unsent sample after the standalone batch is admitted.
#[test]
fn accepted_use_updates_only_its_exact_tick_before_the_movement_flush() {
    use crate::test_support::survival_mining::{evidence, ticker_with_ticks};
    for admission in [
        Ok(()),
        Err(BatchSendError::Full),
        Err(BatchSendError::Closed),
    ] {
        let mut runtime = ItemUseRuntime::default();
        runtime.observe_press(true);
        let mut swings = SwingTracker::default();
        let mut movement = ticker_with_ticks(2);
        let tick = movement.newest_unsent_sample().unwrap().tick;
        let use_frame = frame(tick, true);
        let before = movement.pending_snapshots();
        let mut packet_order = Vec::new();
        admit_on_tick(
            &mut runtime,
            &mut swings,
            &mut movement,
            &use_frame,
            1,
            6,
            |packets| {
                if admission.is_ok() {
                    packet_order.extend(packets.into_iter().map(|_| "item"));
                }
                admission
            },
        );
        let after = movement.pending_snapshots();
        assert_eq!(after[0], before[0]);
        for (previous, current) in before.iter().zip(&after) {
            let expected = if admission.is_ok() && current.tick == tick {
                previous.flags | protocol::PlayerInputFlags::START_USING_ITEM
            } else {
                previous.flags
            };
            assert_eq!(current.flags, expected);
        }
        assert_eq!(runtime.is_using(), admission.is_ok());
        crate::movement::flush_player_auth_inputs(&mut movement, 8, Some(evidence()), |_, _| {
            packet_order.push("movement");
            Ok::<_, ()>(())
        })
        .unwrap();
        if admission.is_ok() {
            assert_eq!(packet_order, ["item", "movement", "movement"]);
        } else {
            assert_eq!(packet_order, ["movement", "movement"]);
        }
    }
}

/// A throw retry preserves its swing when render publication occurred between sends.
/// A held throw the full queue refuses retries from the hold rather than as a fresh press, so it
/// still yields once an interactive block takes the use, and throws again once it does not.
#[test]
fn a_refused_held_throw_retries_behind_the_repeat_gates() {
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let throw = |tick, target_takes_use| UseFrame {
        target_takes_use,
        ..item_frame(tick, true, stack(4, SNOWBALL, 16), "minecraft:snowball")
    };
    runtime.observe_press(true);
    step_and_send(&mut runtime, &mut swings, &throw(100, false), 7, 6, |_| {
        Ok(())
    });
    let mut refused = 0;
    step_and_send(&mut runtime, &mut swings, &throw(110, false), 7, 6, |_| {
        refused += 1;
        Err(BatchSendError::Full)
    });
    assert_eq!(refused, 1, "the held repeat throws");
    step_and_send(&mut runtime, &mut swings, &throw(111, true), 7, 6, |_| {
        panic!("the refused repeat threw at the interactive block")
    });
    let mut sent = 0;
    step_and_send(&mut runtime, &mut swings, &throw(112, false), 7, 6, |_| {
        sent += 1;
        Ok(())
    });
    assert_eq!(sent, 1, "the hold throws again once aimed away");
}

#[test]
fn a_backpressured_throw_retries_after_its_tick_was_published() {
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let effects = crate::movement::LocalMovementEffectTimeline::default();
    let throw = item_frame(100, true, stack(4, SNOWBALL, 16), "minecraft:snowball");
    swings.sync_ticks(
        (
            SessionGeneration::new(1),
            PositionAuthorityGeneration::new(1),
        ),
        throw.tick,
        &effects,
    );
    runtime.observe_press(true);
    step_and_send(&mut runtime, &mut swings, &throw, 7, 6, |packets| {
        assert_eq!(packets.len(), 2);
        Err(BatchSendError::Full)
    });
    assert_eq!(swings.take_started(), None);
    assert_eq!(swings.published_progress(throw.tick).java, [0.0; 2]);
    step_and_send(&mut runtime, &mut swings, &throw, 7, 6, |packets| {
        assert_eq!(packets.len(), 2, "the throw retry retains its swing");
        assert_eq!(format!("{:?}", packets[0].kind()), "AnimatePacket");
        assert_eq!(
            format!("{:?}", packets[1].kind()),
            "InventoryTransactionPacket"
        );
        Ok(())
    });
    assert_eq!(swings.take_started(), Some(6));
    assert!(!swings.try_swing(throw.tick, 6));
    assert_eq!(
        swings.published_progress(throw.tick + 1).java,
        [0.0, 1.0 / 6.0]
    );
}

#[test]
fn a_fresh_throw_waits_for_an_unpublished_tick() {
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let effects = crate::movement::LocalMovementEffectTimeline::default();
    swings.sync_ticks(
        (
            SessionGeneration::new(1),
            PositionAuthorityGeneration::new(1),
        ),
        100,
        &effects,
    );
    swings.published_progress(100);
    runtime.observe_press(true);
    let throw = |tick| item_frame(tick, false, stack(4, SNOWBALL, 16), "minecraft:snowball");
    let mut sends = 0;
    step_and_send(&mut runtime, &mut swings, &throw(100), 7, 6, |_| {
        sends += 1;
        Ok(())
    });
    assert_eq!(
        sends, 0,
        "fresh throws wait instead of omitting their swing"
    );
    assert!(runtime.has_work(false));
    assert!(runtime.predicted.is_none());
    assert!(runtime.inventory_change.is_none());
    step_and_send(&mut runtime, &mut swings, &throw(101), 7, 6, |packets| {
        assert_eq!(packets.len(), 2);
        sends += 1;
        Ok(())
    });
    assert_eq!(sends, 1);
    assert_eq!(swings.take_started(), Some(6));
    assert!(!runtime.has_work(false));
}

#[test]
fn another_action_cannot_authorize_a_fresh_throw_on_a_published_tick() {
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let effects = crate::movement::LocalMovementEffectTimeline::default();
    swings.sync_ticks(
        (
            SessionGeneration::new(1),
            PositionAuthorityGeneration::new(1),
        ),
        100,
        &effects,
    );
    let mut rejected = swings.clone();
    assert!(rejected.try_swing(100, 6));
    swings.defer_unadmitted_attempt(&rejected);
    swings.published_progress(100);
    runtime.observe_press(true);
    let throw = item_frame(100, false, stack(4, SNOWBALL, 16), "minecraft:snowball");
    let mut sends = 0;
    step_and_send(&mut runtime, &mut swings, &throw, 7, 6, |_| {
        sends += 1;
        Ok(())
    });
    assert_eq!(sends, 0);
    assert!(runtime.has_work(false));
    assert_eq!(swings.take_started(), None);
}

#[test]
fn a_new_press_cannot_reuse_a_canceled_throw_retry() {
    for cancellation in 0..3 {
        let mut runtime = ItemUseRuntime::default();
        runtime.synchronize(1);
        let mut swings = SwingTracker::default();
        let effects = crate::movement::LocalMovementEffectTimeline::default();
        swings.sync_ticks(
            (
                SessionGeneration::new(1),
                PositionAuthorityGeneration::new(1),
            ),
            100,
            &effects,
        );
        let throw = item_frame(100, false, stack(4, SNOWBALL, 16), "minecraft:snowball");
        runtime.observe_press(true);
        step_and_send(&mut runtime, &mut swings, &throw, 7, 6, |_| {
            Err(BatchSendError::Full)
        });
        swings.published_progress(100);
        match cancellation {
            0 => runtime.cancel_pending_input(),
            1 => runtime.synchronize(2),
            _ => {}
        }
        runtime.observe_press(true);
        let mut sends = 0;
        step_and_send(&mut runtime, &mut swings, &throw, 7, 6, |_| {
            sends += 1;
            Ok(())
        });
        assert_eq!(sends, 0);
        assert!(runtime.has_work(false));
    }
}

#[test]
fn a_published_tick_does_not_block_a_use_without_a_swing() {
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let effects = crate::movement::LocalMovementEffectTimeline::default();
    swings.sync_ticks(
        (
            SessionGeneration::new(1),
            PositionAuthorityGeneration::new(1),
        ),
        100,
        &effects,
    );
    swings.published_progress(100);
    runtime.observe_press(true);
    assert!(step_and_send(
        &mut runtime,
        &mut swings,
        &frame(100, true),
        7,
        6,
        |packets| {
            assert_eq!(packets.len(), 1);
            Ok(())
        }
    ));
    assert!(runtime.is_using());
    assert_eq!(swings.take_started(), None);
}

#[test]
fn a_position_correction_revokes_an_old_throw_retry() {
    let mut runtime = ItemUseRuntime::default();
    runtime.synchronize(1);
    let mut swings = SwingTracker::default();
    let effects = crate::movement::LocalMovementEffectTimeline::default();
    let throw = item_frame(100, false, stack(4, SNOWBALL, 16), "minecraft:snowball");
    swings.sync_ticks(
        (
            SessionGeneration::new(1),
            PositionAuthorityGeneration::new(1),
        ),
        100,
        &effects,
    );
    runtime.observe_press(true);
    step_and_send(&mut runtime, &mut swings, &throw, 7, 6, |_| {
        Err(BatchSendError::Full)
    });
    swings.published_progress(100);
    swings.sync_ticks(
        (
            SessionGeneration::new(1),
            PositionAuthorityGeneration::new(2),
        ),
        100,
        &effects,
    );
    swings.published_progress(100);
    let mut sends = 0;
    step_and_send(&mut runtime, &mut swings, &throw, 7, 6, |_| {
        sends += 1;
        Ok(())
    });
    assert_eq!(
        sends, 0,
        "the corrected authority cannot retry the old swing"
    );
    assert!(runtime.has_work(false));
}

/// A rejected pulse retries as a pulse, still once per slot and tick.
#[test]
fn a_rejected_pulse_retries_without_the_rearm_but_not_on_an_accepted_tick() {
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let throw = item_frame(100, false, stack(4, SNOWBALL, 16), "minecraft:snowball");
    let (full, _) = AdmissionQueue::with_command_capacity(0);
    let (ready, _) = AdmissionQueue::with_command_capacity(8);
    runtime.observe_press(true);
    send_use(&mut runtime, &mut swings, &throw, &ready);
    assert_eq!(ready.pending_command_count(), 2);
    let next = UseFrame {
        tick: 101,
        now_millis: throw.now_millis + 50,
        ..throw
    };
    runtime.observe_pulse(true);
    send_use(&mut runtime, &mut swings, &next, &full);
    assert_eq!(ready.pending_command_count(), 2);
    assert!(runtime.pulse_pending(), "the rejected pulse stays latched");
    send_use(&mut runtime, &mut swings, &next, &ready);
    assert_eq!(
        ready.pending_command_count(),
        3,
        "the retried pulse throws inside the rearm without restarting the arm swing"
    );
    runtime.observe_pulse(true);
    send_use(&mut runtime, &mut swings, &next, &ready);
    assert_eq!(ready.pending_command_count(), 3);
    let switched = UseFrame {
        selection: Some(stack(5, SNOWBALL, 16)),
        ..next
    };
    runtime.observe_pulse(true);
    send_use(&mut runtime, &mut swings, &switched, &ready);
    assert_eq!(ready.pending_command_count(), 4);
}

/// With every tick already sent and none due, a press and its release each leave in their own
/// frame; the next tick's input reports the use's start.
#[test]
fn a_use_and_release_between_ticks_send_without_waiting_for_a_tick() {
    use crate::test_support::survival_mining::{completed, evidence, ticker_with_ticks};
    let flush = |movement: &mut crate::movement::MovementTicker| {
        crate::movement::flush_player_auth_inputs(movement, 8, Some(evidence()), |_, _| {
            Ok::<_, ()>(())
        })
        .unwrap();
    };
    let mut movement = ticker_with_ticks(1);
    flush(&mut movement);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    assert!(runtime.frame_sample(&movement, true, true).is_none());
    runtime.observe_press(true);
    assert!(
        runtime.frame_sample(&movement, true, false).is_none(),
        "an aim-assist facing waits for a tick"
    );
    let completed_tick = movement.completed_tick();
    let sample = runtime
        .frame_sample(&movement, true, true)
        .expect("a press resolves between ticks");
    assert_eq!(sample.tick, completed_tick + 1);
    let mut sent = Vec::new();
    let mut admit = |runtime: &mut ItemUseRuntime,
                     movement: &mut crate::movement::MovementTicker,
                     held,
                     sent: &mut Vec<protocol::Packet>| {
        let use_frame = UseFrame {
            position: sample.position,
            ..frame(sample.tick, held)
        };
        admit_on_tick(
            runtime,
            &mut swings,
            movement,
            &use_frame,
            1,
            6,
            |packets| {
                sent.extend(packets.iter().map(wire));
                Ok(())
            },
        );
    };
    admit(&mut runtime, &mut movement, true, &mut sent);
    assert_eq!(sent.len(), 1, "the use leaves in the press frame");
    assert!(runtime.is_using());
    assert!(
        runtime.frame_sample(&movement, true, true).is_none(),
        "a held use waits for a tick"
    );
    let release = runtime
        .frame_sample(&movement, false, true)
        .expect("a release resolves between ticks");
    assert_eq!(release.tick, sample.tick);
    admit(&mut runtime, &mut movement, false, &mut sent);
    assert_eq!(sent.len(), 2);
    assert!(
        observe_transaction(&sent[1])
            .and_then(|sent| sent.release().cloned())
            .is_some(),
        "{:?}",
        sent[1]
    );
    assert_eq!(movement.completed_tick(), completed_tick, "no tick ran");
    movement
        .enqueue_completed_physics(completed(sample.tick))
        .unwrap();
    assert_ne!(
        movement.pending_snapshots()[0].flags.bits()
            & protocol::PlayerInputFlags::START_USING_ITEM.bits(),
        0,
        "the next tick reports the start"
    );
}

#[test]
fn ordered_pending_input_is_not_consumed_by_accepted_use_maintenance() {
    let mut runtime = ItemUseRuntime::default();
    let mut pending = PendingUseInput::new(true);
    let mut swings = SwingTracker::default();
    let press = item_frame(100, true, stack(4, SNOWBALL, 16), "minecraft:snowball");
    runtime.swap_pending_input(&mut pending);
    step_and_send(&mut runtime, &mut swings, &press, 7, 6, |_| {
        Err(BatchSendError::Full)
    });
    runtime.swap_pending_input(&mut pending);
    let maintenance = UseFrame {
        held: false,
        press_consumed: true,
        target_takes_use: false,
        ..press.clone()
    };
    step_and_send(&mut runtime, &mut swings, &maintenance, 7, 6, |_| {
        panic!("no new press belongs to maintenance")
    });
    runtime.swap_pending_input(&mut pending);
    let mut sent = Vec::new();
    step_and_send(&mut runtime, &mut swings, &press, 7, 6, |packets| {
        sent = packets;
        Ok(())
    });
    runtime.swap_pending_input(&mut pending);
    assert_eq!(
        sent.iter()
            .filter_map(observe_transaction)
            .filter(|tx| tx.item_use().is_some())
            .count(),
        1
    );
    assert!(!runtime.has_work(false));
}

#[test]
fn offhand_release_keeps_its_hand_but_identical_reselection_cancels_the_draw() {
    for switched in [false, true] {
        let mut runtime = ItemUseRuntime::default();
        let mut use_frame = frame(100, true);
        use_frame.hand = protocol::ItemUseHand::Offhand;
        runtime.observe_press(true);
        let admitted = runtime.step(&use_frame);
        assert!(admitted.started && runtime.using_offhand());
        let request = protocol::HeldItemRequest {
            hand: protocol::ItemUseHand::Offhand,
            selected_slot: 0,
            selected_item: use_frame.selection.as_ref().unwrap().item.clone(),
            player_position: use_frame.position,
        };
        let click = protocol::click_air_packet(request.clone(), None).unwrap();
        assert_eq!(
            protocol::encode(&admitted.packets[0]).unwrap(),
            protocol::encode(&click).unwrap()
        );
        use_frame.held = false;
        use_frame.tick += 10;
        if switched {
            use_frame.hand = protocol::ItemUseHand::Mainhand;
        }
        let released = runtime.step(&use_frame);
        assert!(!runtime.is_using());
        if switched {
            assert!(released.packets.is_empty());
        } else {
            let expected = protocol::release_item_packet(request).unwrap();
            assert_eq!(
                protocol::encode(&released.packets[0]).unwrap(),
                protocol::encode(&expected).unwrap()
            );
        }
    }
}

#[test]
fn a_rejected_offhand_throw_cannot_retry_from_an_identical_hotbar_stack() {
    let (full, _open) = AdmissionQueue::with_command_capacity(1);
    let (ready, _open) = AdmissionQueue::with_command_capacity(2);
    let mut runtime = ItemUseRuntime::default();
    let mut swings = SwingTracker::default();
    let mut held = item_frame(100, false, stack(0, SNOWBALL, 2), "minecraft:snowball");
    held.hand = protocol::ItemUseHand::Offhand;
    runtime.observe_press(true);
    send_use(&mut runtime, &mut swings, &held, &full);
    assert!(runtime.take_inventory_change().is_none());
    held.hand = protocol::ItemUseHand::Mainhand;
    send_use(&mut runtime, &mut swings, &held, &ready);
    assert_eq!(ready.pending_command_count(), 0);
    assert!(runtime.take_inventory_change().is_none());
}
