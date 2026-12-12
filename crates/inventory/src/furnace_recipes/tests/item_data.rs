//! Furnace results that differ only in their item data.

use super::*;

/// Item data giving a result the custom name `name`.
fn named_result(name: &str) -> Vec<u8> {
    ::protocol::edit_item_extra(
        &[],
        &::protocol::ItemNbtEdit {
            custom_name: Some(Some(name.to_owned())),
            ..Default::default()
        },
    )
    .unwrap()
    .to_vec()
}

/// A furnace fixture whose recipes smelt each named ingredient into item 3 with that item data.
fn named_results_fixture(recipes: Vec<(&str, Vec<u8>)>) -> InventorySession {
    let mut inventory = fixture(::protocol::WINDOW_TYPE_FURNACE);
    let update = CraftingDataFixture::clearing(
        recipes
            .into_iter()
            .enumerate()
            .map(|(index, (name, user_data))| {
                let mut output = OutputFixture::new(3, 1);
                output.user_data = user_data;
                RecipeFixture {
                    tag: "furnace".into(),
                    net_id: index as u32 + 1,
                    ..RecipeFixture::shapeless(
                        "",
                        vec![IngredientFixture::named(name, 0)],
                        vec![output],
                    )
                }
            })
            .collect(),
    )
    .update();
    inventory
        .enqueue_inventory_event(1, 2, InventoryEvent::Recipes(update))
        .unwrap();
    inventory.synchronize_crafting_frontier(1, Some((1, 0, Some(2))));
    inventory.drain_pending_inventory();
    inventory
}

fn result_name(recipe: &::protocol::ScreenRecipe) -> Option<String> {
    ::protocol::item_custom_name(&recipe.output.as_ref().unwrap().user_data.bytes())
        .map(|name| name.to_string())
}

/// Furnace results of one item that differ in item data, such as a server's custom name, are
/// listed separately; results with the same data still deduplicate.
#[test]
fn furnace_results_with_distinct_item_data_stay_separate() {
    let inventory = named_results_fixture(vec![
        ("minecraft:oak_log", named_result("Ember")),
        ("minecraft:birch_log", named_result("Cinder")),
        ("minecraft:raw_iron", named_result("Cinder")),
        ("minecraft:oak_log", Vec::new()),
    ]);
    let listed = inventory.furnace_recipes(false);
    let names = listed.iter().map(result_name).collect::<Vec<_>>();
    assert_eq!(names.len(), 3);
    for name in ["Ember", "Cinder"] {
        assert!(names.iter().any(|listed| listed.as_deref() == Some(name)));
    }
    assert!(names.contains(&None));
}

/// Choosing any result the book lists as one entry again deselects it: neither a shield's
/// blocking tick nor the order tags are sent in splits or distinguishes entries, and data
/// holding a NaN still names its own entry.
#[test]
fn furnace_selection_matches_every_result_its_entry_groups() {
    let shield = |tick: u8| [vec![0; 10], vec![tick; 8]].concat();
    let nan = [
        &[255, 255, 1, 10, 0, 0, 5, 1, 0, b'a'][..],
        &f32::NAN.to_le_bytes(),
        &[0; 9],
    ]
    .concat();
    let tagged =
        |fields: [[u8; 5]; 2]| [&[255, 255, 1, 10, 0, 0][..], &fields.concat(), &[0; 9]].concat();
    let (a, b) = ([1, 1, 0, b'a', 1], [1, 1, 0, b'b', 2]);
    for results in [
        [shield(1), shield(2)],
        [nan.clone(), nan],
        [tagged([a, b]), tagged([b, a])],
    ] {
        let [first, second] = results;
        let mut inventory = named_results_fixture(vec![
            ("minecraft:oak_log", first),
            ("minecraft:raw_iron", second),
        ]);
        assert_eq!(inventory.furnace_recipes(false).len(), 1);
        let recipes = inventory
            .screen_catalog()
            .unwrap()
            .screen_recipe_entries()
            .to_vec();
        assert_eq!(
            inventory.ledger_mut().begin_furnace_recipe(&recipes[0]),
            Ok(0)
        );
        assert!(inventory.ledger().furnace_result_selected(&recipes[1]));
    }
}

/// Choosing a differently named result of the same item selects it instead of deselecting.
#[test]
fn furnace_selection_switches_between_differently_named_results() {
    let mut inventory = named_results_fixture(vec![
        ("minecraft:oak_log", named_result("Ember")),
        ("minecraft:raw_iron", named_result("Cinder")),
    ]);
    let listed = inventory.furnace_recipes(false);
    let ember = listed
        .iter()
        .find(|recipe| result_name(recipe).as_deref() == Some("Ember"))
        .unwrap()
        .clone();
    let cinder = listed
        .iter()
        .find(|recipe| result_name(recipe).as_deref() == Some("Cinder"))
        .unwrap()
        .clone();
    for (chosen, other) in [(&ember, &cinder), (&cinder, &ember)] {
        assert_eq!(inventory.ledger_mut().begin_furnace_recipe(chosen), Ok(0));
        let ledger = inventory.ledger();
        assert!(ledger.furnace_result_selected(chosen));
        assert!(!ledger.furnace_result_selected(other));
        let selected = ledger.selected_furnace_result().unwrap();
        assert_eq!(
            ::protocol::item_custom_name(&selected.extra_data),
            ::protocol::item_custom_name(&chosen.output.as_ref().unwrap().user_data.bytes())
        );
        assert_eq!(
            ledger.furnace_ghost_stack(2).map(|stack| &stack.extra_data),
            Some(&selected.extra_data)
        );
    }
}
