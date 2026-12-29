use sha2::Digest;
use std::sync::Arc;
mod trims;

use super::*;
use protocol::{InventoryEvent, ItemRegistryEvent, NetworkItemStack, decode_recipe_update};

fn uint(out: &mut Vec<u8>, mut n: u32) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn int(out: &mut Vec<u8>, n: i32) {
    uint(out, ((n << 1) ^ (n >> 31)) as u32);
}

fn string(out: &mut Vec<u8>, s: &str) {
    uint(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn session() -> InventorySession {
    session_with(decode_recipe_update(&recipe_body()).unwrap())
}

/// A vanilla-registry session whose crafting authority has committed `update`.
fn session_with(update: protocol::RecipeUpdate) -> InventorySession {
    let registry = ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    };
    let mut session = InventorySession::new(1);
    session.ledger_mut().apply_registry(&registry);
    session.crafting_authority.observe(
        1,
        1,
        &crate::InventoryAuthorityEvent::Inventory(InventoryEvent::Recipes(update)),
    );
    session.synchronize_crafting_frontier(1, Some((1, 0, Some(1))));
    session.crafting_authority.advance();
    session
}

/// A CraftingData body with four crafting-table recipes, each a fresh decoded batch.
fn recipe_body() -> Vec<u8> {
    let output = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:crafting_table")
        .unwrap()
        .network_id;
    let mut body = Vec::new();
    uint(&mut body, 4);
    for (id, ingredient, aux) in [
        (1, "minecraft:crimson_planks", 0),
        (2, "minecraft:oak_planks", 0),
        (3, "minecraft:oak_planks", 1),
        (4, "minecraft:oak_planks", 0),
    ] {
        string(&mut body, "test:table");
        int(&mut body, 1);
        int(&mut body, 1);
        uint(&mut body, 1);
        uint(&mut body, 1);
        string(&mut body, "name");
        string(&mut body, ingredient);
        int(&mut body, 0);
        int(&mut body, 4);
        uint(&mut body, 1);
        int(&mut body, output);
        body.extend_from_slice(&1u16.to_le_bytes());
        uint(&mut body, aux);
        int(&mut body, 0);
        uint(&mut body, 0);
        body.extend_from_slice(&[0; 16]);
        string(&mut body, "crafting_table");
        int(&mut body, if id == 4 { 2 } else { 1 });
        body.extend_from_slice(&[0, 0]);
        uint(&mut body, id);
    }
    for _ in 1..11 {
        uint(&mut body, 0);
    }
    body.push(1);
    body
}

#[test]
fn the_recipe_book_lists_one_usable_recipe_per_output() {
    let mut session = session();
    let registry = protocol::vanilla_item_registry();
    let planks = registry
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:oak_planks")
        .unwrap();
    let held = |count| {
        InventoryEvent::Content(protocol::InventoryContentEvent {
            container: protocol::ContainerIdentity::window(0),
            storage_item: NetworkItemStack::empty(),
            slots: Arc::from([NetworkItemStack {
                network_id: planks.network_id,
                count,
                stack_network_id: 1,
                ..NetworkItemStack::empty()
            }]),
        })
    };
    for count in [4, 1] {
        session.ledger_mut().apply(&held(count));
        for filtering in [false, true] {
            let listed = session.book_recipes(filtering, false, 0, usize::MAX);
            assert_eq!(
                listed
                    .iter()
                    .map(|entry| entry.recipe.network_id())
                    .collect::<Vec<_>>(),
                [2, 3]
            );
            assert_eq!(
                session.book_recipes(filtering, false, 1, 1)[0]
                    .recipe
                    .network_id(),
                3
            );
        }
    }
    session.ledger_mut().apply(&held(0));
    assert!(session.book_recipes(true, false, 0, usize::MAX).is_empty());
    assert_eq!(
        session
            .book_recipes(false, false, 0, usize::MAX)
            .iter()
            .map(|entry| entry.recipe.network_id())
            .collect::<Vec<_>>(),
        [1, 3]
    );
}

/// Results of one item that differ in item data, such as a server's custom name, are separate
/// book entries; results with the same data still share one.
#[test]
fn the_recipe_book_keeps_differently_named_results_apart() {
    use protocol::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };
    let table = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:crafting_table")
        .unwrap()
        .network_id;
    let named = |name: &str| {
        protocol::edit_item_extra(
            &[],
            &protocol::ItemNbtEdit {
                custom_name: Some(Some(name.to_owned())),
                ..Default::default()
            },
        )
        .unwrap()
        .to_vec()
    };
    let recipes = [
        named("Sapphire table"),
        named("Ruby table"),
        named("Ruby table"),
        Vec::new(),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, user_data)| {
        let mut output = OutputFixture::new(table, 1);
        output.user_data = user_data;
        RecipeFixture {
            net_id: index as u32 + 1,
            ..RecipeFixture::shaped(
                "test:table",
                1,
                1,
                vec![IngredientFixture::named("minecraft:oak_planks", 0)],
                vec![output],
            )
        }
    })
    .collect();
    let session = session_with(CraftingDataFixture::clearing(recipes).update());
    assert_eq!(
        session
            .book_recipes(false, false, 0, usize::MAX)
            .iter()
            .map(|entry| entry.recipe.network_id())
            .collect::<Vec<_>>(),
        [1, 2, 4]
    );
}

