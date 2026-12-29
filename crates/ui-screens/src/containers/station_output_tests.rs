use std::{collections::HashMap, sync::Arc};

use protocol::NetworkItemStack;

use super::{Cell, station_cell};
use crate::container_source::{ContainerFrame, StationOutput};

/// A player with an open window of `window_type` and no server-stated output.
fn player(window_type: i8) -> player_state::PlayerState {
    let mut player = player_state::PlayerState::new(1);
    player
        .inventory
        .publish_inventory_authority(protocol::InventoryAuthority::Server);
    player
        .inventory
        .ledger_mut()
        .apply(&protocol::InventoryEvent::Open(
            protocol::ContainerOpenEvent {
                container: protocol::ContainerIdentity::window(5),
                window_type,
                position: [0, 64, 0],
                runtime_entity_id: -1,
            },
        ));
    player
}

/// Has the server state `stack` as the open station's output.
fn state_output(station: &mut player_state::PlayerState, stack: NetworkItemStack) {
    station
        .inventory
        .ledger_mut()
        .apply(&protocol::InventoryEvent::Slot(
            protocol::InventorySlotEvent {
                identity: protocol::SlotIdentity {
                    container: protocol::ContainerIdentity::window(
                        protocol::UI_INVENTORY_WINDOW_ID,
                    ),
                    slot: u16::from(protocol::CREATED_OUTPUT_SLOT),
                },
                stack,
                storage_item: None,
            },
        ));
}

