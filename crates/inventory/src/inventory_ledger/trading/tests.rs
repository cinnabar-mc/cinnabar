use super::*;
use protocol::{
    ContainerIdentity, InventoryAuthority, InventoryEvent, SlotIdentity, StackRequestAction,
    StackRequestContainer, StackResponse, StackResponseStatus,
};

/// Creates original offers against a negotiated test item with server-owned input cells.
fn ledger(modern: bool) -> PlayerInventoryLedger {
    let mut ledger = PlayerInventoryLedger::default();
    ledger.begin_session(1);
    ledger.apply(&InventoryEvent::Authority(InventoryAuthority::Server));
    ledger.apply_registry(&protocol::test_support::items::component_item_registry(
        "minecraft:apple",
        6,
        64,
        0,
    ));
    ledger.apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
        container: ContainerIdentity::window(protocol::PLAYER_INVENTORY_WINDOW_ID),
        slots: vec![NetworkItemStack::empty(); usize::from(protocol::PLAYER_INVENTORY_SLOTS)]
            .into(),
        storage_item: NetworkItemStack::empty(),
    }));
    let item = |count| TradeItem {
        identifier: Arc::from("minecraft:apple"),
        metadata: 0,
        count,
        block: None,
        extra_data: Arc::from([0; 10]),
    };
    ledger.apply(&InventoryEvent::Trade(TradeEvent {
        container: ContainerIdentity::window(7),
        actor_unique_id: 90,
        title: Arc::from("Trader"),
        modern,
        tier: 0,
        offers: Arc::from([TradeOffer {
            network_id: 91,
            inputs: [Some(item(2)), Some(item(1))],
            output: item(1),
            tier: 0,
            uses: 0,
            max_uses: 2,
        }]),
    }));
    let slots = if modern {
        protocol::MODERN_TRADE_SLOTS
    } else {
        protocol::LEGACY_TRADE_SLOTS
    };
    for (index, slot) in slots.iter().enumerate() {
        ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
                slot: u16::from(*slot),
            },
            stack: NetworkItemStack {
                network_id: 6,
                stack_network_id: index as i32 + 20,
                count: 5,
                ..NetworkItemStack::empty()
            },
            storage_item: None,
        }));
    }
    ledger
}

#[test]
fn trading_opens_from_its_offers_and_uses_each_screens_named_inputs() {
    for modern in [false, true] {
        let mut ledger = ledger(modern);
        assert_eq!(ledger.window_kind(), Some(WindowKind::Trade { modern }));
        assert!(ledger.storage_inventory_desired_open());
        assert_eq!(ledger.window_actor(), Some(90));
        let request = ledger.begin_trade().unwrap();
        assert!(matches!(
            ledger.queue.back().unwrap().actions[0],
            StackRequestAction::CraftRecipe {
                recipe_network_id: 91,
                crafts: 1
            }
        ));
        let expected = if modern {
            [
                protocol_ids::ContainerName::TradeTwoIngredientOne,
                protocol_ids::ContainerName::TradeTwoIngredientTwo,
            ]
        } else {
            [
                protocol_ids::ContainerName::TradeIngredientOne,
                protocol_ids::ContainerName::TradeIngredientTwo,
            ]
        };
        let consumed: Vec<_> = ledger
            .queue
            .back()
            .unwrap()
            .actions
            .iter()
            .filter_map(|action| match action {
                StackRequestAction::Consume { amount, source } => Some((*amount, source.container)),
                _ => None,
            })
            .collect();
        assert_eq!(
            consumed,
            vec![
                (
                    2,
                    StackRequestContainer::OpenWindow {
                        name: expected[0].wire_value(),
                        dynamic_id: None
                    }
                ),
                (
                    1,
                    StackRequestContainer::OpenWindow {
                        name: expected[1].wire_value(),
                        dynamic_id: None
                    }
                )
            ]
        );
        assert_eq!(ledger.cursor_stack().unwrap().count, 1);
        let slots = if modern {
            protocol::MODERN_TRADE_SLOTS
        } else {
            protocol::LEGACY_TRADE_SLOTS
        };
        assert_eq!(ledger.view_stack(Cell::Craft(slots[0])).unwrap().count, 3);
        assert_eq!(ledger.view_stack(Cell::Craft(slots[1])).unwrap().count, 4);
        assert!(ledger.mark_transport_enqueued(0));
        ledger.apply(&InventoryEvent::Response(
            protocol::ItemStackResponseEvent {
                responses: Arc::from([StackResponse {
                    request_id: request,
                    status: StackResponseStatus::Rejected,
                    containers: Arc::from([]),
                }]),
            },
        ));
        assert!(ledger.cursor_stack().is_none());
        assert_eq!(ledger.view_stack(Cell::Craft(slots[0])).unwrap().count, 5);
    }
}

