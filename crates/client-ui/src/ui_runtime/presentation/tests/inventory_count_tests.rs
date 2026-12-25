//! Regression coverage for authoritative stack counts whose item identity has
//! no packed sprite. Occupied cells keep their count without fabricating
//! artwork for the missing icon.

use std::sync::Arc;

use protocol::{
    ContainerIdentity, ContainerOpenEvent, InventoryContentEvent, InventoryEvent, NetworkItemStack,
};
use sha2::{Digest, Sha256};

use super::{fixture_font, fixture_hud};
use {crate::ui_runtime::UiRuntime, inventory::inventory_ledger::GENERIC_STORAGE_WINDOW_TYPE};
use {crate::ui_runtime::presentation::UiPresentationRuntime, ui::IconRef};

fn stack(count: u16) -> NetworkItemStack {
    NetworkItemStack {
        network_id: 1,
        metadata: 0,
        stack_network_id: 1,
        count,
        nbt_digest: Sha256::digest([]).into(),
        block_runtime_id: 0,
        extra_data: Arc::from([]),
    }
}

fn empty_player_slots() -> Vec<NetworkItemStack> {
    vec![NetworkItemStack::empty(); 36]
}

fn player_content(slots: Vec<NetworkItemStack>) -> InventoryEvent {
    InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: slots.into(),
        storage_item: NetworkItemStack::empty(),
    })
}

/// A presentation drawing the fixture container screens.
fn presentation() -> UiPresentationRuntime {
    let mut presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    presentation
        .enable_json_ui_inline(crate::test_support::container_carrier())
        .unwrap();
    presentation
}

/// Draws the open container; every count label it shows, and how many nodes it has.
fn draw(
    presentation: &mut UiPresentationRuntime,
    runtime: &UiRuntime,
    player_runtime: &player_state::PlayerState,
) -> (Vec<String>, usize) {
    presentation
        .build(
            player_runtime,
            runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    assert!(presentation.engine_container_frame().is_some());
    let nodes = &presentation
        .publication
        .last_frame
        .as_ref()
        .expect("a frame")
        .nodes;
    let counts = super::super::forms::pack_harness::drawn_texts(nodes)
        .into_iter()
        .filter(|text| !text.is_empty() && text.chars().all(|digit| digit.is_ascii_digit()))
        .collect();
    (counts, nodes.len())
}

/// Opens the personal inventory over the `content` a server sent first.
fn opened_over(
    player_runtime: &mut player_state::PlayerState,
    content: Option<InventoryEvent>,
) -> UiRuntime {
    *player_runtime = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime.publish_inventory_authority(player_runtime, protocol::InventoryAuthority::Server);
    runtime
        .publish_local_runtime_id(player_runtime, 1, 42)
        .unwrap();
    if let Some(content) = content {
        runtime.inventory_ledger_mut(player_runtime).apply(&content);
    }
    runtime.toggle_inventory(player_runtime, None);
    runtime
}

fn personal_inventory(
    player_runtime: &mut player_state::PlayerState,
    slot: Option<(usize, u16)>,
) -> UiRuntime {
    let content = slot.map(|(index, count)| {
        let mut slots = empty_player_slots();
        slots[index] = stack(count);
        player_content(slots)
    });
    opened_over(player_runtime, content)
}

fn offhand_inventory(player_runtime: &mut player_state::PlayerState, count: u16) -> UiRuntime {
    let content = InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
        slots: vec![stack(count)].into(),
        storage_item: NetworkItemStack::empty(),
    });
    opened_over(player_runtime, Some(content))
}