#[test]
fn recipe_book_validates_each_occupied_source_once_per_projection() {
    let mut session = session();
    let planks = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:oak_planks")
        .unwrap()
        .network_id;
    session
        .ledger_mut()
        .apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
            container: protocol::ContainerIdentity::window(0),
            storage_item: NetworkItemStack::empty(),
            slots: Arc::from([NetworkItemStack {
                network_id: planks,
                count: 4,
                stack_network_id: 1,
                ..NetworkItemStack::empty()
            }]),
        }));
    crate::inventory_ledger::take_source_validations();
    let listed = session.book_recipes(false, false, 0, usize::MAX);
    assert_eq!(
        listed
            .iter()
            .map(|entry| entry.recipe.network_id())
            .collect::<Vec<_>>(),
        [2, 3]
    );
    assert_eq!(
        crate::inventory_ledger::take_source_validations(),
        1,
        "source bytes must be checked once, independent of recipe and ingredient counts"
    );
}

#[test]
fn unchanged_book_inputs_reuse_one_listing_until_materials_change() {
    let mut session = session();
    let planks = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:oak_planks")
        .unwrap()
        .network_id;
    let held = |count| {
        InventoryEvent::Content(protocol::InventoryContentEvent {
            container: protocol::ContainerIdentity::window(0),
            storage_item: NetworkItemStack::empty(),
            slots: Arc::from([NetworkItemStack {
                network_id: planks,
                count,
                stack_network_id: 1,
                ..NetworkItemStack::empty()
            }]),
        })
    };
    session.ledger_mut().apply(&held(4));
    assert_eq!(session.book_recipes(true, false, 0, usize::MAX).len(), 2);
    crate::inventory_ledger::take_source_validations();
    // A screen reads the book several times a frame: icons, rows, pages and hover.
    for _ in 0..8 {
        assert_eq!(session.book_recipes(true, false, 0, usize::MAX).len(), 2);
        assert_eq!(session.book_recipes(false, true, 1, 1).len(), 1);
    }
    assert_eq!(
        crate::inventory_ledger::take_source_validations(),
        0,
        "unchanged inputs reuse the listing without re-checking sources"
    );
    session.ledger_mut().apply(&held(4));
    assert_eq!(session.book_recipes(true, false, 0, usize::MAX).len(), 2);
    assert_eq!(
        crate::inventory_ledger::take_source_validations(),
        0,
        "an identical restatement keeps the listing"
    );
    session.ledger_mut().apply(&held(1));
    assert_eq!(session.book_recipes(true, false, 0, usize::MAX).len(), 2);
    assert_eq!(session.book_recipes(false, false, 0, usize::MAX).len(), 2);
    assert_eq!(
        crate::inventory_ledger::take_source_validations(),
        1,
        "a material change rebuilds the listing once"
    );
}