#[test]
fn repeated_trade_offers_preserve_pending_item_requests() {
    let mut ledger = ledger(true);
    let request = ledger.begin_trade().unwrap();
    let state = ledger.trading().unwrap();
    let event = TradeEvent {
        container: ContainerIdentity::window(7),
        actor_unique_id: 90,
        title: Arc::clone(&state.title),
        modern: true,
        tier: state.tier,
        offers: state
            .offers
            .iter()
            .map(|offer| offer.offer.clone())
            .collect(),
    };
    ledger.apply(&InventoryEvent::Trade(event));
    assert_eq!(ledger.pending_request_id(), Some(request));
    assert_eq!(ledger.cursor_stack().unwrap().count, 1);
}

#[test]
fn classic_trade_navigation_skips_locked_offers() {
    let mut ledger = ledger(false);
    let trade = ledger.storage.as_mut().unwrap().trade.as_mut().unwrap();
    let first = trade.offers[0].clone();
    trade.offers = [0, 1, 0]
        .into_iter()
        .enumerate()
        .map(|(index, tier)| {
            let mut offer = first.clone();
            offer.offer.network_id += index as u32;
            offer.offer.tier = tier;
            offer
        })
        .collect();

    assert!(ledger.cycle_trade(false).is_err());
    ledger.cycle_trade(true).unwrap();
    assert_eq!(ledger.trading().unwrap().selected, Some(2));
    assert!(ledger.cycle_trade(true).is_err());
    ledger.cycle_trade(false).unwrap();
    assert_eq!(ledger.trading().unwrap().selected, Some(0));
}

#[test]
fn exhausted_or_locked_trades_do_not_consume_items() {
    for locked in [false, true] {
        let mut ledger = ledger(true);
        let state = ledger.storage.as_mut().unwrap().trade.as_mut().unwrap();
        let offer = &mut Arc::make_mut(&mut state.offers)[0].offer;
        if locked {
            offer.tier = 1;
        } else {
            offer.uses = offer.max_uses;
        }
        assert!(ledger.begin_trade().is_err());
        assert!(ledger.pending_request_id().is_none());
        assert!(ledger.cursor_stack().is_none());
        assert_eq!(
            ledger
                .view_stack(Cell::Craft(protocol::MODERN_TRADE_SLOTS[0]))
                .unwrap()
                .count,
            5
        );
    }
}

#[test]
fn trade_ingredients_accept_the_auxiliary_wildcard() {
    let mut ledger = ledger(true);
    let state = ledger.storage.as_mut().unwrap().trade.as_mut().unwrap();
    for input in Arc::make_mut(&mut state.offers)[0]
        .inputs
        .iter_mut()
        .flatten()
    {
        input.metadata = u32::from(protocol::RECIPE_ANY_AUX);
    }
    assert!(ledger.trade_output().is_some());
    assert!(ledger.begin_trade().is_ok());
}

#[test]
fn shield_purchases_keep_their_tags_and_runtime_user_data() {
    for tagged in [false, true] {
        let mut ledger = ledger(true);
        let shield = assets::facts::VanillaItem::Shield.identifier();
        let mut registry =
            protocol::test_support::items::component_item_registry("minecraft:apple", 6, 64, 0);
        let shield_registry =
            protocol::test_support::items::component_item_registry(shield, 7, 1, 0);
        registry.entries = registry
            .entries
            .iter()
            .chain(shield_registry.entries.iter())
            .cloned()
            .collect();
        ledger.apply_registry(&registry);
        let data: Arc<[u8]> = if tagged {
            protocol::edit_item_extra(
                &[0; 10],
                &protocol::ItemNbtEdit {
                    custom_name: Some(Some("Trade shield".into())),
                    ..Default::default()
                },
            )
            .unwrap()
        } else {
            Arc::from([0; 10])
        };
        let state = ledger.trading().unwrap();
        let mut offers: Vec<_> = state
            .offers
            .iter()
            .map(|offer| offer.offer.clone())
            .collect();
        offers[0].output.identifier = Arc::from(shield);
        offers[0].output.extra_data = Arc::clone(&data);
        ledger.apply(&InventoryEvent::Trade(TradeEvent {
            container: ContainerIdentity::window(7),
            actor_unique_id: 90,
            title: Arc::from("Trader"),
            modern: true,
            tier: 0,
            offers: offers.into(),
        }));
        ledger.begin_trade().unwrap();
        let mut expected = data.to_vec();
        expected.extend_from_slice(&0_i64.to_le_bytes());
        assert_eq!(&*ledger.cursor_stack().unwrap().extra_data, expected);
        assert_eq!(
            ledger.cursor_stack().unwrap().nbt_digest,
            <[u8; 32]>::from(Sha256::digest(&expected))
        );
        let results = ledger
            .queue
            .back()
            .unwrap()
            .actions
            .iter()
            .find_map(|action| {
                if let StackRequestAction::CraftResultsDeprecated { results, .. } = action {
                    Some(results)
                } else {
                    None
                }
            })
            .expect("purchase declares its result");
        assert_eq!(results[0].identifier.as_ref(), shield);
        assert_eq!(&*results[0].user_data, expected);
    }
}

