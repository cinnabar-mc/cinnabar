//! Replies to server transactions, with the player's own items and running use.
use super::*;
use crate::transaction_reply::transaction_reply;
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
    let player = player();
    let direction = [0.5, 0.0, -1.0];
    for (slot, network_id) in [(2, BOW), (5, MENU_ITEM)] {
        assert_eq!(
            encoded(transaction_reply(
                &player,
                None,
                Request::UseItem { slot },
                POSITION
            )),
            encoded(protocol::click_air_packet(held(slot, network_id), None).ok()),
        );
        assert_eq!(
            encoded(transaction_reply(
                &player,
                None,
                Request::UseItemAsAttack { slot, direction },
                POSITION
            )),
            encoded(
                protocol::use_item_as_attack_packet(held(slot, network_id), direction, false).ok()
            ),
        );
    }
}

#[test]
fn a_server_release_answers_once_and_only_for_a_running_use() {
    let player = player();
    let mut runtime = ItemUseRuntime::default();
    let release =
        |runtime: &mut _| transaction_reply(&player, Some(runtime), Request::ReleaseItem, POSITION);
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