#[test]
fn a_digest_only_update_rebuilds_the_book_listing() {
    let mut session = session();
    let planks = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:oak_planks")
        .unwrap()
        .network_id;
    let held = |nbt_digest| {
        InventoryEvent::Content(protocol::InventoryContentEvent {
            container: protocol::ContainerIdentity::window(0),
            storage_item: NetworkItemStack::empty(),
            slots: Arc::from([NetworkItemStack {
                network_id: planks,
                count: 4,
                stack_network_id: 1,
                nbt_digest,
                ..NetworkItemStack::empty()
            }]),
        })
    };
    let valid = NetworkItemStack::empty().nbt_digest;
    session.ledger_mut().apply(&held(valid));
    let first = session.book_recipes(false, false, 0, usize::MAX);
    assert!(first.iter().any(|entry| entry.craftable));
    // The same bytes under a digest that no longer matches them can no longer supply a craft.
    session.ledger_mut().apply(&held([7; 32]));
    let listed = session.book_recipes(false, false, 0, usize::MAX);
    assert!(listed.iter().all(|entry| !entry.craftable));
    for entry in &listed {
        assert_eq!(
            entry.craftable,
            session.ledger().can_auto_craft(&entry.recipe),
            "the book agrees with an immediate craftability check"
        );
    }
}

#[test]
fn grid_only_changes_refresh_recipe_book_availability() {
    for workbench in [false, true] {
        let mut session = session();
        if workbench {
            session
                .ledger_mut()
                .apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
                    container: protocol::ContainerIdentity::window(7),
                    window_type: protocol::WINDOW_TYPE_WORKBENCH,
                    position: [0; 3],
                    runtime_entity_id: -1,
                }));
        }
        let planks = protocol::vanilla_item_registry()
            .iter()
            .find(|item| item.identifier.as_ref() == "minecraft:oak_planks")
            .unwrap()
            .network_id;
        let slot = session.ledger().crafting_grid().slots().next().unwrap();
        for count in [0, 4, 1, 0, 4] {
            session
                .ledger_mut()
                .apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
                    identity: protocol::SlotIdentity {
                        container: protocol::ContainerIdentity::window(
                            protocol::UI_INVENTORY_WINDOW_ID,
                        ),
                        slot: u16::from(slot),
                    },
                    stack: NetworkItemStack {
                        network_id: planks,
                        count,
                        stack_network_id: 1,
                        ..NetworkItemStack::empty()
                    },
                    storage_item: None,
                }));
            let listed = session.book_recipes(false, false, 0, usize::MAX);
            assert_eq!(listed.len(), 2);
            assert!(listed.iter().all(|entry| entry.craftable == (count >= 4)));
            assert_eq!(
                session.book_recipes(true, false, 0, usize::MAX).len(),
                if count == 0 { 0 } else { 2 }
            );
        }
    }
}

#[test]
fn block_identity_changes_refresh_recipe_book_availability() {
    let mut session = session();
    let planks = protocol::vanilla_item_registry()
        .iter()
        .find(|item| item.identifier.as_ref() == "minecraft:oak_planks")
        .unwrap()
        .network_id;
    for block_runtime_id in [0, 1, 0] {
        session
            .ledger_mut()
            .apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
                container: protocol::ContainerIdentity::window(0),
                storage_item: NetworkItemStack::empty(),
                slots: [0, block_runtime_id]
                    .into_iter()
                    .enumerate()
                    .map(|(slot, block_runtime_id)| NetworkItemStack {
                        network_id: planks,
                        count: 2,
                        stack_network_id: slot as i32 + 1,
                        block_runtime_id,
                        ..NetworkItemStack::empty()
                    })
                    .collect(),
            }));
        let listed = session.book_recipes(false, false, 0, usize::MAX);
        assert_eq!(listed.len(), 2);
        assert!(
            listed
                .iter()
                .all(|entry| entry.craftable == (block_runtime_id == 0))
        );
    }
}