#[test]
fn registry_replacement_rebinds_every_trade_preview() {
    let mut ledger = ledger(true);
    ledger.apply_registry(&protocol::test_support::items::component_item_registry(
        "minecraft:apple",
        7,
        64,
        0,
    ));
    let trade = &ledger.trading().unwrap().offers[0];
    assert_eq!(trade.output.as_ref().unwrap().network_id, 7);
    assert!(
        trade
            .inputs
            .iter()
            .flatten()
            .all(|input| input.network_id == 7)
    );
}

#[test]
fn one_ingredient_can_be_paid_from_either_or_both_inputs() {
    for modern in [false, true] {
        for counts in [[0, 5], [1, 1], [5, 0], [5, 5]] {
            let mut ledger = ledger(modern);
            let trade = ledger.storage.as_mut().unwrap().trade.as_mut().unwrap();
            let offer = &mut Arc::make_mut(&mut trade.offers)[0];
            offer.offer.inputs[1] = None;
            offer.inputs[1] = None;
            let slots = if modern {
                protocol::MODERN_TRADE_SLOTS
            } else {
                protocol::LEGACY_TRADE_SLOTS
            };
            for (index, slot) in slots.iter().enumerate() {
                let stack = NetworkItemStack {
                    network_id: 6,
                    stack_network_id: index as i32 + 20,
                    count: counts[index],
                    ..NetworkItemStack::empty()
                };
                ledger
                    .confirmed
                    .set(Cell::Craft(*slot), super::super::cells::Held::new(&stack));
            }
            assert_eq!(
                [ledger.trade_input_valid(0), ledger.trade_input_valid(1)],
                counts.map(|count| count != 0)
            );
            assert!(!ledger.trade_input_valid(2));
            assert!(ledger.begin_trade().is_ok());
            assert_eq!(ledger.cursor_stack().unwrap().count, 1);
        }
    }
}

#[test]
fn block_item_purchases_preserve_the_authoritative_result_identity() {
    let mut ledger = ledger(true);
    let mut offer = ledger.trading().unwrap().offers[0].offer.clone();
    offer.output.block = Some(TradeBlock {
        name: Arc::from("test:unknown"),
        canonical_state: None,
        network_hash: None,
    });
    ledger.apply(&InventoryEvent::Trade(TradeEvent {
        container: ContainerIdentity::window(7),
        actor_unique_id: 90,
        title: Arc::from("Trader"),
        modern: true,
        tier: 0,
        offers: Arc::from([offer]),
    }));
    assert!(ledger.trade_output().is_none());
    let result = NetworkItemStack {
        network_id: 6,
        count: 1,
        block_runtime_id: 123,
        extra_data: Arc::from([0; 10]),
        ..NetworkItemStack::empty()
    };
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: u16::from(protocol::CREATED_OUTPUT_SLOT),
        },
        stack: result.clone(),
        storage_item: None,
    }));
    assert_eq!(ledger.trade_output().unwrap().block_runtime_id, 123);
    ledger.begin_trade().unwrap();
    assert!(PlayerInventoryLedger::same_item(
        ledger.cursor_stack().unwrap(),
        &result
    ));
}

#[test]
fn saved_block_outputs_resolve_without_a_server_preview() {
    let sequential = i32::from_ne_bytes(
        assets::pinned_block_state_by_name("minecraft:red_wool")
            .unwrap()
            .to_ne_bytes(),
    );
    for (hashed, expected) in [(true, 1_885_700_022_i32), (false, sequential)] {
        let mut ledger = ledger(true);
        ledger.set_block_network_ids_are_hashes(hashed);
        let mut offer = ledger.trading().unwrap().offers[0].offer.clone();
        offer.output.block = Some(TradeBlock {
            name: Arc::from("minecraft:red_wool"),
            canonical_state: Some(Arc::from("{}")),
            network_hash: Some(1_885_700_022),
        });
        ledger.apply(&InventoryEvent::Trade(TradeEvent {
            container: ContainerIdentity::window(7),
            actor_unique_id: 90,
            title: Arc::from("Blocks"),
            modern: true,
            tier: 0,
            offers: Arc::from([offer]),
        }));
        let output = ledger.trade_output().expect("resolved block output");
        assert_eq!(output.block_runtime_id, expected);
        assert!(ledger.trade_input_valid(0));
        ledger.begin_trade().unwrap();
        assert_eq!(ledger.cursor_stack().unwrap().block_runtime_id, expected);
        let results = ledger
            .queue
            .back()
            .unwrap()
            .actions
            .iter()
            .find_map(|action| match action {
                StackRequestAction::CraftResultsDeprecated { results, .. } => Some(results),
                _ => None,
            })
            .expect("purchase declares its result");
        assert_eq!(
            results[0].block_runtime_id,
            u32::from_ne_bytes(expected.to_ne_bytes())
        );
    }
}

