//! Replies to server transactions, with the player's own items and running use.
use super::*;
use crate::{
    melee::MeleeRuntime,
    movement::LocalPhysicsController,
    transaction_reply::{ReplyContext, RequestedItems, transaction_reply},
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
fn requested(player: &player_state::PlayerState, request: Request) -> FrozenMiningSelection {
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
                held: requested(&player, request),
                player_position: POSITION,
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
                held: selection(2, spear),
                player_position: POSITION,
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
    let mut runtime = ItemUseRuntime::default();
    let mut physics = LocalPhysicsController::default();
    let mut release = |runtime: &mut _| {
        transaction_reply(
            Request::ReleaseItem,
            ReplyContext {
                held: requested(&player, Request::ReleaseItem),
                player_position: POSITION,
                tick: 100,
                world: &world,
                physics: &mut physics,
                item_use: Some(runtime),
                melee: None,
            },
        )
    };
    assert!(release(&mut runtime).is_none());

    runtime.observe_press(true);
    runtime.step(&frame(100, true));
    assert!(runtime.is_using());
    assert_eq!(
        encoded(release(&mut runtime)),
        encoded(protocol::release_item_packet(held(2, BOW)).ok()),
    );
    assert!(!runtime.is_using());
    assert!(release(&mut runtime).is_none());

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
    assert!(release(&mut runtime).is_none());
    assert!(!runtime.is_using());
}

/// An earlier control that stopped the use leaves nothing to release.
#[test]
fn a_release_behind_a_server_stop_owes_no_reply() {
    let mut runtime = using_bow();
    let mut physics = LocalPhysicsController::default();
    physics.stop_item_use_for_game_mode();
    assert!(!runtime.release_for_server(&selection(2, BOW), &mut physics));
    assert!(!runtime.is_using());
}

/// Until a received server release takes its turn, neither local play nor later server state ends
/// the use it names.
#[test]
fn a_waiting_server_release_keeps_its_use() {
    type End = fn(&mut ItemUseRuntime);
    let ends: [(&str, End); 5] = [
        ("input hold", |runtime| runtime.cancel_for_respawn()),
        ("item change", |runtime| {
            runtime.step(&UseFrame {
                selection: Some(selection(2, MENU_ITEM)),
                air_use: None,
                ..frame(101, true)
            });
        }),
        ("item change before progress", |runtime| {
            let eat = Some(assets::facts::ItemUseAnimationFact::Eat);
            let changed = selection(2, MENU_ITEM);
            runtime
                .send_progress_tick(101, 7, Some(&changed), eat, |_| Ok::<(), ()>(()))
                .unwrap();
        }),
        ("button-up", |runtime| {
            runtime.step(&frame(101, false));
        }),
        ("server stop", |runtime| {
            runtime.adopt_server_using_item(Some(false));
            runtime.resolve_server_using_item(&frame(101, true));
        }),
    ];
    for (name, end) in ends {
        for waits in [false, true] {
            let mut runtime = using_bow();
            runtime.await_server_release(waits);
            end(&mut runtime);
            assert_eq!(runtime.is_using(), waits, "{name}, waits: {waits}");
            assert_eq!(
                runtime.release_for_server(&selection(2, BOW), &mut Default::default()),
                waits,
                "{name}, waits: {waits}"
            );
        }
    }
}

/// A death ahead of the waiting release ends the use, and a button-up ahead of it keeps its own
/// release.
#[test]
fn earlier_events_still_end_a_use_ahead_of_a_server_release() {
    let mut runtime = using_bow();
    runtime.await_server_release(true);
    runtime.retire_for_respawn();
    assert!(!runtime.is_using());

    let mut runtime = using_bow();
    runtime.observe_use_button(false);
    runtime.await_server_release(true);
    assert_eq!(kinds(&runtime.step(&frame(101, false))), ["release"]);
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
