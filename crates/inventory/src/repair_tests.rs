//! Combining two damaged copies of one item in the crafting grid through the server's
//! item-repair recipe.

use protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture, StackActionObservation,
    multi_recipe_update, stack_request_actions,
};
use protocol::{
    ContainerIdentity, ContainerOpenEvent, InventoryAuthority, InventoryContentEvent,
    InventoryEvent, ItemNbtEdit, ItemRegistryEvent, NetworkItemStack,
};
use sha2::{Digest, Sha256};

use crate::{CraftGridMatch, InventorySession};

/// The server's network id for the item-repair multi recipe in these tests.
const REPAIR_RECIPE_ID: u32 = 77;

/// A registry holding a bow and a shield (damageable items) and a stick (which is not).
fn registry() -> ItemRegistryEvent {
    let entries = protocol::vanilla_item_registry();
    ItemRegistryEvent {
        entries: ["minecraft:bow", "minecraft:stick", "minecraft:shield"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                let mut entry = entries
                    .iter()
                    .find(|entry| entry.identifier.as_ref() == name)
                    .unwrap_or_else(|| panic!("{name} is a vanilla item"))
                    .clone();
                entry.network_id = index as i32 + 1;
                entry
            })
            .collect::<Vec<_>>()
            .into(),
    }
}

/// A stack of one `network_id` carrying `damage` and a stable server identity.
fn item(
    network_id: i32,
    stack_id: i32,
    damage: Option<i32>,
    extra: ItemNbtEdit,
) -> NetworkItemStack {
    let extra_data = protocol::edit_item_extra(&[0; 10], &ItemNbtEdit { damage, ..extra }).unwrap();
    NetworkItemStack {
        network_id,
        count: 1,
        stack_network_id: stack_id,
        nbt_digest: Sha256::digest(&extra_data).into(),
        extra_data,
        ..NetworkItemStack::empty()
    }
}

/// Opens the personal 2x2 grid with `cells` in its slots over a loaded recipe catalog, which
/// holds the repair recipe when `advertised`.
fn session_with(cells: [NetworkItemStack; 4], advertised: bool) -> InventorySession {
    session_with_registry(cells, advertised, registry())
}

/// [`session_with`] over an explicit item registry.
fn session_with_registry(
    cells: [NetworkItemStack; 4],
    advertised: bool,
    registry: ItemRegistryEvent,
) -> InventorySession {
    let mut session = InventorySession::new(1);
    session.publish_bootstrap_inventory(
        Some(registry),
        InventoryEvent::Authority(InventoryAuthority::Server),
    );
    session.publish_crafting_rules_bootstrap(Default::default());
    let ledger = session.ledger_mut();
    assert!(ledger.request_personal_open(42));
    assert!(ledger.mark_transport_enqueued(0));
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(2),
        window_type: crate::inventory_ledger::PERSONAL_INVENTORY_WINDOW_TYPE,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
    let first = session.ledger().crafting_grid().slots().next().unwrap();
    let mut slots = vec![NetworkItemStack::empty(); protocol::UI_SLOT_COUNT];
    for (offset, stack) in cells.into_iter().enumerate() {
        slots[usize::from(first) + offset] = stack;
    }
    session
        .ledger_mut()
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slots: slots.into(),
            storage_item: Default::default(),
        }));
    let recipes = if advertised {
        multi_recipe_update(1, REPAIR_RECIPE_ID)
    } else {
        CraftingDataFixture::clearing(Vec::new()).update()
    };
    session
        .enqueue_inventory_event(1, 1, InventoryEvent::Recipes(recipes))
        .unwrap();
    session.synchronize_crafting_frontier(1, Some((1, 0, Some(1))));
    session.drain_pending_inventory();
    session
}

/// Two bows in the first grid cells, with these damages.
fn bows(first: Option<i32>, second: Option<i32>) -> [NetworkItemStack; 4] {
    [
        item(1, 101, first, Default::default()),
        item(1, 102, second, Default::default()),
        NetworkItemStack::empty(),
        NetworkItemStack::empty(),
    ]
}

/// Reads the repaired copy's damage from a matched repair.
fn repaired_damage(matched: &CraftGridMatch) -> Option<u32> {
    let CraftGridMatch::Special(recipe) = matched else {
        return None;
    };
    protocol::item_stack_damage(recipe.output())
}

/// Asserts the loaded catalog makes nothing of the grid.
fn assert_makes_nothing(session: &InventorySession) {
    let matched = session.crafting_match();
    assert!(matches!(matched, CraftGridMatch::NoMatch), "{matched:?}");
}

