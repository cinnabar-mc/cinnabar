//! Replies to server transactions, with the player's own items and running use.
use super::*;
use crate::{
    melee::MeleeRuntime,
    movement::LocalPhysicsController,
    transaction_reply::{ReplyContext, RequestedItem, RequestedItems, transaction_reply},
};
use client_world::{CommittedControlEvent, WorldAuthority};
use protocol::TransactionRequestEvent as Request;

const POSITION: [f32; 3] = [0.5, 65.62, 0.5];

/// A player holding a bow in slot 2, the selected one, and a menu item in slot 5.
fn player() -> player_state::PlayerState {
    let mut player = player_state::PlayerState::new(7);
    player.inventory.set_local_selected_slot(2);
    let ledger = player.inventory.ledger_mut();
    for (slot, network_id) in [(2, BOW), (5, MENU_ITEM)] {
        ledger.apply(&protocol::InventoryEvent::Slot(
            protocol::InventorySlotEvent {
                identity: protocol::SlotIdentity {
                    container: protocol::ContainerIdentity::window(
                        protocol::PLAYER_INVENTORY_WINDOW_ID,
                    ),
                    slot,
                },
                stack: NetworkItemStack {
                    network_id,
                    stack_network_id: 41,
                    count: 1,
                    nbt_digest: Sha256::digest([]).into(),
                    ..NetworkItemStack::empty()
                },
                storage_item: None,
            },
        ));
    }
    player
}

fn world() -> WorldAuthority {
    let mut world = WorldAuthority::new(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol::air_network_id(false),
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    );
    assert!(world.seed_item_registry(protocol::ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    }));
    world
}

/// A bow drawn from slot 2 by the held button.
fn using_bow() -> ItemUseRuntime {
    let mut runtime = ItemUseRuntime::default();
    runtime.observe_press(true);
    runtime.step(&frame(100, true));
    assert!(runtime.is_using());
    runtime
}

/// The item a request from `player` names.
fn requested(player: &player_state::PlayerState, request: Request) -> RequestedItem {
    let mut items = RequestedItems::default();
    items.capture(1, request, player);
    items.take(1).unwrap()
}

fn held(slot: u8, network_id: i32) -> HeldItemRequest {
    let FrozenMiningSelection { slot, item } = selection(slot, network_id);
    HeldItemRequest {
        hand: protocol::ItemUseHand::Mainhand,
        selected_slot: slot,
        selected_item: item,
        player_position: POSITION,
    }
}

fn encoded(packet: Option<protocol::Packet>) -> Option<Vec<u8>> {
    packet.map(|packet| protocol::encode(&packet).unwrap().to_vec())
}

#[test]
fn server_uses_answer_with_the_requested_slot() {
    let (player, world) = (player(), world());
    let direction = [0.5, 0.0, -1.0];
    let answer = |request| {
        encoded(transaction_reply(
            request,
            ReplyContext {
                sequence: 1,
                held: requested(&player, request),
                player_position: Some(POSITION),
                tick: 100,
                world: &world,
                physics: &mut LocalPhysicsController::default(),
                item_use: None,
                melee: None,
            },
        ))
    };
    for (slot, network_id) in [(2, BOW), (5, MENU_ITEM)] {
        assert_eq!(
            answer(Request::UseItem { slot }),
            encoded(protocol::click_air_packet(held(slot, network_id), None).ok()),
        );
        assert_eq!(
            answer(Request::UseItemAsAttack { slot, direction }),
            encoded(
                protocol::use_item_as_attack_packet(held(slot, network_id), direction, false).ok()
            ),
        );
    }
}