/// A CraftingData body with Bedrock's two cartography-table shapeless recipes and either its
/// four multi recipes or, in their place, a server's own shapeless zoom recipe.
fn cartography_body_with_multi(include_multi: bool) -> Vec<u8> {
    let shapeless = if include_multi { 2 } else { 3 };
    let registry = protocol::vanilla_item_registry();
    let empty_map = registry
        .iter()
        .find(|entry| entry.identifier.as_ref() == "minecraft:empty_map")
        .unwrap()
        .network_id;
    let mut body = Vec::new();
    uint(&mut body, 0); // shaped
    uint(&mut body, shapeless);
    for (name, ingredients, aux, id) in [
        (
            "minecraft:cartography_table_map",
            &["minecraft:paper"][..],
            0,
            4096,
        ),
        (
            "minecraft:cartography_table_locator_map",
            &["minecraft:paper", "minecraft:compass"][..],
            2,
            4095,
        ),
        (
            "minecraft:cartography_table_extend",
            &["minecraft:filled_map", "minecraft:paper"][..],
            0,
            4097,
        ),
    ]
    .into_iter()
    .take(shapeless as usize)
    {
        string(&mut body, name);
        uint(&mut body, ingredients.len() as u32);
        for ingredient in ingredients {
            uint(&mut body, 1);
            string(&mut body, "name");
            string(&mut body, ingredient);
            int(&mut body, 32767);
            int(&mut body, 1);
        }
        uint(&mut body, 1);
        int(&mut body, empty_map);
        body.extend_from_slice(&1u16.to_le_bytes());
        uint(&mut body, aux);
        int(&mut body, 0);
        uint(&mut body, 0);
        body.extend_from_slice(&[0; 16]);
        string(&mut body, "cartography_table");
        int(&mut body, 0);
        body.push(0);
        uint(&mut body, id);
    }
    uint(&mut body, if include_multi { 4 } else { 0 }); // multi
    if include_multi {
        for (high, low, id) in [
            (0x442d85ed_82724543u64, 0xa6f1418f_90ded05du64, 2864u32),
            (0x8b36268c_1829483cu64, 0xa0f1993b_7156a8f2u64, 2866),
            (0x602234e4_cac14353u64, 0x8bb7b1eb_ff70024bu64, 2867),
            (0x98c84b38_108546bdu64, 0xb1cedd38_c159e6ccu64, 2869),
        ] {
            body.extend_from_slice(&high.to_le_bytes());
            body.extend_from_slice(&low.to_le_bytes());
            uint(&mut body, id);
        }
    }
    for _ in 3..11 {
        uint(&mut body, 0);
    }
    body.push(1);
    body
}

/// One cartography input: UI slot, identifier, metadata and item data.
type CartographyInput<'a> = (u8, &'a str, u32, Arc<[u8]>);

/// An open table with the vanilla recipes and plain (metadata 0) inputs.
fn cartography_session(slots: &[(u8, &str, Arc<[u8]>)]) -> InventorySession {
    let slots: Vec<_> = slots
        .iter()
        .map(|(slot, identifier, extra)| (*slot, *identifier, 0, Arc::clone(extra)))
        .collect();
    cartography_session_with_body(cartography_body_with_multi(true), &slots)
}

fn cartography_session_with_body(
    body: Vec<u8>,
    slots: &[CartographyInput<'_>],
) -> InventorySession {
    let update = decode_recipe_update(&body).unwrap();
    assert!(
        !update.is_unavailable(),
        "cartography recipe body must decode (records {}, skipped {})",
        update.record_count(),
        update.skipped_screen_recipes()
    );
    open_cartography(update, slots)
}

fn open_cartography(
    update: protocol::RecipeUpdate,
    slots: &[CartographyInput<'_>],
) -> InventorySession {
    let mut session = session_with(update);
    session
        .ledger_mut()
        .apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
            container: protocol::ContainerIdentity::window(5),
            window_type: protocol::WINDOW_TYPE_CARTOGRAPHY,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        }));
    for (slot, identifier, metadata, extra) in slots {
        let network_id = protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.identifier.as_ref() == *identifier)
            .unwrap()
            .network_id;
        session
            .ledger_mut()
            .apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
                identity: protocol::SlotIdentity {
                    container: protocol::ContainerIdentity {
                        window_id: Some(protocol::UI_INVENTORY_WINDOW_ID),
                        slot_type: Some(protocol::ui_slot_container_name(*slot).unwrap()),
                        dynamic_id: None,
                    },
                    slot: u16::from(*slot),
                },
                stack: NetworkItemStack {
                    network_id,
                    stack_network_id: i32::from(*slot),
                    count: 1,
                    metadata: *metadata,
                    extra_data: Arc::clone(extra),
                    nbt_digest: Sha256::digest(extra.as_ref()).into(),
                    ..NetworkItemStack::empty()
                },
                storage_item: None,
            }));
    }
    session
}

