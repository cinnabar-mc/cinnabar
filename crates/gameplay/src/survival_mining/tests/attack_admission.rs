use super::*;

/// A full frame may delay an admitted mining swing, but must not lose or duplicate it.
#[test]
fn mining_swing_retries_with_its_input_after_a_full_frame() {
    let stone = target([1, 2, 3], "minecraft:stone", None);
    for authority in [Server, Client] {
        for full in [false, true] {
            let mut harness = MiningAdmission::new(ticker_with_ticks(1));
            let input = DestroyInput::Held(Some(&stone));
            harness.frame_with_attack(input, authority, None, full);
            assert_eq!(harness.packets.len(), usize::from(!full));
            // Refuse the carrier once too. Retrying it must keep exactly the missing swing.
            crate::movement::flush_player_auth_inputs_guarded(
                &mut harness.ticker,
                1,
                Some(evidence()),
                |_, _, _, _| Err(()),
            )
            .unwrap_err();
            harness.frame_with_attack(input, authority, None, false);
            harness.flush();
            assert_eq!(harness.packets.len(), 2, "{authority:?} full={full}");
            assert_eq!(
                protocol::encode(&harness.packets[0]).unwrap(),
                protocol::encode(&protocol::swing_arm_packet(
                    stone.local_runtime_id,
                    protocol::SwingSource::Mine,
                ))
                .unwrap()
            );
            let sample = protocol::player_auth_input_trace_sample(&harness.packets[1]).unwrap();
            assert_eq!(sample.tick, 101);
            assert_eq!(
                protocol::test_support::packets::input_block_actions(&harness.packets[1])[0].1,
                stone.position
            );
        }
    }
}

#[test]
fn a_deferred_completion_swing_precedes_the_predicted_creative_break() {
    let block = DestroyTarget {
        instant: true,
        ..target([3, 4, 5], "minecraft:obsidian", None)
    };
    for authority in [Server, Client] {
        let mut ticker = ticker_with_ticks(1);
        flush_player_auth_inputs(&mut ticker, 8, Some(evidence()), |_, _| Ok::<_, ()>(())).unwrap();
        let next = ticker.completed_tick() + 1;
        let mut harness = MiningAdmission::new(ticker);
        harness.accept_block(&block);
        harness.frame_with_attack(DestroyInput::Held(Some(&block)), authority, None, true);
        assert_eq!(harness.predictions, [block.position]);
        assert!(harness.packets.is_empty());
        harness
            .ticker
            .enqueue_completed_physics(completed(next))
            .unwrap();
        harness.frame(DestroyInput::Released, authority);
        harness.flush();
        assert_eq!(harness.packets.len(), 3);
        let expected = [
            protocol::swing_arm_packet(block.local_runtime_id, protocol::SwingSource::Mine),
            protocol::creative_destroy_block_packet(
                block.local_runtime_id,
                block.position,
                block.face,
            ),
        ];
        for (packet, expected) in harness.packets.iter().zip(expected) {
            assert_eq!(
                protocol::encode(packet).unwrap(),
                protocol::encode(&expected).unwrap()
            );
        }
        assert_eq!(
            protocol::player_auth_input_trace_sample(&harness.packets[2])
                .unwrap()
                .tick,
            next
        );
    }
}