fn storage_inventory(
    player_runtime: &mut player_state::PlayerState,
    slot_count: usize,
    storage_slot: Option<(usize, u16)>,
    player_slot: Option<(usize, u16)>,
    cursor_count: Option<u16>,
) -> UiRuntime {
    *player_runtime = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    if let Some((index, count)) = player_slot {
        let mut slots = empty_player_slots();
        slots[index] = stack(count);
        runtime
            .inventory_ledger_mut(player_runtime)
            .apply(&player_content(slots));
    }
    let identity = ContainerIdentity {
        window_id: Some(7),
        slot_type: Some(protocol::CONTAINER_NAME_LEVEL_ENTITY),
        dynamic_id: None,
    };
    runtime
        .enqueue_inventory_event(
            player_runtime,
            1,
            1,
            InventoryEvent::Open(ContainerOpenEvent {
                container: ContainerIdentity::window(7),
                window_type: GENERIC_STORAGE_WINDOW_TYPE,
                position: [0; 3],
                runtime_entity_id: 0,
            }),
        )
        .unwrap();
    let mut slots = vec![NetworkItemStack::empty(); slot_count];
    if let Some((index, count)) = storage_slot {
        slots[index] = stack(count);
    }
    runtime
        .enqueue_inventory_event(
            player_runtime,
            1,
            2,
            InventoryEvent::Content(InventoryContentEvent {
                container: identity,
                slots: slots.into(),
                storage_item: NetworkItemStack::empty(),
            }),
        )
        .unwrap();
    runtime.drain_pending_inventory(player_runtime);
    if let Some(count) = cursor_count {
        runtime
            .inventory_ledger_mut(player_runtime)
            .apply(&InventoryEvent::Content(InventoryContentEvent {
                container: ContainerIdentity {
                    window_id: None,
                    slot_type: Some(protocol::CONTAINER_NAME_CURSOR),
                    dynamic_id: None,
                },
                slots: Arc::from([stack(count)]),
                storage_item: NetworkItemStack::empty(),
            }));
        runtime.set_inventory_pointer_gui(Some([320.0, 180.0]));
    }
    runtime
}

#[test]
fn stack_counts_draw_without_an_item_icon() {
    let mut player = player_state::PlayerState::new(1);
    let mut presentation = presentation();
    // Only a stack of two or more shows its count.
    let cases: [(u16, &[&str]); 3] = [(0, &[]), (1, &[]), (22, &["22"])];
    for (count, shown) in cases {
        for slot in [0, 9] {
            let runtime = personal_inventory(&mut player, Some((slot, count)));
            let drawn = draw(&mut presentation, &runtime, &player);
            assert_eq!(drawn.0, shown, "player slot {slot} holding {count}");
        }
        let runtime = offhand_inventory(&mut player, count);
        let drawn = draw(&mut presentation, &runtime, &player);
        assert_eq!(drawn.0, shown, "the offhand holding {count}");
        for slots in [27, 54] {
            for (name, storage, own, cursor) in [
                ("storage", Some((slots - 1, count)), None, None),
                ("player", None, Some((9, count)), None),
                ("cursor", None, None, Some(count)),
            ] {
                let runtime = storage_inventory(&mut player, slots, storage, own, cursor);
                let drawn = draw(&mut presentation, &runtime, &player);
                assert_eq!(drawn.0, shown, "{name} cell of {slots} holding {count}");
            }
        }
    }
}

#[test]
fn a_resolved_icon_adds_one_sprite_beside_the_count() {
    let mut player = player_state::PlayerState::new(1);
    for slot in [0, 9] {
        let mut presentation = presentation();
        let runtime = personal_inventory(&mut player, Some((slot, 22)));
        let (counts, nodes) = draw(&mut presentation, &runtime, &player);
        presentation.hud_frame_mut().inventory_icons.0[slot] = Some(IconRef {
            color_mask: None,
            page: 0,
            uv: [0, 0, 1, 1],
            glint: false,
        });
        assert_eq!(
            draw(&mut presentation, &runtime, &player),
            (counts, nodes + 1),
            "slot {slot}"
        );
    }
}