/// The saved map every named fixture carries; predictions must not drop it.
const MAP_ID: i64 = 266;

/// Item data of a saved map with a custom name.
fn named_map_extra(name: &str) -> Arc<[u8]> {
    let mut map = vec![255, 255, 1, 10, 0, 0, 4, 8, 0];
    map.extend_from_slice(b"map_uuid");
    map.extend_from_slice(&MAP_ID.to_le_bytes());
    map.extend_from_slice(&[0; 9]);
    protocol::edit_item_extra(
        &map,
        &protocol::ItemNbtEdit {
            custom_name: Some(Some(name.to_owned())),
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn cartography_inputs_select_the_native_mode_recipe_and_result() {
    let empty: Arc<[u8]> = Arc::from([]);
    let named = named_map_extra("Old");
    let empty_map_id = protocol::vanilla_item_registry()
        .into_iter()
        .find(|entry| entry.identifier.as_ref() == "minecraft:empty_map")
        .unwrap()
        .network_id;
    let filled_map_id = protocol::vanilla_item_registry()
        .into_iter()
        .find(|entry| entry.identifier.as_ref() == "minecraft:filled_map")
        .unwrap()
        .network_id;

    assert_eq!(
        cartography_session(&[]).cartography_mode(),
        CartographyMode::None
    );

    for slots in [
        vec![(12, "minecraft:paper", Arc::clone(&empty))],
        vec![(13, "minecraft:paper", Arc::clone(&empty))],
    ] {
        let plan = cartography_session(&slots).cartography_plan().unwrap();
        assert_eq!(plan.mode, CartographyMode::BasicMap);
        assert_eq!(plan.recipe_network_id, 4096);
        assert_eq!(
            (
                plan.output.network_id,
                plan.output.metadata,
                plan.output.count
            ),
            (empty_map_id, 0, 1)
        );
    }

    for slots in [
        vec![
            (12, "minecraft:paper", Arc::clone(&empty)),
            (13, "minecraft:compass", Arc::clone(&empty)),
        ],
        vec![
            (12, "minecraft:compass", Arc::clone(&empty)),
            (13, "minecraft:paper", Arc::clone(&empty)),
        ],
    ] {
        let plan = cartography_session(&slots).cartography_plan().unwrap();
        assert_eq!(plan.mode, CartographyMode::LocatorMap);
        assert_eq!(plan.recipe_network_id, 4095);
        assert_eq!(
            (
                plan.output.network_id,
                plan.output.metadata,
                plan.output.count
            ),
            (empty_map_id, 2, 1)
        );
    }

    for slots in [
        vec![(12, "minecraft:filled_map", Arc::clone(&named))],
        vec![(13, "minecraft:empty_map", Arc::clone(&empty))],
    ] {
        let session = cartography_session(&slots);
        let plan = session.cartography_plan().unwrap();
        assert_eq!(plan.mode, CartographyMode::Rename);
        assert_eq!(plan.recipe_network_id, 0);
        assert_eq!(plan.output.count, 1);
    }

    for slots in [
        vec![
            (12, "minecraft:filled_map", Arc::clone(&named)),
            (13, "minecraft:empty_map", Arc::clone(&empty)),
        ],
        vec![
            (12, "minecraft:empty_map", Arc::clone(&empty)),
            (13, "minecraft:filled_map", Arc::clone(&named)),
        ],
    ] {
        let session = cartography_session(&slots);
        let plan = session.cartography_plan().unwrap();
        assert_eq!(plan.mode, CartographyMode::Clone);
        assert_eq!(plan.recipe_network_id, 2864);
        assert_eq!(
            (
                plan.output.network_id,
                plan.output.metadata,
                plan.output.count
            ),
            (filled_map_id, 0, 2)
        );
        let output = session.predicted_cartography_output("New").unwrap();
        assert_eq!(
            protocol::item_custom_name(&output.extra_data).as_deref(),
            Some("New")
        );
        assert_eq!(protocol::item_map_id(&output.extra_data), Some(MAP_ID));
    }

    let cases = [
        (
            "minecraft:paper",
            2866,
            CartographyMode::Extend,
            filled_map_id,
            0,
            1,
        ),
        (
            "minecraft:glass_pane",
            2867,
            CartographyMode::Lock,
            filled_map_id,
            6,
            1,
        ),
        (
            "minecraft:compass",
            2869,
            CartographyMode::LocatorMap,
            filled_map_id,
            0,
            1,
        ),
    ];
    for (modifier, recipe, mode, network_id, metadata, count) in cases {
        let session = cartography_session(&[
            (12, "minecraft:filled_map", Arc::clone(&named)),
            (13, modifier, Arc::clone(&empty)),
        ]);
        let plan = session.cartography_plan().unwrap();
        assert_eq!(
            (plan.mode, plan.recipe_network_id),
            (mode, recipe),
            "{modifier}"
        );
        assert_eq!(
            (
                plan.output.network_id,
                plan.output.metadata,
                plan.output.count
            ),
            (network_id, metadata, count),
            "{modifier}"
        );
        assert_eq!(
            protocol::item_map_id(&plan.output.extra_data),
            Some(MAP_ID),
            "{modifier}"
        );
    }

    let plan = cartography_session(&[
        (12, "minecraft:empty_map", Arc::clone(&empty)),
        (13, "minecraft:compass", Arc::clone(&empty)),
    ])
    .cartography_plan()
    .unwrap();
    assert_eq!(plan.mode, CartographyMode::LocatorMap);
    assert_eq!(plan.recipe_network_id, 2869);
    assert_eq!(
        (plan.output.network_id, plan.output.metadata),
        (empty_map_id, 2)
    );

    let session = cartography_session(&[
        (12, "minecraft:filled_map", Arc::clone(&named)),
        (13, "minecraft:stone", Arc::clone(&empty)),
    ]);
    assert_eq!(session.cartography_mode(), CartographyMode::None);
    assert!(session.predicted_cartography_output("").is_none());

    let session = cartography_session(&[(12, "minecraft:filled_map", Arc::clone(&named))]);
    let named_output = session.predicted_cartography_output("Old").unwrap();
    assert_eq!(
        named_output.extra_data, named,
        "an unchanged name leaves the map's user data intact"
    );
    let renamed = session.predicted_cartography_output("New").unwrap();
    assert_eq!(
        protocol::item_custom_name(&renamed.extra_data).as_deref(),
        Some("New")
    );
    let cleared = session.predicted_cartography_output("").unwrap();
    assert_eq!(protocol::item_custom_name(&cleared.extra_data), None);
    for output in [&renamed, &cleared] {
        assert_eq!(protocol::item_map_id(&output.extra_data), Some(MAP_ID));
    }
}

#[test]
fn cartography_falls_back_to_a_shapeless_recipe_when_multi_is_unavailable() {
    let empty: Arc<[u8]> = Arc::from([]);
    let session = cartography_session_with_body(
        cartography_body_with_multi(false),
        &[
            (12, "minecraft:filled_map", 0, Arc::clone(&empty)),
            (13, "minecraft:paper", 0, Arc::clone(&empty)),
        ],
    );
    let plan = session.cartography_plan().unwrap();
    assert_eq!(plan.mode, CartographyMode::BasicMap);
    assert_eq!(plan.recipe_network_id, 4097);
    assert!(
        session.predicted_screen_output(None).is_none(),
        "the plan a click takes is the only cartography preview"
    );
}

/// The native table pictures a server recipe by its result: a map that shows players, an empty
/// map, or no operation for anything else.
#[test]
fn a_shapeless_recipes_result_selects_its_mode() {
    use protocol::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };

    let filled_map = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == "minecraft:filled_map")
        .unwrap()
        .network_id;
    let plain: Arc<[u8]> = Arc::from([]);
    for (user_data, mode) in [
        (Vec::new(), CartographyMode::None),
        (player_map_extra().to_vec(), CartographyMode::LocatorMap),
    ] {
        let recipe = RecipeFixture {
            tag: "cartography_table".into(),
            net_id: 7,
            ..RecipeFixture::shapeless(
                "test:zoom",
                vec![
                    IngredientFixture::named("minecraft:filled_map", 0),
                    IngredientFixture::named("minecraft:paper", 0),
                ],
                vec![OutputFixture {
                    user_data,
                    ..OutputFixture::new(filled_map, 1)
                }],
            )
        };
        let session = open_cartography(
            CraftingDataFixture::clearing(vec![recipe]).update(),
            &[
                (12, "minecraft:filled_map", 0, Arc::clone(&plain)),
                (13, "minecraft:paper", 0, Arc::clone(&plain)),
            ],
        );
        let plan = session.cartography_plan().unwrap();
        assert_eq!(
            (plan.mode, plan.recipe_network_id, plan.output.network_id),
            (mode, 7, filled_map)
        );
    }
}

/// Item data marking a map as one that shows players.
fn player_map_extra() -> Arc<[u8]> {
    let name = b"map_display_players";
    let mut extra = vec![255, 255, 1, 10, 0, 0, 1, name.len() as u8, 0];
    extra.extend_from_slice(name);
    extra.extend_from_slice(&[1, 0]);
    extra.extend_from_slice(&[0; 8]);
    extra.into()
}

/// The vanilla table with one map and one modifier, the map in `map_slot`.
fn special_map_session(
    map_slot: u8,
    (map, metadata, extra): (&str, u32, &Arc<[u8]>),
    modifier: &str,
) -> InventorySession {
    let (map, modifier) = (format!("minecraft:{map}"), format!("minecraft:{modifier}"));
    cartography_session_with_body(
        cartography_body_with_multi(true),
        &[
            (map_slot, map.as_str(), metadata, Arc::clone(extra)),
            (25 - map_slot, modifier.as_str(), 0, Arc::from([])),
        ],
    )
}

/// The native table refuses these, so offering one would predict a craft the server rejects.
#[test]
fn cartography_refuses_locked_explorer_and_player_maps() {
    let plain: Arc<[u8]> = Arc::from([]);
    let players = player_map_extra();
    for (what, map, modifier) in [
        ("zoom locked", ("filled_map", 6, &plain), "paper"),
        ("zoom monument", ("filled_map", 3, &plain), "paper"),
        ("zoom mansion", ("filled_map", 4, &plain), "paper"),
        ("zoom treasure", ("filled_map", 5, &plain), "paper"),
        ("zoom later explorer", ("filled_map", 14, &plain), "paper"),
        ("lock locked", ("filled_map", 6, &plain), "glass_pane"),
        ("upgrade locked", ("filled_map", 6, &plain), "compass"),
        ("upgrade player", ("filled_map", 0, &players), "compass"),
        (
            "upgrade filled locator",
            ("filled_map", 2, &plain),
            "compass",
        ),
        ("upgrade locator", ("empty_map", 2, &plain), "compass"),
        ("upgrade marked", ("empty_map", 0, &players), "compass"),
    ] {
        for map_slot in [12, 13] {
            let session = special_map_session(map_slot, map, modifier);
            assert_eq!(session.cartography_plan(), None, "{what}");
            assert_eq!(session.cartography_mode(), CartographyMode::None, "{what}");
            assert_eq!(session.predicted_cartography_output("New"), None, "{what}");
        }
    }
}

/// The predicted upgrade already shows players, so it takes no second compass.
#[test]
fn an_upgraded_map_refuses_another_compass() {
    let named = named_map_extra("Old");
    let upgraded = special_map_session(12, ("filled_map", 0, &named), "compass")
        .predicted_cartography_output("Old")
        .unwrap();
    let extra = &upgraded.extra_data;
    assert!(protocol::item_map_displays_players(extra));
    assert_eq!(protocol::item_map_id(extra), Some(MAP_ID));
    assert_eq!(protocol::item_custom_name(extra).as_deref(), Some("Old"));
    assert_eq!(
        upgraded.nbt_digest,
        <[u8; 32]>::from(Sha256::digest(extra.as_ref()))
    );
    let again = special_map_session(12, ("filled_map", upgraded.metadata, extra), "compass");
    assert_eq!(again.cartography_plan(), None);
}

#[test]
fn cartography_still_offers_what_special_maps_allow() {
    use CartographyMode as Mode;

    let plain: Arc<[u8]> = Arc::from([]);
    let players = player_map_extra();
    for (map, modifier, mode, metadata) in [
        (("filled_map", 6, &plain), "empty_map", Mode::Clone, 6),
        (("filled_map", 4, &plain), "glass_pane", Mode::Lock, 6),
        (("filled_map", 4, &plain), "compass", Mode::LocatorMap, 4),
        (("filled_map", 2, &players), "paper", Mode::Extend, 2),
        (("filled_map", 0, &players), "glass_pane", Mode::Lock, 6),
    ] {
        let plan = special_map_session(12, map, modifier)
            .cartography_plan()
            .unwrap();
        assert_eq!(
            (plan.mode, plan.output.metadata),
            (mode, metadata),
            "{map:?} with {modifier}"
        );
    }
}

#[test]
fn replacing_recipes_while_the_book_is_closed_frees_the_old_batch() {
    let mut session = session();
    assert!(!session.book_recipes(false, false, 0, usize::MAX).is_empty());
    let old = session.screen_catalog().unwrap().recipe(2).unwrap();
    let revision = session.screen_catalog().unwrap().revision();
    // A new CraftingData arrives; nothing reads the book afterwards.
    session.crafting_authority.observe(
        1,
        2,
        &crate::InventoryAuthorityEvent::Inventory(InventoryEvent::Recipes(
            decode_recipe_update(&recipe_body()).unwrap(),
        )),
    );
    session.synchronize_crafting_frontier(1, Some((1, 0, Some(2))));
    session.crafting_authority.advance();
    assert_ne!(session.screen_catalog().unwrap().revision(), revision);
    assert_eq!(
        old.batch_owners(),
        1,
        "only this test still holds the replaced batch, so its budget credit can return"
    );
}

#[test]
fn cartography_matches_one_occupied_input_without_ignoring_the_other() {
    use protocol::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };

    let registry = protocol::vanilla_item_registry();
    let id = |name: &str| {
        registry
            .iter()
            .find(|entry| entry.identifier.as_ref() == name)
            .unwrap()
            .network_id
    };
    let paper = IngredientFixture::named("minecraft:paper", 0);
    let compass = IngredientFixture::named("minecraft:compass", 0);
    let recipe = |name, net_id, ingredients| RecipeFixture {
        tag: "cartography_table".into(),
        net_id,
        ..RecipeFixture::shapeless(
            name,
            ingredients,
            vec![OutputFixture::new(id("minecraft:empty_map"), 1)],
        )
    };
    let update = CraftingDataFixture::clearing(vec![
        recipe("test:map", 1, vec![paper.clone()]),
        recipe("test:locator", 2, vec![paper, compass]),
    ])
    .update();
    assert_eq!(update.skipped_screen_recipes(), 0);
    let mut session = session_with(update);
    session
        .ledger_mut()
        .apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
            container: protocol::ContainerIdentity::window(7),
            window_type: protocol::WINDOW_TYPE_CARTOGRAPHY,
            position: [0; 3],
            runtime_entity_id: -1,
        }));
    let paper = id("minecraft:paper");
    let compass = id("minecraft:compass");
    for (first, second, expected) in [
        (0, 0, None),
        (0, paper, Some(1)),
        (paper, 0, Some(1)),
        (paper, paper, None),
        (paper, i32::MAX, None),
        (paper, compass, Some(2)),
        (compass, paper, Some(2)),
    ] {
        for (slot, network_id) in [(12, first), (13, second)] {
            session
                .ledger_mut()
                .apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
                    identity: protocol::SlotIdentity {
                        container: protocol::ContainerIdentity::window(
                            protocol::UI_INVENTORY_WINDOW_ID,
                        ),
                        slot,
                    },
                    stack: NetworkItemStack {
                        network_id,
                        count: u16::from(network_id != 0),
                        stack_network_id: i32::from(slot),
                        ..NetworkItemStack::empty()
                    },
                    storage_item: None,
                }));
        }
        assert_eq!(
            session.active_screen_recipe(None).map(|recipe| recipe.id),
            expected,
            "inputs {first}, {second}"
        );
    }
}