/// Supplies a frame with a resolved station result and no other item artwork.
fn with_output_frame(check: impl FnOnce(ContainerFrame<'_>)) {
    let names = HashMap::new();
    let (icons36, durability36, durability9) = ([None; 36], [None; 36], [None; 9]);
    let (icons54, durability54) = ([None; 54], [None; 54]);
    let (icons4, durability4) = ([None; 4], [None; 4]);
    let entries: Arc<[Option<ui::IconRef>]> = Arc::from([]);
    let predicted = StationOutput {
        icon: Some(ui::IconRef {
            color_mask: None,
            page: 7,
            uv: [0, 0, 16, 16],
            glint: true,
        }),
        durability: Some(0.5),
        default_name: None,
        stack: NetworkItemStack {
            network_id: 7,
            count: 1,
            ..NetworkItemStack::empty()
        },
    };
    let frame = ContainerFrame {
        item_names: &names,
        inventory_icons: &icons36,
        player_durability: &durability36,
        hotbar_durability: &durability9,
        storage_icons: &icons54,
        storage_durability: &durability54,
        ui_icons: &[],
        ui_durability: &[],
        crafting: &crate::inventory_capture::CraftingFrame::default(),
        armor_icons: &icons4,
        armor_durability: &durability4,
        offhand_icon: None,
        offhand_durability: None,
        cursor_icon: None,
        cursor_durability: None,
        recipe_icons: &[],
        recipe_output: Some(&predicted),
        book_entries: &[],
        furnace_entries: &entries,
    };
    check(frame);
}

#[test]
fn anvil_and_grindstone_output_cells_show_the_predicted_result() {
    with_output_frame(|frame| {
        for window_type in [
            protocol::WINDOW_TYPE_ANVIL,
            protocol::WINDOW_TYPE_GRINDSTONE,
        ] {
            let station = player(window_type);
            let (stack, _, durability) = station_cell(&station, &frame, Cell::Output);
            assert_eq!(stack.map(|stack| stack.network_id), Some(7));
            assert_eq!(durability, Some(0.5));
        }
        let loom = player(protocol::WINDOW_TYPE_LOOM);
        let (stack, _, _) = station_cell(&loom, &frame, Cell::Output);
        assert!(stack.is_none(), "other screens keep their own output path");
    });
}

/// The published result already carries the box's name over a stack the server states.
#[test]
fn cartography_result_cell_shows_the_published_result_over_a_stated_stack() {
    with_output_frame(|frame| {
        let mut station = player(protocol::WINDOW_TYPE_CARTOGRAPHY);
        let stated = NetworkItemStack {
            network_id: 8,
            count: 1,
            ..NetworkItemStack::empty()
        };
        state_output(&mut station, stated);
        let (stack, icon, durability) = station_cell(&station, &frame, Cell::Output);
        assert_eq!(stack.map(|stack| stack.network_id), Some(7));
        assert_eq!(icon, frame.recipe_output.and_then(|output| output.icon));
        assert_eq!(durability, Some(0.5));
    });
}

#[test]
fn smithing_result_cell_shows_prediction_until_the_server_states_an_output() {
    with_output_frame(|frame| {
        let mut station = player(protocol::WINDOW_TYPE_SMITHING_TABLE);
        let mut output = frame.recipe_output.unwrap().clone();
        let trim = render_api::ItemTrim {
            material: "gold".into(),
            pattern: "sentry".into(),
        };
        output.stack.extra_data = protocol::apply_item_trim(&[], &trim).unwrap();
        let frame = ContainerFrame {
            recipe_output: Some(&output),
            ..frame
        };
        let (stack, icon, durability) = station_cell(&station, &frame, Cell::Output);
        assert_eq!(stack, Some(&output.stack));
        assert_eq!(
            stack.and_then(|stack| protocol::item_trim(&stack.extra_data)),
            Some(trim)
        );
        assert_eq!(icon, output.icon);
        assert_eq!(durability, output.durability);

        let server = NetworkItemStack {
            network_id: 8,
            count: 2,
            ..NetworkItemStack::empty()
        };
        state_output(&mut station, server.clone());
        let server_icon = output.icon.map(|icon| icon.with_glint(false));
        let index = usize::from(protocol::CREATED_OUTPUT_SLOT);
        let mut icons = [None; protocol::CREATED_OUTPUT_SLOT as usize + 1];
        let mut durabilities = [None; protocol::CREATED_OUTPUT_SLOT as usize + 1];
        icons[index] = server_icon;
        durabilities[index] = Some(0.75);
        let frame = ContainerFrame {
            ui_icons: &icons,
            ui_durability: &durabilities,
            ..frame
        };
        let (stack, icon, durability) = station_cell(&station, &frame, Cell::Output);
        assert_eq!(stack, Some(&server));
        assert_eq!(icon, server_icon);
        assert_eq!(durability, Some(0.75));
    });
}

#[test]
fn trading_result_cells_ignore_a_stale_server_preview() {
    with_output_frame(|mut frame| {
        for modern in [false, true] {
            let mut trader = player_state::PlayerState::new(1);
            trader
                .inventory
                .publish_inventory_authority(protocol::InventoryAuthority::Server);
            let ledger = trader.inventory.ledger_mut();
            ledger.apply(&protocol::InventoryEvent::Trade(protocol::TradeEvent {
                container: protocol::ContainerIdentity::window(7),
                actor_unique_id: 90,
                title: Arc::from("Trader"),
                modern,
                tier: 0,
                offers: Arc::from([]),
            }));
            ledger.apply(&protocol::InventoryEvent::Slot(
                protocol::InventorySlotEvent {
                    identity: protocol::SlotIdentity {
                        container: protocol::ContainerIdentity::window(
                            protocol::UI_INVENTORY_WINDOW_ID,
                        ),
                        slot: u16::from(protocol::CREATED_OUTPUT_SLOT),
                    },
                    stack: NetworkItemStack {
                        network_id: 8,
                        count: 2,
                        ..NetworkItemStack::empty()
                    },
                    storage_item: None,
                },
            ));
            let (stack, _, durability) = station_cell(&trader, &frame, Cell::Output);
            assert_eq!(
                stack.map(|stack| (stack.network_id, stack.count)),
                Some((7, 1))
            );
            assert_eq!(durability, Some(0.5));
            let output = frame.recipe_output.take();
            assert!(station_cell(&trader, &frame, Cell::Output).0.is_none());
            frame.recipe_output = output;
        }
    });
}