#[test]
fn purchases_reserve_stock_until_rejected_and_commit_it_when_accepted() {
    let mut ledger = ledger(true);
    let state = ledger.storage.as_mut().unwrap().trade.as_mut().unwrap();
    Arc::make_mut(&mut state.offers)[0].offer.uses = 1;
    let rejected = ledger.begin_trade().unwrap();
    assert!(ledger.trade_output().is_none());
    assert!(ledger.mark_transport_enqueued(10));
    ledger.apply(&InventoryEvent::Response(
        protocol::ItemStackResponseEvent {
            responses: Arc::from([StackResponse {
                request_id: rejected,
                status: StackResponseStatus::Rejected,
                containers: Arc::from([]),
            }]),
        },
    ));
    assert!(ledger.trade_output().is_some());
    let accepted = ledger.begin_trade().unwrap();
    assert!(ledger.mark_transport_enqueued(20));
    let response = InventoryEvent::Response(protocol::ItemStackResponseEvent {
        responses: Arc::from([StackResponse {
            request_id: accepted,
            status: StackResponseStatus::Accepted,
            containers: Arc::from([]),
        }]),
    });
    ledger.apply(&response);
    ledger.apply(&response);
    assert_eq!(ledger.trading().unwrap().offers[0].offer.uses, 2);
    assert!(ledger.trade_output().is_none());
}

#[test]
fn refreshed_stock_is_not_changed_again_by_an_older_purchase_response() {
    for status in [StackResponseStatus::Accepted, StackResponseStatus::Rejected] {
        let mut ledger = ledger(true);
        let id = ledger.begin_trade().unwrap();
        assert!(ledger.mark_transport_enqueued(10));
        let state = ledger.trading().unwrap();
        let mut offers: Vec<_> = state
            .offers
            .iter()
            .map(|offer| offer.offer.clone())
            .collect();
        offers[0].uses = 1;
        ledger.apply(&InventoryEvent::Trade(TradeEvent {
            container: ContainerIdentity::window(7),
            actor_unique_id: 90,
            title: Arc::from("Trader"),
            modern: true,
            tier: 0,
            offers: offers.into(),
        }));
        ledger.apply(&InventoryEvent::Response(
            protocol::ItemStackResponseEvent {
                responses: Arc::from([StackResponse {
                    request_id: id,
                    status,
                    containers: Arc::from([]),
                }]),
            },
        ));
        assert_eq!(ledger.trading().unwrap().offers[0].offer.uses, 1);
        assert!(ledger.trade_offer_available(0));
    }
}

#[test]
fn unsent_purchase_stock_rolls_back_after_a_same_window_refresh() {
    for refresh in [false, true] {
        let mut ledger = ledger(true);
        Arc::make_mut(
            &mut ledger
                .storage
                .as_mut()
                .unwrap()
                .trade
                .as_mut()
                .unwrap()
                .offers,
        )[0]
        .offer
        .max_uses = 1;
        let id = ledger.begin_trade().unwrap();
        if refresh {
            let state = ledger.trading().unwrap();
            let mut offers: Vec<_> = state
                .offers
                .iter()
                .map(|offer| offer.offer.clone())
                .collect();
            offers[0].uses = 0;
            ledger.apply(&InventoryEvent::Trade(TradeEvent {
                container: ContainerIdentity::window(7),
                actor_unique_id: 90,
                title: Arc::from("Trader"),
                modern: true,
                tier: 0,
                offers: offers.into(),
            }));
        }
        assert!(!ledger.trade_offer_available(0));
        ledger.abandon_requests(|request| request.request_id == id);
        assert!(ledger.trade_offer_available(0));
        assert_eq!(ledger.trading().unwrap().offers[0].offer.uses, 0);
    }
}

/// Refreshes the fixture's stock without replacing its window or offer identities.
fn refresh_stock(ledger: &mut PlayerInventoryLedger, uses: i32) {
    let window = ledger.storage.as_ref().unwrap();
    let state = window.trade.as_ref().unwrap();
    let mut offers: Vec<_> = state
        .offers
        .iter()
        .map(|offer| offer.offer.clone())
        .collect();
    offers[0].uses = uses;
    let event = TradeEvent {
        container: ContainerIdentity::window(window.window_id),
        actor_unique_id: window.actor_unique_id,
        title: Arc::clone(&state.title),
        modern: window.kind == WindowKind::Trade { modern: true },
        tier: state.tier,
        offers: offers.into(),
    };
    ledger.apply(&InventoryEvent::Trade(event));
}

/// Delivers one original response for the current fixture request.
fn answer(ledger: &mut PlayerInventoryLedger, id: i32, status: StackResponseStatus) {
    ledger.apply(&InventoryEvent::Response(
        protocol::ItemStackResponseEvent {
            responses: Arc::from([StackResponse {
                request_id: id,
                status,
                containers: Arc::from([]),
            }]),
        },
    ));
}

#[test]
fn an_unchanged_refresh_keeps_an_admitted_purchase_reserved() {
    for status in [StackResponseStatus::Accepted, StackResponseStatus::Rejected] {
        let mut ledger = ledger(true);
        Arc::make_mut(
            &mut ledger
                .storage
                .as_mut()
                .unwrap()
                .trade
                .as_mut()
                .unwrap()
                .offers,
        )[0]
        .offer
        .max_uses = 1;
        let id = ledger.begin_trade().unwrap();
        assert!(ledger.mark_transport_enqueued(10));
        refresh_stock(&mut ledger, 0);
        assert!(!ledger.trade_offer_available(0));
        answer(&mut ledger, id, status);
        assert_eq!(
            ledger.trade_offer_available(0),
            status == StackResponseStatus::Rejected
        );
    }
}