#[test]
fn ordinary_block_icon_draws_in_inventory_and_hotbar_cells() {
    let mut player_runtime = player_state::PlayerState::new(1);

    use crate::ui_runtime::presentation::publish::capture_hud_frame;
    let stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 42,
        player_position: [0.; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    assert_eq!(
        stream
            .authority()
            .canonical_item_stack(&stack(22))
            .unwrap()
            .identifier
            .as_deref(),
        Some("minecraft:stone"),
        "the fixture must follow the retained real registry"
    );
    let sprite = assets::IconSprite {
        width: 16,
        height: 16,
        rgba8: vec![255; 16 * 16 * 4].into(),
    };
    let icon = Arc::new(
        assets::RuntimeIconCatalog::decode(
            &assets::encode_icon_catalog(
                [5; 32],
                &[sprite],
                &[assets::IconEntry {
                    identifier: "minecraft:stone".into(),
                    metadata: 0,
                    sprite: 0,
                }],
            )
            .unwrap(),
        )
        .unwrap(),
    );
    for slot in [0, 9] {
        let mut presentation = UiPresentationRuntime::with_hud_and_icons(
            fixture_font(),
            fixture_hud(),
            Arc::clone(&icon),
        )
        .unwrap();
        presentation
            .enable_json_ui_inline(crate::test_support::container_carrier())
            .unwrap();
        let mut runtime = personal_inventory(&mut player_runtime, Some((slot, 22)));
        let mut without_icon = self::presentation();
        capture_hud_frame(
            &player_runtime,
            &mut runtime,
            &mut without_icon,
            Some(stream.authority().inventory_ui()),
            true,
            1,
            Default::default(),
        );
        let (counts, nodes) = draw(&mut without_icon, &runtime, &player_runtime);
        let resolved = presentation.item_icon("minecraft:stone", 0).unwrap();
        capture_hud_frame(
            &player_runtime,
            &mut runtime,
            &mut presentation,
            Some(stream.authority().inventory_ui()),
            true,
            1,
            Default::default(),
        );
        assert_eq!(
            presentation.hud_frame().inventory_icons.0[slot],
            Some(resolved)
        );
        if slot < 9 {
            assert_eq!(presentation.hud_frame().hotbar_icons[slot], Some(resolved));
        }
        assert_eq!(
            draw(&mut presentation, &runtime, &player_runtime),
            (counts, nodes + 1)
        );
        assert_eq!(presentation.item_icon("minecraft:stone", 1), Some(resolved));
        assert!(presentation.item_icon("minecraft:unknown", 0).is_none());
    }
}

/// Book entries resolve icons like inventory slots, so enchanted items glint in the list too.
#[test]
fn recipe_book_entries_glint_like_inventory_slots() {
    use crate::ui_runtime::presentation::publish::capture_hud_frame;
    const ENCHANTED_BOOK: i32 = 531;
    let stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        dimension: 0,
        local_player_runtime_id: 42,
        player_position: [0.; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    // An empty `ench` list, which glints whatever the item's intrinsic facts say.
    let mut enchantments = vec![0xff, 0xff, 0x01, 0x0a, 0x00, 0x00, 0x09];
    enchantments.extend_from_slice(&4u16.to_le_bytes());
    enchantments.extend_from_slice(b"ench");
    enchantments.extend_from_slice(&[0x0a, 0, 0, 0, 0, 0]);
    let book = NetworkItemStack {
        network_id: ENCHANTED_BOOK,
        count: 1,
        nbt_digest: <sha2::Sha256 as sha2::Digest>::digest(&enchantments).into(),
        extra_data: Arc::from(enchantments),
        ..NetworkItemStack::empty()
    };
    assert_eq!(
        stream
            .authority()
            .canonical_item_stack(&book)
            .unwrap()
            .identifier
            .as_deref(),
        Some("minecraft:enchanted_book"),
        "the fixture must follow the retained real registry"
    );
    let icons = Arc::new(
        assets::RuntimeIconCatalog::decode(
            &assets::encode_icon_catalog(
                [6; 32],
                &[assets::IconSprite {
                    width: 16,
                    height: 16,
                    rgba8: vec![255; 16 * 16 * 4].into(),
                }],
                &[assets::IconEntry {
                    identifier: "minecraft:enchanted_book".into(),
                    metadata: 0,
                    sprite: 0,
                }],
            )
            .unwrap(),
        )
        .unwrap(),
    );
    let mut presentation =
        UiPresentationRuntime::with_hud_and_icons(fixture_font(), fixture_hud(), icons).unwrap();
    let mut player_runtime = player_state::PlayerState::new(1);
    let mut runtime = personal_inventory(&mut player_runtime, None);
    player_runtime
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Creative);
    runtime
        .inventory_ledger_mut(&mut player_runtime)
        .apply(&InventoryEvent::Creative(protocol::CreativeContentEvent {
            groups: vec![protocol::CreativeGroup {
                category: protocol::CreativeCategory::Items,
                name: "".into(),
                icon: None,
            }]
            .into(),
            items: vec![protocol::CreativeItem {
                creative_network_id: 1,
                group: 0,
                stack: book,
            }]
            .into(),
            skipped: 0,
        }));
    // Search lists the whole catalog flat, independent of the default tab.
    runtime
        .screen_state_mut()
        .select_tab(ui_screens::container_actions::SEARCH_TAB);
    capture_hud_frame(
        &player_runtime,
        &mut runtime,
        &mut presentation,
        Some(stream.authority().inventory_ui()),
        true,
        1,
        Default::default(),
    );
    let entries = &presentation.hud_frame().window_icons.book_entries;
    assert!(
        entries.iter().flatten().next().is_some(),
        "the catalog lists the enchanted book"
    );
    assert!(
        entries.iter().flatten().all(|icon| icon.glint),
        "listed enchanted books glint like they do in a slot"
    );
}

#[test]
fn creative_boots_group_shows_only_its_heading_and_member_shows_stats() {
    use crate::ui_runtime::presentation::publish::capture_hud_frame;
    use ui_screens::container_actions::InventoryCellHit;

    let stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 42,
        dimension: 0,
        player_position: [0.; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    let boots = NetworkItemStack {
        network_id: protocol::vanilla_item_registry()
            .iter()
            .find(|item| item.identifier.as_ref() == "minecraft:leather_boots")
            .unwrap()
            .network_id,
        count: 1,
        ..NetworkItemStack::empty()
    };
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = personal_inventory(&mut player, None);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Creative);
    let ledger = runtime.inventory_ledger_mut(&mut player);
    ledger.apply_registry(&protocol::ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    });
    ledger.apply(&InventoryEvent::Creative(protocol::CreativeContentEvent {
        groups: Arc::from([protocol::CreativeGroup {
            category: protocol::CreativeCategory::Equipment,
            name: "Boots".into(),
            icon: Some(boots.clone()),
        }]),
        items: Arc::from([1, 2].map(|id| protocol::CreativeItem {
            creative_network_id: id,
            group: 0,
            stack: boots.clone(),
        })),
        skipped: 0,
    }));
    runtime.screen_state_mut().select_tab(2);
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    for (expanded, index) in [(false, 0), (true, 0), (true, 1)] {
        if expanded {
            runtime.screen_state_mut().creative_expanded.insert(0);
        }
        runtime.screen_state_mut().hover = Some(InventoryCellHit::RecipeBook(index));
        capture_hud_frame(
            &player,
            &mut runtime,
            &mut presentation,
            Some(stream.authority().inventory_ui()),
            true,
            1,
            Default::default(),
        );
        let tooltip = &presentation.hud_frame().window_text.tooltip;
        if index == 0 {
            assert_eq!(tooltip.len(), 1);
            assert_eq!(tooltip[0].text, "Boots§r");
        } else {
            assert_eq!(tooltip[1].text, "+1 Armor");
        }
    }
}