#[test]
fn two_damaged_copies_combine_into_one_with_merged_durability() {
    let session = session_with(bows(Some(300), Some(350)), true);
    let matched = session.crafting_match();
    let max = 384;
    // Remaining 84 + 34 plus the repair bonus.
    let expected = max - (84 + 34 + max * 5 / 100);
    assert_eq!(repaired_damage(&matched), Some(expected), "{matched:?}");
    let CraftGridMatch::Special(recipe) = matched else {
        unreachable!()
    };
    assert_eq!(recipe.output().count, 1);
    assert_eq!(recipe.output().network_id, 1);
}

#[test]
fn the_repaired_copy_is_a_fresh_stack_holding_only_its_damage() {
    let worked = ItemNbtEdit {
        repair_cost: Some(3),
        ..Default::default()
    };
    let session = session_with(
        [
            item(1, 101, Some(300), worked.clone()),
            item(1, 102, Some(350), worked),
            NetworkItemStack::empty(),
            NetworkItemStack::empty(),
        ],
        true,
    );
    let CraftGridMatch::Special(recipe) = session.crafting_match() else {
        panic!("two damaged bows repair");
    };
    let expected = protocol::edit_item_extra(
        &[0; 10],
        &ItemNbtEdit {
            damage: protocol::item_stack_damage(recipe.output()).map(|damage| damage as i32),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(recipe.output().extra_data, expected);
}

#[test]
fn a_repaired_shield_keeps_the_blocking_tick_field() {
    let shield = |stack_id, damage| {
        let mut stack = item(3, stack_id, None, Default::default());
        stack.extra_data = shield_extra(damage, 9);
        stack.nbt_digest = Sha256::digest(&stack.extra_data).into();
        stack
    };
    let session = session_with(
        [
            shield(101, 300),
            shield(102, 320),
            NetworkItemStack::empty(),
            NetworkItemStack::empty(),
        ],
        true,
    );
    let CraftGridMatch::Special(recipe) = session.crafting_match() else {
        panic!("two damaged shields repair");
    };
    let damage = protocol::item_stack_damage(recipe.output()).unwrap();
    assert_eq!(recipe.output().extra_data, shield_extra(damage as i32, 0));
}

/// A shield's user data: its damage, no restrictions, and the trailing blocking tick.
fn shield_extra(damage: i32, blocking_tick: i64) -> std::sync::Arc<[u8]> {
    let base = protocol::RecipeOutputData::Shield { blocking_tick }.bytes();
    let edit = ItemNbtEdit {
        damage: Some(damage),
        ..Default::default()
    };
    protocol::edit_item_extra(&base, &edit).unwrap()
}

#[test]
fn items_declaring_their_own_repair_rules_are_left_to_the_server() {
    let mut registry = registry();
    let mut entries = registry.entries.to_vec();
    entries[0].components = Some(std::sync::Arc::new(protocol::ItemComponents {
        repairable_declared: true,
        ..Default::default()
    }));
    registry.entries = entries.into();
    let session = session_with_registry(bows(Some(300), Some(350)), true, registry);
    assert_makes_nothing(&session);
}

#[test]
fn ids_sharing_one_item_name_do_not_combine_in_either_order() {
    let mut registry = registry();
    let mut entries = registry.entries.to_vec();
    let mut alias = entries[0].clone();
    alias.network_id = 4;
    alias.components = Some(std::sync::Arc::new(protocol::ItemComponents {
        repairable_declared: true,
        ..Default::default()
    }));
    entries.push(alias);
    registry.entries = entries.into();
    let mut cells = bows(Some(300), Some(350));
    cells[1].network_id = 4;
    for _ in 0..2 {
        assert_makes_nothing(&session_with_registry(
            cells.clone(),
            true,
            registry.clone(),
        ));
        cells.swap(0, 1);
    }
}

#[test]
fn a_copy_without_a_damage_tag_counts_as_undamaged() {
    let session = session_with(bows(Some(100), None), true);
    let matched = session.crafting_match();
    assert_eq!(repaired_damage(&matched), Some(0), "{matched:?}");
}

#[test]
fn damage_past_the_maximum_counts_as_fully_worn() {
    let session = session_with(bows(Some(1000), Some(1000)), true);
    let matched = session.crafting_match();
    assert_eq!(repaired_damage(&matched), Some(384 - 19), "{matched:?}");
}

#[test]
fn two_undamaged_copies_make_nothing() {
    let session = session_with(bows(None, Some(0)), true);
    assert_makes_nothing(&session);
}

#[test]
fn nothing_combines_without_the_servers_repair_recipe() {
    let session = session_with(bows(Some(10), Some(20)), false);
    assert_makes_nothing(&session);
}

#[test]
fn copies_with_different_metadata_do_not_combine() {
    let mut cells = bows(Some(10), Some(20));
    cells[1].metadata = 1;
    assert_makes_nothing(&session_with(cells, true));
}

#[test]
fn different_items_and_items_that_cannot_wear_do_not_combine() {
    let mut cells = bows(Some(10), Some(20));
    cells[1] = item(2, 102, Some(20), Default::default());
    let session = session_with(cells, true);
    assert_makes_nothing(&session);
    let sticks = [
        item(2, 101, Some(5), Default::default()),
        item(2, 102, Some(5), Default::default()),
        NetworkItemStack::empty(),
        NetworkItemStack::empty(),
    ];
    let session = session_with(sticks, true);
    assert_makes_nothing(&session);
}

#[test]
fn a_third_item_in_the_grid_blocks_the_combination() {
    let mut cells = bows(Some(10), Some(20));
    cells[2] = item(2, 103, None, Default::default());
    let session = session_with(cells, true);
    assert_makes_nothing(&session);
}

#[test]
fn enchanted_or_renamed_copies_are_left_to_the_server() {
    for extra in [
        ItemNbtEdit {
            enchantments: Some(vec![(17, 1)]),
            ..Default::default()
        },
        ItemNbtEdit {
            custom_name: Some(Some("Named".to_owned())),
            ..Default::default()
        },
    ] {
        let mut cells = bows(Some(10), Some(20));
        cells[0] = item(1, 101, Some(10), extra);
        let session = session_with(cells, true);
        assert_makes_nothing(&session);
    }
}

#[test]
fn trimmed_or_unbreakable_copies_are_left_to_the_server() {
    let trim = render_api::ItemTrim {
        material: "minecraft:gold".into(),
        pattern: "minecraft:coast".into(),
    };
    let trimmed = protocol::apply_item_trim(&[0; 10], &trim).unwrap();
    let mut unbreakable = vec![0xff, 0xff, 1, 10, 0, 0, 1, 11, 0];
    unbreakable.extend_from_slice(b"Unbreakable");
    unbreakable.extend_from_slice(&[1, 0]);
    unbreakable.extend_from_slice(&[0; 8]);
    for base in [trimmed, unbreakable.into()] {
        let edit = ItemNbtEdit {
            damage: Some(10),
            ..Default::default()
        };
        let mut cells = bows(Some(10), Some(20));
        cells[0].extra_data = protocol::edit_item_extra(&base, &edit).unwrap();
        cells[0].nbt_digest = Sha256::digest(&cells[0].extra_data).into();
        assert_makes_nothing(&session_with(cells, true));
    }
}

#[test]
fn taking_the_result_consumes_both_copies_with_the_repair_recipe() {
    let mut session = session_with(bows(Some(300), Some(350)), true);
    session
        .begin_crafting()
        .unwrap_or_else(|error| panic!("the repair request is admitted: {error:?}"));
    let ledger = session.ledger();
    assert_eq!(ledger.pending_request_count(), 1);
    // Both copies leave the grid and the repaired copy waits on the cursor.
    let first = ledger.crafting_grid().slots().next().unwrap();
    for offset in 0..2u8 {
        assert!(
            ledger
                .target_stack(crate::inventory_ledger::InventoryTarget::Craft(
                    first + offset
                ))
                .is_none_or(|stack| stack.count == 0),
            "slot {offset} still holds a copy"
        );
    }
    let cursor = ledger.cursor_stack().expect("the repaired copy is held");
    assert_eq!(cursor.network_id, 1);
    let (packet, _) = ledger
        .pending_batch()
        .unwrap()
        .expect("the request is sent");
    let actions = stack_request_actions(&packet).expect("an item stack request");
    assert!(actions.contains(&StackActionObservation::CraftRecipe {
        recipe_network_id: REPAIR_RECIPE_ID
    }));
    let mut consumed: Vec<_> = actions
        .iter()
        .filter_map(|action| match action {
            StackActionObservation::Consume { amount: 1, source } => Some(source.stack_network_id),
            _ => None,
        })
        .collect();
    consumed.sort_unstable();
    assert_eq!(consumed, [101, 102]);
}

#[test]
fn a_matching_server_recipe_takes_precedence_over_repair() {
    let mut session = session_with(bows(Some(300), Some(350)), true);
    session
        .enqueue_inventory_event(
            1,
            2,
            InventoryEvent::Recipes(
                CraftingDataFixture {
                    recipes: vec![RecipeFixture {
                        net_id: 5,
                        ..RecipeFixture::shapeless(
                            "two_bows_to_stick",
                            vec![IngredientFixture::named("minecraft:bow", 0); 2],
                            vec![OutputFixture::new(2, 1)],
                        )
                    }],
                    ..Default::default()
                }
                .update(),
            ),
        )
        .unwrap();
    session.synchronize_crafting_frontier(1, Some((1, 0, Some(2))));
    session.drain_pending_inventory();
    let matched = session.crafting_match();
    assert!(matches!(matched, CraftGridMatch::Unique(_)), "{matched:?}");
}