#[test]
fn refreshed_stock_counts_out_of_order_purchase_results_once() {
    for rejection_first in [false, true] {
        let mut ledger = ledger(true);
        let first = ledger.begin_trade().unwrap();
        assert!(ledger.mark_transport_enqueued(10));
        ledger.begin_click(0).unwrap();
        assert!(ledger.mark_transport_enqueued(20));
        let second = ledger.begin_trade().unwrap();
        assert!(ledger.mark_transport_enqueued(30));
        refresh_stock(&mut ledger, 1);
        if rejection_first {
            answer(&mut ledger, first, StackResponseStatus::Rejected);
        }
        answer(&mut ledger, second, StackResponseStatus::Accepted);
        if !rejection_first {
            answer(&mut ledger, first, StackResponseStatus::Rejected);
        }
        assert_eq!(ledger.trading().unwrap().offers[0].offer.uses, 1);
        assert!(ledger.trade_offer_available(0));
    }
}

#[test]
fn stock_observations_do_not_credit_later_purchases() {
    let mut ledger = ledger(true);
    let first = ledger.begin_trade().unwrap();
    assert!(ledger.mark_transport_enqueued(10));
    refresh_stock(&mut ledger, 1);
    answer(&mut ledger, first, StackResponseStatus::Rejected);
    let second = ledger.begin_trade().unwrap();
    assert!(ledger.mark_transport_enqueued(20));
    assert!(!ledger.trade_offer_available(0));
    answer(&mut ledger, second, StackResponseStatus::Accepted);
    assert_eq!(ledger.trading().unwrap().offers[0].offer.uses, 2);
    assert!(!ledger.trade_offer_available(0));
}

#[test]
fn closing_trade_refresh_does_not_reopen_or_retire_its_purchase() {
    let mut ledger = ledger(true);
    let request = ledger.begin_trade().unwrap();
    assert!(ledger.mark_transport_enqueued(0));
    ledger.request_storage_close();
    let generation = ledger.storage.as_ref().unwrap().generation;
    refresh_stock(&mut ledger, 0);
    assert!(!ledger.storage_inventory_desired_open());
    assert_eq!(ledger.storage.as_ref().unwrap().generation, generation);
    assert_eq!(ledger.pending_request_id(), Some(request));
    answer(&mut ledger, request, StackResponseStatus::Accepted);
    assert_ne!(ledger.pending_request_id(), Some(request));
}

#[test]
fn refreshing_the_selected_recipe_clears_its_old_authoritative_preview() {
    for replace_identity in [false, true] {
        let mut ledger = ledger(true);
        ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
                slot: u16::from(protocol::CREATED_OUTPUT_SLOT),
            },
            stack: NetworkItemStack {
                network_id: 6,
                count: 1,
                ..NetworkItemStack::empty()
            },
            storage_item: None,
        }));
        assert!(ledger.created_output_stack().is_some());
        let trade = ledger.trading().unwrap();
        let mut offer = trade.offers[0].offer.clone();
        if replace_identity {
            offer.network_id += 1;
        } else {
            offer.output.count += 1;
        }
        ledger.apply(&InventoryEvent::Trade(TradeEvent {
            container: ContainerIdentity::window(7),
            actor_unique_id: 90,
            title: Arc::clone(&trade.title),
            modern: true,
            tier: 0,
            offers: Arc::from([offer]),
        }));
        assert!(ledger.created_output_stack().is_none());
    }
}

/// Two-ingredient offers accept their ingredients in either input cell.
#[test]
fn two_ingredient_trades_accept_swapped_inputs() {
    for modern in [false, true] {
        let mut ledger = ledger(modern);
        let slots = if modern {
            protocol::MODERN_TRADE_SLOTS
        } else {
            protocol::LEGACY_TRADE_SLOTS
        };
        let item = |metadata, count| TradeItem {
            identifier: Arc::from("minecraft:apple"),
            metadata,
            count,
            block: None,
            extra_data: Arc::from([0; 10]),
        };
        ledger.apply(&InventoryEvent::Trade(TradeEvent {
            container: ContainerIdentity::window(7),
            actor_unique_id: 90,
            title: Arc::from("Trader"),
            modern,
            tier: 0,
            offers: Arc::from([TradeOffer {
                network_id: 92,
                inputs: [Some(item(0, 2)), Some(item(1, 1))],
                output: item(0, 1),
                tier: 0,
                uses: 0,
                max_uses: 2,
            }]),
        }));
        // The second ingredient sits in the first cell and vice versa.
        for (slot, metadata, id) in [(slots[0], 1, 30), (slots[1], 0, 31)] {
            ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
                identity: SlotIdentity {
                    container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
                    slot: u16::from(slot),
                },
                stack: NetworkItemStack {
                    network_id: 6,
                    metadata,
                    stack_network_id: id,
                    count: 5,
                    ..NetworkItemStack::empty()
                },
                storage_item: None,
            }));
        }
        ledger.select_trade(0).unwrap();
        ledger.begin_trade().unwrap();
        let consumed: Vec<(i32, u8)> = ledger
            .queue
            .back()
            .unwrap()
            .actions
            .iter()
            .filter_map(|action| match action {
                StackRequestAction::Consume { amount, source } => {
                    Some((source.stack_network_id, *amount))
                }
                _ => None,
            })
            .collect();
        assert_eq!(consumed, [(30, 1), (31, 2)], "modern: {modern}");
    }
}

