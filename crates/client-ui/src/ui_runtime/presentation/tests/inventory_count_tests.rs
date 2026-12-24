//! Regression coverage for authoritative stack counts whose item identity has
//! no packed sprite. Occupied cells keep their existing decorations without
//! fabricating artwork for the missing icon.

use std::sync::Arc;

use protocol::{
    ContainerIdentity, ContainerOpenEvent, InventoryContentEvent, InventoryEvent, NetworkItemStack,
};
use sha2::{Digest, Sha256};

use super::{fixture_font, fixture_hud};
use {crate::ui_runtime::UiRuntime, inventory::inventory_ledger::GENERIC_STORAGE_WINDOW_TYPE};
use {crate::ui_runtime::presentation::UiPresentationRuntime, ui::IconRef};

const COUNT_QUADS: usize = 4;
const VERTICES_PER_QUAD: usize = 4;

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

fn build_vertices(
    presentation: &mut UiPresentationRuntime,
    runtime: &UiRuntime,
    player_runtime: &player_state::PlayerState,
) -> usize {
    presentation
        .build(
            player_runtime,
            runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap()
        .vertices
        .len()
}

fn personal_inventory(
    player_runtime: &mut player_state::PlayerState,
    slot: Option<(usize, u16)>,
) -> UiRuntime {
    *player_runtime = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime.publish_inventory_authority(player_runtime, protocol::InventoryAuthority::Server);
    runtime
        .publish_local_runtime_id(player_runtime, 1, 42)
        .unwrap();
    if let Some((index, count)) = slot {
        let mut slots = empty_player_slots();
        slots[index] = stack(count);
        runtime
            .inventory_ledger_mut(player_runtime)
            .apply(&player_content(slots));
    }
    runtime.toggle_inventory(player_runtime, None);
    runtime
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

fn assert_missing_icon_count_delta(baseline: usize, counted: usize) {
    assert_eq!(
        counted,
        baseline + COUNT_QUADS * VERTICES_PER_QUAD,
        "two count glyphs and their shadows render without an item sprite"
    );
}

#[test]
fn personal_main_and_hotbar_counts_do_not_depend_on_item_icons() {
    let mut player_runtime = player_state::PlayerState::new(1);

    for slot in [0, 9] {
        let mut presentation =
            UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
        let unknown = build_vertices(
            &mut presentation,
            &personal_inventory(&mut player_runtime, None),
            &player_runtime,
        );
        let empty = build_vertices(
            &mut presentation,
            &personal_inventory(&mut player_runtime, Some((slot, 0))),
            &player_runtime,
        );
        let single = build_vertices(
            &mut presentation,
            &personal_inventory(&mut player_runtime, Some((slot, 1))),
            &player_runtime,
        );
        let counted = build_vertices(
            &mut presentation,
            &personal_inventory(&mut player_runtime, Some((slot, 22))),
            &player_runtime,
        );

        assert_eq!(empty, unknown, "empty cells add no item geometry");
        assert_eq!(
            single, empty,
            "one-count stacks add no count or phantom icon"
        );
        assert_missing_icon_count_delta(single, counted);

        presentation.hud_frame_mut().inventory_icons.0[slot] = Some(IconRef {
            color_mask: None,
            page: 0,
            uv: [0, 0, 1, 1],
            glint: false,
        });
        let with_icon = build_vertices(
            &mut presentation,
            &personal_inventory(&mut player_runtime, Some((slot, 22))),
            &player_runtime,
        );
        assert_eq!(
            with_icon,
            counted + VERTICES_PER_QUAD,
            "a resolved icon still adds exactly its existing sprite quad"
        );
    }
}

#[test]
fn ordinary_block_icon_uses_existing_inventory_and_hotbar_quads() {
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
        let mut runtime = personal_inventory(&mut player_runtime, Some((slot, 22)));
        let mut without_icon =
            UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
        capture_hud_frame(
            &player_runtime,
            &mut runtime,
            &mut without_icon,
            Some(stream.authority().inventory_ui()),
            true,
            1,
            Default::default(),
        );
        let baseline = build_vertices(&mut without_icon, &runtime, &player_runtime);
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
        let with_icon = build_vertices(&mut presentation, &runtime, &player_runtime);
        assert_eq!(with_icon, baseline + 4);
        assert_eq!(presentation.item_icon("minecraft:stone", 1), Some(resolved));
        assert!(presentation.item_icon("minecraft:unknown", 0).is_none());
    }
}

#[test]
fn storage_27_and_54_counts_do_not_depend_on_item_icons() {
    let mut player_runtime = player_state::PlayerState::new(1);

    for slot_count in [27, 54] {
        let mut presentation =
            UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
        let baseline = build_vertices(
            &mut presentation,
            &storage_inventory(&mut player_runtime, slot_count, None, None, None),
            &player_runtime,
        );
        let storage_count = build_vertices(
            &mut presentation,
            &storage_inventory(
                &mut player_runtime,
                slot_count,
                Some((slot_count - 1, 22)),
                None,
                None,
            ),
            &player_runtime,
        );
        assert_missing_icon_count_delta(baseline, storage_count);

        let player_count = build_vertices(
            &mut presentation,
            &storage_inventory(&mut player_runtime, slot_count, None, Some((9, 22)), None),
            &player_runtime,
        );
        assert_missing_icon_count_delta(baseline, player_count);
    }
}

#[test]
fn cursor_count_renders_without_an_icon_on_personal_and_storage_screens() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let mut presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    let mut personal_single = personal_inventory(&mut player_runtime, None);
    personal_single
        .inventory_ledger_mut(&mut player_runtime)
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity {
                window_id: None,
                slot_type: Some(protocol::CONTAINER_NAME_CURSOR),
                dynamic_id: None,
            },
            slots: Arc::from([stack(1)]),
            storage_item: NetworkItemStack::empty(),
        }));
    personal_single.set_inventory_pointer_gui(Some([320.0, 180.0]));
    let single = build_vertices(&mut presentation, &personal_single, &player_runtime);

    let mut personal_counted = personal_inventory(&mut player_runtime, None);
    personal_counted
        .inventory_ledger_mut(&mut player_runtime)
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity {
                window_id: None,
                slot_type: Some(protocol::CONTAINER_NAME_CURSOR),
                dynamic_id: None,
            },
            slots: Arc::from([stack(22)]),
            storage_item: NetworkItemStack::empty(),
        }));
    personal_counted.set_inventory_pointer_gui(Some([320.0, 180.0]));
    let counted = build_vertices(&mut presentation, &personal_counted, &player_runtime);
    assert_missing_icon_count_delta(single, counted);

    let storage_single = build_vertices(
        &mut presentation,
        &storage_inventory(&mut player_runtime, 27, None, None, Some(1)),
        &player_runtime,
    );
    let storage_counted = build_vertices(
        &mut presentation,
        &storage_inventory(&mut player_runtime, 27, None, None, Some(22)),
        &player_runtime,
    );
    assert_missing_icon_count_delta(storage_single, storage_counted);
}