#[test]
fn resetting_authority_revokes_a_deferred_swing_with_its_mining_input() {
    let stone = target([1, 2, 3], "minecraft:stone", None);
    let mut harness = MiningAdmission::new(ticker_with_ticks(1));
    harness.frame_with_attack(DestroyInput::Held(Some(&stone)), Server, None, true);
    let mut pending = None;
    crate::movement::flush_player_auth_inputs_guarded(
        &mut harness.ticker,
        1,
        Some(evidence()),
        |_, packet, guard, _| {
            pending = Some((guard.unwrap(), packet));
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    let (guard, packet) = pending.unwrap();
    harness.ticker.reset(8, 200, [0.5, 2.620_01, 0.5]);
    let (preceding, movement) = guard.sanitize(packet);
    assert!(preceding.is_empty());
    assert!(protocol::test_support::packets::input_block_actions(&movement).is_empty());
}

#[test]
fn rejected_maintenance_never_sends_or_attaches_a_swing_to_another_break() {
    let first = target([1, 2, 3], "minecraft:stone", None);
    let other = target([2, 2, 3], "minecraft:stone", None);
    for full in [false, true] {
        let mut harness = MiningAdmission::new(ticker_with_ticks(1));
        let existing = held(&mut DestroyMachine::default(), &first, Server);
        assert!(harness.ticker.attach_survival_mining(101, existing));
        harness.frame_with_attack(DestroyInput::Held(Some(&other)), Server, None, full);
        harness.flush();
        assert_eq!(harness.packets.len(), 1, "full={full}");
        assert_eq!(
            protocol::test_support::packets::input_block_actions(&harness.packets[0])[0].1,
            first.position
        );
    }
}

#[test]
fn a_predicted_swing_expires_if_authority_changes_before_its_tick() {
    let block = DestroyTarget {
        instant: true,
        ..target([3, 4, 5], "minecraft:obsidian", None)
    };
    let mut ticker = ticker_with_ticks(1);
    flush_player_auth_inputs(&mut ticker, 8, Some(evidence()), |_, _| Ok::<_, ()>(())).unwrap();
    let mut harness = MiningAdmission::new(ticker);
    harness.accept_block(&block);
    harness.frame_with_attack(DestroyInput::Held(Some(&block)), Server, None, true);
    assert_eq!(harness.predictions, [block.position]);
    harness.ticker.reset(8, 101, [0.5, 2.620_01, 0.5]);
    harness.ticker.set_source(MovementSource::Physics);
    harness
        .ticker
        .enqueue_completed_physics(completed(102))
        .unwrap();
    harness.frame(DestroyInput::Released, Server);
    harness.flush();
    assert_eq!(harness.packets.len(), 1);
    assert!(protocol::test_support::packets::input_block_actions(&harness.packets[0]).is_empty());
}

#[test]
fn pending_attack_keeps_existing_destroy_progress_and_cancellation_advancing() {
    for authority in [Server, Client] {
        for target_state in 0..4 {
            let first = target([1, 2, 3], "minecraft:stone", None);
            let other = target([2, 2, 3], "minecraft:stone", None);
            let mut harness = MiningAdmission::new(ticker_with_ticks(1));
            harness.frame(DestroyInput::Held(Some(&first)), authority);
            harness.flush();
            harness.packets.clear();
            assert_eq!(
                harness.mining.destroying_target(),
                Some((first.position, first.face))
            );
            let mut expected = harness.mining.machine.clone();
            let input = match target_state {
                0 => DestroyInput::Held(Some(&first)),
                1 => DestroyInput::Held(None),
                2 => DestroyInput::Released,
                _ => DestroyInput::Held(Some(&other)),
            };
            let maintenance = if target_state == 3 {
                DestroyInput::Held(None)
            } else {
                input
            };
            harness.melee.observe_input(true, true);
            let mut expected_actions = Vec::new();
            for tick in 102..105 {
                harness
                    .ticker
                    .enqueue_completed_physics(completed(tick))
                    .unwrap();
                expected_actions.push(
                    expected
                        .step(maintenance, STILL, authority)
                        .actions
                        .iter()
                        .map(|action| {
                            (
                                action.kind.wire_value(),
                                action.position,
                                i32::from(action.face),
                            )
                        })
                        .collect::<Vec<_>>(),
                );
            }
            harness.frame_with_attack(input, authority, None, false);
            assert!(harness.melee.press_pending());
            assert_eq!(
                harness.mining.machine, expected,
                "maintenance stalled for {authority:?}, target state {target_state}"
            );
            harness.flush();
            assert_eq!(
                harness
                    .packets
                    .iter()
                    .filter(|packet| protocol::player_auth_input_trace_sample(packet).is_some())
                    .map(protocol::test_support::packets::input_block_actions)
                    .collect::<Vec<_>>(),
                expected_actions,
                "existing destroy actions must travel before the inputs drain"
            );
            assert!(
                harness.predictions.is_empty(),
                "a waiting press started a new destroy"
            );
        }
    }
}

#[test]
fn a_press_retry_waits_for_the_tick_already_advanced_by_destroy_maintenance() {
    for authority in [Server, Client] {
        for same_target in [false, true] {
            let first = target([1, 2, 3], "minecraft:stone", None);
            let next = if same_target {
                first.clone()
            } else {
                target([2, 2, 3], "minecraft:stone", None)
            };
            let mut harness = MiningAdmission::new(ticker_with_ticks(1));
            harness.frame(DestroyInput::Held(Some(&first)), authority);
            harness.flush();
            harness.packets.clear();
            harness.melee.observe_input(true, true);
            harness
                .ticker
                .enqueue_completed_physics(completed(102))
                .unwrap();
            let input = DestroyInput::Held(Some(&next));
            let press = harness.press(input).unwrap();
            let proposal = Some((crate::melee::Crosshair::Block, press));
            harness.frame_with_attack(input, authority, proposal.clone(), true);
            assert!(harness.melee.press_pending());
            let maintained = harness.mining.machine.clone();
            harness.frame_with_attack(input, authority, proposal, false);
            assert!(
                harness.melee.press_pending(),
                "a retry must follow its already-maintained input"
            );
            assert_eq!(
                harness.mining.machine, maintained,
                "retry stepped the same destroy tick twice"
            );
            harness.flush();
            harness.frame(input, authority);
            assert!(!harness.melee.press_pending());
            harness
                .ticker
                .enqueue_completed_physics(completed(103))
                .unwrap();
            harness.frame(input, authority);
            harness.flush();
            assert_eq!(
                harness.mining.destroying_target(),
                Some((next.position, next.face)),
                "the admitted start must use its later movement carrier"
            );
        }
    }
}