/// A plain apple stack whose metadata tells the fixture's ingredients apart.
fn apple(metadata: u32, count: u16, id: i32) -> NetworkItemStack {
    NetworkItemStack {
        network_id: 6,
        metadata,
        stack_network_id: id,
        count,
        ..NetworkItemStack::empty()
    }
}

/// `stack` with the given item user data.
fn with_extra(stack: NetworkItemStack, extra: impl Into<Arc<[u8]>>) -> NetworkItemStack {
    let extra_data = extra.into();
    NetworkItemStack {
        nbt_digest: Sha256::digest(&extra_data).into(),
        extra_data,
        ..stack
    }
}

/// `stack` renamed as an anvil would.
fn named(stack: NetworkItemStack) -> NetworkItemStack {
    let edit = protocol::ItemNbtEdit {
        custom_name: Some(Some("Kept".into())),
        ..Default::default()
    };
    with_extra(stack, protocol::edit_item_extra(&[0; 10], &edit).unwrap())
}

/// `stack` locked to its slot (1) or to the inventory (2).
fn locked(stack: NetworkItemStack, mode: u8) -> NetworkItemStack {
    let name = b"minecraft:item_lock";
    let mut extra = vec![255, 255, 1, 10, 0, 0, 1];
    extra.extend_from_slice(&(name.len() as u16).to_le_bytes());
    extra.extend_from_slice(name);
    extra.extend_from_slice(&[mode, 0]);
    extra.extend_from_slice(&[0; 8]);
    assert_eq!(protocol::item_extra_lock(&extra), Some(mode));
    with_extra(stack, extra)
}

/// A modern trader whose one offer wants `wanted` as `(metadata, count)`, with `held` in its
/// inputs and `stacks` in the player's slots.
fn stocked(
    wanted: [Option<(u32, u16)>; 2],
    held: [Option<NetworkItemStack>; 2],
    stacks: &[(u8, NetworkItemStack)],
) -> PlayerInventoryLedger {
    let mut ledger = ledger(true);
    let mut offer = ledger.trading().unwrap().offers[0].offer.clone();
    let item = offer.output.clone();
    offer.inputs = wanted.map(|input| {
        input.map(|(metadata, count)| TradeItem {
            metadata,
            count,
            ..item.clone()
        })
    });
    ledger.apply(&InventoryEvent::Trade(TradeEvent {
        container: ContainerIdentity::window(7),
        actor_unique_id: 90,
        title: Arc::from("Trader"),
        modern: true,
        tier: 0,
        offers: Arc::from([offer]),
    }));
    let inputs = protocol::MODERN_TRADE_SLOTS
        .into_iter()
        .zip(held)
        .map(|(slot, stack)| (protocol::UI_INVENTORY_WINDOW_ID, slot, stack));
    let player = stacks.iter().map(|(slot, stack)| {
        (
            protocol::PLAYER_INVENTORY_WINDOW_ID,
            *slot,
            Some(stack.clone()),
        )
    });
    for (window, slot, stack) in inputs.chain(player) {
        ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity::window(window),
                slot: u16::from(slot),
            },
            stack: stack.unwrap_or_else(NetworkItemStack::empty),
            storage_item: None,
        }));
    }
    ledger
}

/// A player cell as the trade screen's requests name it.
fn player_slot(slot: u8, id: i32) -> protocol::StackRequestSlot {
    protocol::StackRequestSlot {
        container: StackRequestContainer::CombinedInventory,
        slot: u16::from(slot),
        stack_network_id: id,
    }
}

/// One of the modern screen's two input cells.
fn input_slot(index: usize, id: i32) -> protocol::StackRequestSlot {
    let slot = protocol::MODERN_TRADE_SLOTS[index];
    protocol::StackRequestSlot {
        container: protocol::ui_slot_request_container(slot).unwrap(),
        slot: u16::from(slot),
        stack_network_id: id,
    }
}

fn place(
    amount: u8,
    source: protocol::StackRequestSlot,
    destination: protocol::StackRequestSlot,
) -> StackRequestAction {
    StackRequestAction::Place {
        amount,
        source,
        destination,
    }
}

/// Clicks the only offer, then returns the queued request ids and their single actions after
/// checking that one packet carries them all.
fn click_offer(ledger: &mut PlayerInventoryLedger) -> (Vec<i32>, Vec<StackRequestAction>) {
    ledger.select_trade_row(0, 0).unwrap();
    let requests: Vec<_> = ledger
        .queue
        .iter()
        .map(|request| {
            assert_eq!(request.actions.len(), 1, "one request per transfer");
            (request.request_id, request.actions[0].clone())
        })
        .collect();
    let batched = ledger
        .pending_batch()
        .unwrap()
        .map_or(0, |(_, count)| count);
    assert_eq!(batched, requests.len());
    requests.into_iter().unzip()
}