#[test]
fn offhand_count_does_not_depend_on_item_icon() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let runtime = |player_runtime: &mut player_state::PlayerState, count| {
        *player_runtime = player_state::PlayerState::new(1);
        let mut runtime = UiRuntime::new(1);
        runtime.publish_inventory_authority(player_runtime, protocol::InventoryAuthority::Server);
        runtime
            .publish_local_runtime_id(player_runtime, 1, 42)
            .unwrap();
        runtime
            .enqueue_inventory_event(
                player_runtime,
                1,
                1,
                InventoryEvent::Content(InventoryContentEvent {
                    container: protocol::ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
                    slots: vec![stack(count)].into(),
                    storage_item: NetworkItemStack::empty(),
                }),
            )
            .unwrap();
        runtime.drain_pending_inventory(player_runtime);
        runtime.toggle_inventory(player_runtime, None);
        runtime
    };
    let mut presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    let single = build_vertices(
        &mut presentation,
        &runtime(&mut player_runtime, 1),
        &player_runtime,
    );
    let counted = build_vertices(
        &mut presentation,
        &runtime(&mut player_runtime, 22),
        &player_runtime,
    );
    assert_missing_icon_count_delta(single, counted);
}

#[test]
fn review_carried_item_draws_after_the_recipe_panel() {
    use crate::ui_runtime::presentation::hud_layout::{HudGeometry, HudLayout};
    let mut player_runtime = player_state::PlayerState::new(1);
    let mut runtime = personal_inventory(&mut player_runtime, None);
    runtime
        .inventory_ledger_mut(&mut player_runtime)
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity {
                window_id: None,
                slot_type: Some(protocol::CONTAINER_NAME_CURSOR),
                dynamic_id: None,
            },
            slots: Arc::from([stack(1)]),
            storage_item: NetworkItemStack::empty(),
        }));
    runtime.set_inventory_pointer_gui(Some([80.0, 120.0]));
    runtime
        .select_inventory_layout(&mut player_runtime, 2)
        .unwrap();
    let presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    let (mut nodes, mut next, mut layouts) =
        (Vec::new(), 1, ui::TextLayoutCache::new(128, 1024 * 1024));
    let mut frame = super::super::hud_layout::HudFrame {
        cursor_icon: Some(IconRef {
            color_mask: None,
            page: 77,
            uv: [0, 0, 16, 16],
            glint: false,
        }),
        ..Default::default()
    };
    frame.window_icons.book[0] = Some(IconRef {
        color_mask: None,
        page: 78,
        uv: [0, 0, 16, 16],
        glint: false,
    });
    let mut layout = HudLayout::new(
        &mut nodes,
        &mut next,
        presentation.hud.hud_textures.as_ref().unwrap(),
        &mut layouts,
        &presentation.text.font,
        0,
        HudGeometry::new([1280, 720], 1.0, ui::SafeArea::ZERO, Some(2)).unwrap(),
    )
    .unwrap();
    layout
        .append(
            &player_runtime,
            &runtime,
            &frame,
            &crate::ui_runtime::presentation::frame_clock::FrameClock::default(),
            true,
        )
        .unwrap();
    let cursor = nodes
        .iter()
        .position(|node| {
            matches!(
                node.visual(),
                ui::UiVisual::Sprite {
                    texture_page: 77,
                    ..
                }
            )
        })
        .unwrap();
    let recipe = nodes
        .iter()
        .position(|node| {
            matches!(
                node.visual(),
                ui::UiVisual::Sprite {
                    texture_page: 78,
                    ..
                }
            )
        })
        .expect("the open recipe panel draws its item");
    assert!(
        recipe < cursor,
        "the recipe panel painted over the carried item"
    );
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
fn cursor_durability_paints_on_fallback_personal_and_storage_screens() {
    for storage in [false, true] {
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = if storage {
            storage_inventory(&mut player, 27, None, None, Some(1))
        } else {
            let mut runtime = personal_inventory(&mut player, Some((0, 1)));
            let ledger = runtime.inventory_ledger_mut(&mut player);
            assert!(ledger.mark_transport_enqueued(0));
            ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
                container: ContainerIdentity::window(2),
                window_type: inventory::inventory_ledger::PERSONAL_INVENTORY_WINDOW_TYPE,
                position: [0; 3],
                runtime_entity_id: -1,
            }));
            ledger.begin_take_count(0, 1).unwrap();
            runtime.set_inventory_pointer_gui(Some([320.0, 180.0]));
            runtime
        };
        runtime.set_inventory_pointer_gui(Some([320.0, 180.0]));
        let mut presentation =
            UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
        for durability in [None, Some(0.5)] {
            presentation.hud_frame_mut().cursor_durability = durability;
            let input = presentation
                .build(
                    &player,
                    &runtime,
                    0,
                    [1280, 720],
                    ui::DpiScale::new(1.0).unwrap(),
                )
                .unwrap();
            let pixels = super::super::forms::snapshot::rasterize(&input);
            assert_eq!(
                pixels.pixels().any(|pixel| pixel.0 == [255, 255, 0, 255]),
                durability.is_some(),
                "the cursor bar must paint on storage={storage}"
            );
        }
    }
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