/// The reply reports the player's own cooldown, which an attack that runs starts.
#[test]
fn an_item_attack_reply_reports_the_running_cooldown() {
    let mut world = world();
    let spear = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:iron_spear")
        .unwrap()
        .network_id;
    let cooldown = protocol::ItemAttackCooldown {
        category: "fixture:jab".into(),
        ticks: 20,
    };
    world.set_item_attack_timings(Arc::new(
        [(
            "minecraft:iron_spear".into(),
            protocol::ItemAttackTiming {
                attack_cooldown: Some(cooldown),
                piercing_weapon: true,
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
    ));
    let direction = [0.5, 0.0, -1.0];
    let mut melee = MeleeRuntime::default();
    for (tick, on_cooldown) in [(100, false), (101, true), (119, true), (120, false)] {
        let reply = transaction_reply(
            Request::UseItemAsAttack { slot: 2, direction },
            ReplyContext {
                sequence: 1,
                held: selection(2, spear).into(),
                player_position: Some(POSITION),
                tick,
                world: &world,
                physics: &mut LocalPhysicsController::default(),
                item_use: None,
                melee: Some(&mut melee),
            },
        );
        assert_eq!(
            encoded(reply),
            encoded(
                protocol::use_item_as_attack_packet(held(2, spear), direction, on_cooldown).ok()
            ),
            "tick {tick}"
        );
    }
}

#[test]
fn a_server_release_answers_once_and_only_for_a_running_use() {
    let (player, world) = (player(), world());
    let mut physics = LocalPhysicsController::default();
    let mut release = |runtime: &mut ItemUseRuntime, sequence| {
        let held = requested(&player, Request::ReleaseItem);
        runtime.receive_server_release(sequence, &held);
        transaction_reply(
            Request::ReleaseItem,
            ReplyContext {
                sequence,
                held,
                player_position: Some(POSITION),
                tick: 100,
                world: &world,
                physics: &mut physics,
                item_use: Some(runtime),
                melee: None,
            },
        )
    };
    let mut runtime = ItemUseRuntime::default();
    assert!(release(&mut runtime, 1).is_none());

    let mut runtime = using_bow();
    assert_eq!(
        encoded(release(&mut runtime, 2)),
        encoded(protocol::release_item_packet(held(2, BOW)).ok()),
    );
    assert!(!runtime.is_using());
    assert!(release(&mut runtime, 3).is_none());

    // The use began with another item, so it stops without a release.
    runtime.observe_press(false);
    runtime.observe_press(true);
    runtime.step(&item_frame(
        200,
        true,
        selection(2, MENU_ITEM),
        "minecraft:trident",
    ));
    assert!(runtime.is_using());
    assert!(release(&mut runtime, 4).is_none());
    assert!(!runtime.is_using());
}

/// A release answers for the use it finds on arrival, whatever happens before its turn.
#[test]
fn nothing_later_changes_what_a_waiting_server_release_owes() {
    type Event = fn(&mut ItemUseRuntime);
    let events: [(&str, Event); 6] = [
        ("input hold", |runtime| runtime.cancel_for_respawn()),
        ("reselection", |runtime| runtime.retire_reselected_use(5)),
        ("item change", |runtime| {
            runtime.step(&UseFrame {
                selection: Some(selection(2, MENU_ITEM)),
                air_use: None,
                ..frame(101, true)
            });
        }),
        ("button-up", |runtime| {
            runtime.step(&frame(101, false));
        }),
        ("server stop", |runtime| {
            runtime.adopt_server_using_item(Some(false));
            runtime.resolve_server_using_item(&frame(101, true));
        }),
        ("another frame", |runtime| {
            runtime.receive_server_release(1, &selection(5, MENU_ITEM).into());
        }),
    ];
    for (name, event) in events {
        let mut runtime = using_bow();
        runtime.receive_server_release(1, &selection(2, BOW).into());
        assert!(!runtime.is_using(), "{name}");
        event(&mut runtime);
        assert!(
            runtime
                .settle_server_release(1, &mut Default::default())
                .is_some(),
            "{name}"
        );
    }
}

/// Server flags wait for the next tick, so a release also drops the start queued before it. A
/// start behind it still counts.
#[test]
fn a_server_release_supersedes_only_the_queued_start_before_it() {
    let start = client_world::MovementFlagUpdate {
        using_item: Some(true),
        ..Default::default()
    };
    for start_first in [true, false] {
        let mut movement = crate::movement::MovementTicker::default();
        movement.reset(7, 100, POSITION);
        movement.set_source(crate::movement::MovementSource::Physics);
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(POSITION, 100, true);
        let mut runtime = using_bow();
        if start_first {
            physics.defer_actor_data(0, start, None);
        }
        runtime.receive_server_release(1, &selection(2, BOW).into());
        assert!(runtime.settle_server_release(1, &mut physics).is_some());
        if !start_first {
            physics.defer_actor_data(0, start, None);
        }
        crate::movement::settle_server_writes(
            &mut movement,
            &mut physics,
            &crate::test_support::lake::Lake,
        );
        assert_eq!(physics.live_using_item(), !start_first);
        let taken = physics.take_server_using_item();
        assert_eq!(taken, (!start_first).then_some(true));
    }
}

/// A use started since the release arrived is not the one it ends.
#[test]
fn a_newer_use_outlives_a_waiting_server_release() {
    type Start = fn(&mut ItemUseRuntime);
    let starts: [(&str, Start); 2] = [
        ("air use", |runtime| {
            runtime.observe_press(true);
            runtime.step(&frame(110, true));
        }),
        ("block use", |runtime| {
            assert!(runtime.start_use_on(
                protocol::ItemUseHand::Mainhand,
                selection(2, BOW),
                200,
                1.0,
                110
            ));
        }),
    ];
    for (name, start) in starts {
        for (mut runtime, owed) in [(using_bow(), true), (ItemUseRuntime::default(), false)] {
            runtime.receive_server_release(1, &selection(2, BOW).into());
            start(&mut runtime);
            let mut physics = LocalPhysicsController::default();
            physics.write_local_using_item(true);
            assert_eq!(
                runtime.settle_server_release(1, &mut physics).is_some(),
                owed,
                "{name}"
            );
            assert!(runtime.is_using(), "{name}, owed: {owed}");
            assert!(physics.live_using_item(), "{name}, owed: {owed}");
        }
    }
}

/// A new use must not reach the server ahead of the release its predecessor still owes.
#[test]
fn a_press_waits_for_the_owed_server_release() {
    let mut runtime = using_bow();
    runtime.receive_server_release(1, &selection(2, BOW).into());
    runtime.observe_press(true);
    let mut swings = Default::default();
    let mut admit = |runtime: &mut _| {
        let mut sent = Vec::new();
        step_and_send(runtime, &mut swings, &frame(110, true), 7, 6, |packets| {
            sent.extend(packets.iter().map(use_kind));
            Ok(())
        });
        sent
    };
    assert!(admit(&mut runtime).is_empty());
    assert!(
        runtime
            .settle_server_release(1, &mut Default::default())
            .is_some()
    );
    assert_eq!(admit(&mut runtime), ["use"]);
    assert!(runtime.is_using());
}

/// A press waiting for the owed release uses the item it was made with or nothing at all.
#[test]
fn a_waiting_press_never_uses_a_replacement_item() {
    let other = || item_frame(111, true, selection(5, MENU_ITEM), "minecraft:trident");
    let unverified = || UseFrame {
        selection: None,
        ..frame(111, true)
    };
    let cases = [
        ("same item", frame(111, true), frame(112, true), vec!["use"]),
        (
            "unverified meanwhile",
            unverified(),
            frame(112, true),
            vec!["use"],
        ),
        (
            "replaced after the release",
            frame(111, true),
            other(),
            vec![],
        ),
        ("replaced and restored", other(), frame(112, true), vec![]),
        (
            "taken by a block",
            UseFrame {
                press_consumed: true,
                ..frame(111, true)
            },
            frame(112, true),
            vec![],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, waiting, after, expected) in cases {
        let mut runtime = using_bow();
        runtime.receive_server_release(1, &selection(2, BOW).into());
        runtime.observe_press(true);
        let mut swings = Default::default();
        let mut sent = Vec::new();
        for (frame, settles) in [(frame(110, true), false), (waiting, false), (after, true)] {
            if settles {
                assert!(
                    runtime
                        .settle_server_release(1, &mut Default::default())
                        .is_some()
                );
            }
            step_and_send(&mut runtime, &mut swings, &frame, 7, 6, |packets| {
                sent.extend(packets.iter().map(use_kind));
                Ok(())
            });
        }
        if sent != expected {
            wrong.push((name, sent));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// What reached the use ahead of the release still counts: a death or server stop leaves nothing
/// owed, a button-up keeps its own release, and an earlier server start is cleared.
#[test]
fn earlier_events_come_before_a_waiting_server_release() {
    let bow = selection(2, BOW);
    type Event = fn(&mut ItemUseRuntime);
    let stops: [(&str, Event); 2] = [
        ("death", |runtime| runtime.retire_for_respawn()),
        ("server stop", |runtime| runtime.stop_for_server_control()),
    ];
    for (name, stop) in stops {
        let mut runtime = using_bow();
        runtime.receive_server_release(1, &bow.clone().into());
        stop(&mut runtime);
        assert!(
            runtime
                .settle_server_release(1, &mut Default::default())
                .is_none(),
            "{name}"
        );
    }

    let mut runtime = using_bow();
    runtime.observe_use_button(false);
    runtime.receive_server_release(1, &bow.clone().into());
    assert_eq!(kinds(&runtime.step(&frame(101, false))), ["release"]);
    assert!(
        runtime
            .settle_server_release(1, &mut Default::default())
            .is_none()
    );

    let mut runtime = ItemUseRuntime::default();
    runtime.adopt_server_using_item(Some(true));
    runtime.receive_server_release(1, &bow.clone().into());
    runtime.adopt_server_using_item(Some(true));
    assert!(!runtime.resolve_server_using_item(&frame(101, false)));
    assert!(
        runtime
            .settle_server_release(1, &mut Default::default())
            .is_none()
    );
    assert!(!runtime.resolve_server_using_item(&frame(102, false)));
}

/// A server stop applied but not yet observed by item use leaves nothing to release.
#[test]
fn a_release_behind_a_server_stop_owes_no_reply() {
    let mut runtime = using_bow();
    let mut physics = LocalPhysicsController::default();
    physics.stop_item_use_for_game_mode();
    runtime.receive_server_release(1, &selection(2, BOW).into());
    assert!(runtime.settle_server_release(1, &mut physics).is_none());
    assert!(!runtime.is_using());
}

/// A request dropped for a missing actor never reaches a control, so its item is forgotten.
#[test]
fn only_undelivered_requests_keep_their_items() {
    let player = player();
    let mut items = RequestedItems::default();
    for sequence in 1..=3 {
        items.capture(sequence, Request::ReleaseItem, &player);
    }
    let waiting = CommittedControlEvent::TransactionRequest {
        sequence: 2,
        request: Request::ReleaseItem,
    };
    items.retire(2, &[waiting]);
    assert_eq!(
        [1, 2, 3].map(|sequence| items.take(sequence).is_some()),
        [false, true, true]
    );
}

/// The reply names the hand whose use the release ended, even while a move of that item waits for
/// the server.
#[test]
fn a_server_release_answers_for_the_off_hand_that_holds_the_use() {
    for moving in [false, true] {
        let (mut player, world) = (player(), world());
        let ledger = player.inventory.ledger_mut();
        ledger.apply(&protocol::InventoryEvent::Authority(
            protocol::InventoryAuthority::Server,
        ));
        ledger.set_offhand_parity(true);
        ledger.apply(&protocol::InventoryEvent::Content(
            protocol::InventoryContentEvent {
                container: protocol::ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
                slots: Arc::from([NetworkItemStack {
                    network_id: MENU_ITEM,
                    stack_network_id: 42,
                    count: 1,
                    nbt_digest: Sha256::digest([]).into(),
                    ..NetworkItemStack::empty()
                }]),
                storage_item: NetworkItemStack::empty(),
            },
        ));
        let (offhand, _) = crate::item_use::selection::verified_offhand(&player, 2).unwrap();
        let mut runtime = ItemUseRuntime::default();
        runtime.observe_press(true);
        runtime.step(&UseFrame {
            hand: protocol::ItemUseHand::Offhand,
            selection: Some(offhand.clone()),
            ..frame(100, true)
        });
        assert!(runtime.using_offhand());
        if moving {
            let ledger = player.inventory.ledger_mut();
            ledger.begin_windowless_offhand_swap(5).unwrap();
            assert!(ledger.offhand_pending());
        }

        let held = requested(&player, Request::ReleaseItem);
        runtime.receive_server_release(1, &held);
        let reply = transaction_reply(
            Request::ReleaseItem,
            ReplyContext {
                sequence: 1,
                held,
                player_position: Some(POSITION),
                tick: 100,
                world: &world,
                physics: &mut LocalPhysicsController::default(),
                item_use: Some(&mut runtime),
                melee: None,
            },
        );
        assert_eq!(
            encoded(reply),
            encoded(
                protocol::release_item_packet(HeldItemRequest {
                    hand: protocol::ItemUseHand::Offhand,
                    selected_slot: offhand.slot,
                    selected_item: offhand.item,
                    player_position: POSITION,
                })
                .ok()
            ),
        );
        assert!(!runtime.is_using());
    }
}