fn input_counts(ledger: &PlayerInventoryLedger) -> [u16; 2] {
    protocol::MODERN_TRADE_SLOTS.map(|slot| {
        ledger
            .view_stack(Cell::Craft(slot))
            .map_or(0, |stack| stack.count)
    })
}

#[test]
fn clicking_a_trade_fills_its_inputs_with_whole_stacks_in_slot_order() {
    let mut ledger = stocked(
        [Some((0, 2)), Some((1, 1))],
        [None, None],
        &[
            (0, apple(2, 9, 100)),
            (1, apple(1, 3, 101)),
            (10, apple(0, 40, 102)),
            (20, apple(0, 30, 103)),
            (30, apple(0, 5, 104)),
        ],
    );
    let (ids, actions) = click_offer(&mut ledger);
    assert_eq!(
        actions,
        [
            place(3, player_slot(1, 101), input_slot(1, 0)),
            place(40, player_slot(10, 102), input_slot(0, 0)),
            place(24, player_slot(20, 103), input_slot(0, ids[1])),
        ]
    );
    assert_eq!(input_counts(&ledger), [64, 3]);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 9);
    assert_eq!(ledger.displayed_stack(20).unwrap().count, 6);
    assert_eq!(ledger.displayed_stack(30).unwrap().count, 5);
    assert!(ledger.begin_trade().is_ok(), "the filled inputs pay");
}

#[test]
fn a_trade_click_fills_even_when_the_player_cannot_afford_it() {
    let mut ledger = stocked(
        [Some((0, 10)), None],
        [None, None],
        &[(4, apple(0, 3, 100))],
    );
    let (_, actions) = click_offer(&mut ledger);
    assert_eq!(actions, [place(3, player_slot(4, 100), input_slot(0, 0))]);
    assert!(ledger.trade_output().is_none());
}

#[test]
fn a_trade_click_accepts_any_metadata_for_a_wildcard_ingredient() {
    let any = u32::from(protocol::RECIPE_ANY_AUX);
    let mut ledger = stocked(
        [Some((any, 2)), None],
        [None, None],
        &[(4, apple(3, 7, 100))],
    );
    let (_, actions) = click_offer(&mut ledger);
    assert_eq!(actions, [place(7, player_slot(4, 100), input_slot(0, 0))]);
}

#[test]
fn an_exhausted_trade_still_fills_its_inputs() {
    let mut ledger = stocked([Some((0, 2)), None], [None, None], &[(4, apple(0, 7, 100))]);
    let state = ledger.storage.as_mut().unwrap().trade.as_mut().unwrap();
    let offer = &mut Arc::make_mut(&mut state.offers)[0].offer;
    offer.uses = offer.max_uses;
    click_offer(&mut ledger);
    assert_eq!(input_counts(&ledger), [7, 0]);
    assert!(ledger.begin_trade().is_err());
}

/// An input that already matches is returned too, so the refill starts from the whole stack.
#[test]
fn a_trade_click_returns_matching_inputs_before_filling() {
    let mut ledger = stocked(
        [Some((0, 2)), None],
        [Some(apple(0, 5, 20)), None],
        &[(4, apple(0, 7, 100))],
    );
    let (ids, actions) = click_offer(&mut ledger);
    assert_eq!(
        actions,
        [
            place(5, input_slot(0, 20), player_slot(4, 100)),
            place(12, player_slot(4, ids[0]), input_slot(0, ids[0])),
        ]
    );
    assert_eq!(input_counts(&ledger), [12, 0]);
}

/// Both inputs leave first, into partial stacks before empty cells.
#[test]
fn a_trade_click_returns_the_old_inputs_before_filling() {
    let mut ledger = stocked(
        [Some((1, 1)), None],
        [Some(apple(0, 5, 20)), Some(apple(0, 62, 21))],
        &[(3, apple(0, 60, 100)), (4, apple(1, 2, 101))],
    );
    let (ids, actions) = click_offer(&mut ledger);
    assert_eq!(
        actions,
        [
            place(4, input_slot(0, 20), player_slot(3, 100)),
            place(1, input_slot(0, ids[0]), player_slot(0, 0)),
            place(62, input_slot(1, 21), player_slot(0, ids[1])),
            place(2, player_slot(4, 101), input_slot(0, ids[1])),
        ]
    );
    assert_eq!(input_counts(&ledger), [2, 0]);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 63);
    assert_eq!(ledger.displayed_stack(3).unwrap().count, 64);
}

#[test]
fn a_trade_click_drops_old_inputs_a_full_inventory_cannot_take() {
    let full: Vec<_> = (0..protocol::PLAYER_INVENTORY_SLOTS)
        .map(|slot| (slot, apple(2, 64, 100 + i32::from(slot))))
        .collect();
    let mut ledger = stocked([Some((1, 1)), None], [Some(apple(0, 5, 20)), None], &full);
    let (_, actions) = click_offer(&mut ledger);
    assert_eq!(
        actions,
        [StackRequestAction::Drop {
            amount: 5,
            source: input_slot(0, 20),
            randomly: false,
        }]
    );
    assert_eq!(input_counts(&ledger), [0, 0]);
}

