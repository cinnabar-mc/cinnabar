use std::sync::Arc;

use protocol::{ContainerIdentity, InventoryEvent, StackRequestAction, TradeBlock, TradeEvent};

use super::ledger;

#[test]
fn saved_block_outputs_resolve_without_a_server_preview() {
    let sequential = i32::from_ne_bytes(
        assets::pinned_block_state_by_name("minecraft:red_wool")
            .unwrap()
            .to_ne_bytes(),
    );
    for (hashed, expected) in [(true, 1_885_700_022_i32), (false, sequential)] {
        let mut ledger = ledger(true);
        ledger.set_block_palette(hashed, assets::SequentialIdRemap::default());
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
fn sequential_block_outputs_use_the_session_palette_remap() {
    let pinned = assets::pinned_block_state_by_name("minecraft:red_wool").unwrap();
    let mut ledger = ledger(true);
    ledger.set_block_palette(
        false,
        assets::SequentialIdRemap::new([(pinned, 1, pinned + 100)]),
    );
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
        offers: Arc::from([offer.clone()]),
    }));
    let expected = i32::from_ne_bytes((pinned + 1).to_ne_bytes());
    assert_eq!(ledger.trade_output().unwrap().block_runtime_id, expected);

    ledger.set_block_palette(
        false,
        assets::SequentialIdRemap::from_palette((0..pinned).collect(), pinned + 1),
    );
    assert!(ledger.trade_output().is_none());
}