/// A remainder the first input had no room for reaches the second only on the later pass.
#[test]
fn one_ingredient_wanted_twice_overflows_into_the_second_input() {
    let mut ledger = stocked(
        [Some((0, 2)), Some((0, 1))],
        [None, None],
        &[(0, apple(0, 40, 100)), (1, apple(0, 40, 101))],
    );
    let (ids, actions) = click_offer(&mut ledger);
    assert_eq!(
        actions,
        [
            place(40, player_slot(0, 100), input_slot(0, 0)),
            place(24, player_slot(1, 101), input_slot(0, ids[0])),
            place(16, player_slot(1, ids[1]), input_slot(1, 0)),
        ]
    );
    assert_eq!(input_counts(&ledger), [64, 16]);
}

/// Renamed stacks are spent last, and cannot merge, so one swaps with an unfilled input.
#[test]
fn renamed_stacks_fill_only_after_plain_ones() {
    let wanted = [Some((0, 2)), None];
    let mut ledger = stocked(
        wanted,
        [None, None],
        &[(0, named(apple(0, 10, 100))), (9, apple(0, 64, 101))],
    );
    let (_, actions) = click_offer(&mut ledger);
    assert_eq!(actions, [place(64, player_slot(9, 101), input_slot(0, 0))]);

    let mut ledger = stocked(wanted, [None, None], &[(0, named(apple(0, 10, 100)))]);
    let (_, actions) = click_offer(&mut ledger);
    assert_eq!(actions, [place(10, player_slot(0, 100), input_slot(0, 0))]);

    let mut ledger = stocked(
        wanted,
        [None, None],
        &[(0, named(apple(0, 10, 100))), (9, apple(0, 20, 101))],
    );
    let (ids, actions) = click_offer(&mut ledger);
    assert_eq!(
        actions,
        [
            place(20, player_slot(9, 101), input_slot(0, 0)),
            StackRequestAction::Swap {
                source: player_slot(0, 100),
                destination: input_slot(0, ids[0]),
            },
        ]
    );
    assert_eq!(input_counts(&ledger), [10, 0]);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 20);
}

#[test]
fn locked_stacks_stay_while_later_ones_fill() {
    for mode in [1, 2] {
        let mut ledger = stocked(
            [Some((0, 2)), None],
            [None, None],
            &[(0, locked(apple(0, 9, 100), mode)), (1, apple(0, 5, 101))],
        );
        let (_, actions) = click_offer(&mut ledger);
        assert_eq!(actions, [place(5, player_slot(1, 101), input_slot(0, 0))]);
        assert_eq!(ledger.displayed_stack(0).unwrap().count, 9);
    }
}

/// An over-sized server stack must not queue a move or drop the encoder refuses.
#[test]
fn oversized_stacks_move_and_drop_in_encodable_amounts() {
    let full: Vec<_> = (0..protocol::PLAYER_INVENTORY_SLOTS)
        .map(|slot| (slot, apple(2, 64, 100 + i32::from(slot))))
        .collect();
    let mut ledger = stocked([Some((1, 1)), None], [Some(apple(0, 99, 20)), None], &full);
    let (_, actions) = click_offer(&mut ledger);
    let amounts: Vec<_> = actions
        .iter()
        .map(|action| match action {
            StackRequestAction::Drop { amount, .. } => *amount,
            other => panic!("expected a drop, got {other:?}"),
        })
        .collect();
    assert_eq!(amounts, [64, 35]);

    let mut ledger = stocked(
        [Some((0, 1)), None],
        [None, None],
        &[(0, apple(0, 99, 100))],
    );
    click_offer(&mut ledger);
    assert_eq!(input_counts(&ledger), [64, 0]);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 35);
}

#[test]
fn trade_clicks_that_may_not_fill_move_nothing() {
    // The classic screen pays by hand.
    let mut classic = ledger(false);
    classic.select_trade_row(0, 0).unwrap();
    assert!(classic.pending_request_id().is_none());

    let mut unknown = stocked(
        [Some((0, 2)), None],
        [Some(apple(1, 5, 20)), None],
        &[(0, apple(0, 9, 100))],
    );
    unknown.known[7] = false;
    assert_eq!(
        unknown.select_trade_row(0, 0),
        Err(InventoryGestureError::ResyncRequired)
    );
    assert!(unknown.pending_request_id().is_none());
    assert_eq!(unknown.trading().unwrap().selected, Some(0));

    let mut locked = stocked([Some((0, 2)), None], [None, None], &[(0, apple(0, 9, 100))]);
    let state = locked.storage.as_mut().unwrap().trade.as_mut().unwrap();
    Arc::make_mut(&mut state.offers)[0].offer.tier = 1;
    assert!(locked.select_trade_row(0, 0).is_err());
    assert!(locked.pending_request_id().is_none());
}
