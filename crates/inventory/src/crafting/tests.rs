use super::*;
use ::protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
};

/// The observed Realm bed recipe repeats metadata in the name and aux field.
#[test]
fn suffixed_recipe_bed_matches_the_shifted_workbench_grid() {
    let mut ingredients = vec![IngredientFixture::named("minecraft:white_wool:0", 0); 3];
    ingredients.extend(vec![IngredientFixture::tagged("minecraft:planks"); 3]);
    let bed = RecipeFixture::shaped(
        "bed_color_15",
        3,
        2,
        ingredients,
        vec![OutputFixture::new(421, 1)],
    );
    let catalog = catalog(vec![bed]);
    for offset in [0, 3] {
        let mut grid = [None; 9];
        grid[offset..offset + 3].fill(item("minecraft:white_wool"));
        grid[offset + 3..offset + 6].fill(item("minecraft:oak_planks"));
        let CraftGridMatch::Unique(recipe) = match_crafting_grid(&catalog, 3, &grid) else {
            panic!("the advertised white bed recipe must match at either row offset");
        };
        assert_eq!(recipe.output().network_id, 421);
        assert_eq!(recipe.output().aux, 0);
        assert_eq!(recipe.output().count, 1);
        assert_eq!(
            recipe.ingredient_views()[0].as_ref().unwrap().name.as_ref(),
            "minecraft:white_wool"
        );
    }
}

/// Removing a redundant suffix must retain exact color and wildcard semantics.
#[test]
fn suffixed_recipe_names_preserve_metadata_constraints() {
    for aux in [14, i32::from(protocol::RECIPE_ANY_AUX)] {
        let descriptor = IngredientFixture::named(&format!("minecraft:bed:{aux}"), aux);
        let recipe = RecipeFixture::shapeless(
            "test:bed_color",
            vec![descriptor],
            vec![OutputFixture::new(421, 1)],
        );
        let catalog = catalog(vec![recipe]);
        for metadata in [13, 14] {
            let mut bed = item("minecraft:bed");
            bed.as_mut().unwrap().metadata = metadata;
            let result = match_crafting_grid(&catalog, 2, &[bed, None, None, None]);
            assert_eq!(
                matches!(result, CraftGridMatch::Unique(_)),
                aux == i32::from(protocol::RECIPE_ANY_AUX) || metadata == 14
            );
        }
    }
}

/// Bedrock's item-ID parser lets a suffix in `0..=255` replace the descriptor
/// aux and keeps the descriptor aux for any other suffix.
#[test]
fn suffixed_recipe_names_resolve_aux_as_bedrock_does() {
    for (name, aux, expected) in [
        ("minecraft:white_wool:1", 0, 1),
        ("minecraft:white_wool:255", 0, 255),
        ("minecraft:white_wool:256", 3, 3),
        ("minecraft:white_wool:65536", 3, 3),
        ("minecraft:white_wool:-1", 3, 3),
        ("minecraft:white_wool:color", 3, 3),
        ("minecraft:white_wool::0", 3, 3),
        ("minecraft:white_wool:", 3, 3),
        ("minecraft:white_wool:2:9", 0, 2),
    ] {
        let catalog = catalog(vec![RecipeFixture::shapeless(
            "test:suffix",
            vec![IngredientFixture::named(name, aux)],
            vec![OutputFixture::new(421, 1)],
        )]);
        for metadata in [0, 1, 2, 3, 255] {
            let mut wool = item("minecraft:white_wool");
            wool.as_mut().unwrap().metadata = metadata;
            let result = match_crafting_grid(&catalog, 2, &[wool, None, None, None]);
            assert_eq!(
                matches!(result, CraftGridMatch::Unique(_)),
                metadata == expected,
                "{name} with aux {aux} against metadata {metadata}"
            );
        }
    }
}

/// Tags are not item IDs, so a metadata suffix leaves the tag unusable.
#[test]
fn suffixed_recipe_tags_are_not_admitted() {
    let mut input = IngredientFixture::named("minecraft:planks:0", 0);
    input.descriptor[0].0 = "item_tag".into();
    let catalog = catalog(vec![RecipeFixture::shapeless(
        "test:invalid",
        vec![input],
        vec![OutputFixture::new(421, 1)],
    )]);
    assert_eq!(catalog.crafting_recipes().count(), 0);
}

/// A cell without an item is empty whatever count the server writes beside it.
#[test]
fn shaped_recipes_keep_empty_cells_that_carry_a_count() {
    for count in [0, 1, 64] {
        let mut input = recipe(3, 3, false, &[Some("minecraft:oak_planks"); 9]);
        input.ingredients[4] = IngredientFixture {
            count,
            ..IngredientFixture::empty()
        };
        let catalog = catalog(vec![input]);
        let mut grid = [item("minecraft:oak_planks"); 9];
        assert_eq!(unique_id(match_crafting_grid(&catalog, 3, &grid)), None);
        grid[4] = None;
        assert_eq!(
            unique_id(match_crafting_grid(&catalog, 3, &grid)),
            Some(1),
            "empty cell with count {count}"
        );
    }
}

/// An empty edge is part of the recipe's extent, so it limits where the recipe fits.
#[test]
fn shaped_recipes_keep_their_empty_edges() {
    let oak = "minecraft:oak_planks";
    let catalog = catalog(vec![recipe(2, 1, false, &[Some(oak), None])]);
    for width in [2u8, 3] {
        for cell in 0..usize::from(width * width) {
            let mut grid = vec![None; usize::from(width * width)];
            grid[cell] = item(oak);
            let fits = cell % usize::from(width) < 2;
            assert_eq!(
                unique_id(match_crafting_grid(&catalog, width, &grid)),
                fits.then_some(1),
                "cell {cell} of a grid {width} wide"
            );
        }
    }
}

/// A recipe's declared size decides whether it needs the table, even when its edge is empty.
#[test]
fn personal_grid_refuses_recipes_declared_larger_than_it() {
    let oak = Some("minecraft:oak_planks");
    let row = [oak, oak, None];
    for (width, height, column) in [(3, 1, false), (1, 3, true)] {
        let catalog = catalog(vec![recipe(width, height, false, &row)]);
        let mut personal = [None; 4];
        let mut table = [None; 9];
        for cell in 0..2 {
            personal[if column { cell * 2 } else { cell }] = item("minecraft:oak_planks");
            table[if column { cell * 3 } else { cell }] = item("minecraft:oak_planks");
        }
        assert_eq!(
            unique_id(match_crafting_grid(&catalog, 2, &personal)),
            None,
            "{width}x{height} in the personal grid"
        );
        assert_eq!(
            unique_id(match_crafting_grid(&catalog, 3, &table)),
            Some(1),
            "{width}x{height} on the table"
        );
    }
}

/// Shapeless recipes have no cells to leave empty, so one stays unsupported.
#[test]
fn shapeless_recipes_with_an_empty_ingredient_are_not_admitted() {
    for count in [0, 1] {
        let mut input = recipe(0, 0, true, &[Some("minecraft:oak_planks"), None]);
        input.ingredients[1].count = count;
        assert_eq!(catalog(vec![input]).crafting_recipes().count(), 0);
    }
}

/// Encode an ingredient through the same descriptor grammar used on the wire.
fn named(name: Option<&str>) -> IngredientFixture {
    name.map_or_else(IngredientFixture::empty, |name| {
        IngredientFixture::named(name, 0)
    })
}

/// Build one wire recipe so matcher tests use public decoded data.
fn recipe(width: u8, height: u8, shapeless: bool, cells: &[Option<&str>]) -> RecipeFixture {
    let ingredients = cells.iter().copied().map(named).collect();
    let results = vec![OutputFixture::new(9, 1)];
    if shapeless {
        RecipeFixture::shapeless("test:recipe", ingredients, results)
    } else {
        RecipeFixture::shaped(
            "test:recipe",
            i32::from(width),
            i32::from(height),
            ingredients,
            results,
        )
    }
}

/// Admit fixture recipes through the actual protocol decoder and catalog.
fn catalog(recipes: Vec<RecipeFixture>) -> RecipeCatalog {
    let recipes = recipes
        .into_iter()
        .enumerate()
        .map(|(index, mut recipe)| {
            recipe.net_id = index as u32 + 1;
            recipe
        })
        .collect();
    let update = CraftingDataFixture::clearing(recipes).update();
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &update));
    catalog
}

/// Represents one ordinary ingredient descriptor.
fn item(identifier: &str) -> Option<CraftGridItem<'_>> {
    Some(CraftGridItem {
        identifier,
        metadata: 0,
        count: 1,
        tags: &[],
    })
}

/// Extract the chosen recipe identity for concise assertions.
fn unique_id(result: CraftGridMatch) -> Option<u32> {
    match result {
        CraftGridMatch::Unique(handle) => Some(handle.network_id()),
        _ => None,
    }
}

/// A shaped recipe matches anywhere its exact extent fits, never mirrored.
#[test]
fn shaped_recipes_translate_but_keep_orientation() {
    let catalog = catalog(vec![recipe(2, 1, false, &[Some("a:x"), Some("a:y")])]);
    let mut table = vec![None; 9];
    table[7] = item("a:x");
    table[8] = item("a:y");
    assert_eq!(unique_id(match_crafting_grid(&catalog, 3, &table)), Some(1));
    let mirrored = [item("a:y"), item("a:x"), None, None];
    assert!(matches!(
        match_crafting_grid(&catalog, 2, &mirrored),
        CraftGridMatch::NoMatch
    ));
}

/// A full 3x3 ring needs the table grid and every cell in place.
#[test]
fn three_by_three_recipes_need_the_table_grid() {
    let ring: Vec<Option<&str>> = (0..9)
        .map(|index| (index != 4).then_some("a:stone"))
        .collect();
    let catalog = catalog(vec![recipe(3, 3, false, &ring)]);
    let mut grid: Vec<_> = ring.iter().map(|cell| cell.and_then(item)).collect();
    assert_eq!(unique_id(match_crafting_grid(&catalog, 3, &grid)), Some(1));
    grid[4] = item("a:stone");
    assert!(matches!(
        match_crafting_grid(&catalog, 3, &grid),
        CraftGridMatch::NoMatch
    ));
    assert!(matches!(
        match_crafting_grid(&catalog, 2, &grid[..4]),
        CraftGridMatch::NoMatch
    ));
}

/// Shapeless recipes accept any placement but exactly their ingredients.
#[test]
fn shapeless_recipes_assign_each_cell_once() {
    let catalog = catalog(vec![recipe(0, 0, true, &[Some("a:x"), Some("a:y")])]);
    assert_eq!(
        unique_id(match_crafting_grid(
            &catalog,
            2,
            &[None, item("a:y"), item("a:x"), None]
        )),
        Some(1)
    );
    for grid in [
        [item("a:x"), item("a:x"), None, None],
        [item("a:x"), item("a:y"), item("a:y"), None],
        [item("a:x"), None, None, None],
    ] {
        assert!(matches!(
            match_crafting_grid(&catalog, 2, &grid),
            CraftGridMatch::NoMatch
        ));
    }
}

/// Unknown tags and wrong metadata cannot match.
#[test]
fn tags_and_metadata_fail_closed() {
    let mut unknown = recipe(1, 1, false, &[Some("custom:unknown_tag")]);
    unknown.ingredients[0].descriptor[0].0 = "item_tag".into();
    let catalog_with_tag = catalog(vec![unknown]);
    assert!(matches!(
        match_crafting_grid(
            &catalog_with_tag,
            2,
            &[item("custom:unknown_tag"), None, None, None]
        ),
        CraftGridMatch::NoMatch
    ));
    let declared = [std::sync::Arc::from("custom:unknown_tag")];
    let mut member = item("custom:thing");
    member.as_mut().unwrap().tags = &declared;
    assert!(matches!(
        match_crafting_grid(&catalog_with_tag, 2, &[member, None, None, None]),
        CraftGridMatch::Unique(_)
    ));
    let single = catalog(vec![recipe(1, 1, false, &[Some("a:x")])]);
    let mut variant = item("a:x");
    variant.as_mut().unwrap().metadata = 1;
    assert!(matches!(
        match_crafting_grid(&single, 2, &[variant, None, None, None]),
        CraftGridMatch::NoMatch
    ));
    assert!(matches!(
        match_crafting_grid(
            &RecipeCatalog::default(),
            2,
            &[item("a:x"), None, None, None]
        ),
        CraftGridMatch::Unavailable
    ));
}

/// Metadata 32767 accepts any variant, as real crafting data uses it for
/// most ingredients (torch: coal@32767 over stick@32767).
#[test]
fn any_metadata_ingredients_accept_every_variant() {
    let mut torch = recipe(
        1,
        2,
        false,
        &[Some("minecraft:coal"), Some("minecraft:stick")],
    );
    for ingredient in &mut torch.ingredients {
        ingredient.aux = i32::from(::protocol::RECIPE_ANY_AUX);
    }
    let catalog = catalog(vec![torch]);
    let mut coal = item("minecraft:coal");
    coal.as_mut().unwrap().metadata = 1;
    assert_eq!(
        unique_id(match_crafting_grid(
            &catalog,
            2,
            &[coal, None, item("minecraft:stick"), None]
        )),
        Some(1)
    );
}

/// A symmetric recipe also matches its horizontal mirror; an asymmetric one
/// only as written.
#[test]
fn mirror_flag_allows_the_horizontal_mirror_only() {
    let hoe = [
        Some("a:head"),
        Some("a:head"),
        None,
        Some("a:stick"),
        None,
        Some("a:stick"),
    ];
    let mirrored: Vec<_> = [
        item("a:head"),
        item("a:head"),
        None,
        item("a:stick"),
        None,
        None,
        item("a:stick"),
        None,
        None,
    ]
    .into();
    let fixed = catalog(vec![recipe(2, 3, false, &hoe)]);
    assert!(matches!(
        match_crafting_grid(&fixed, 3, &mirrored),
        CraftGridMatch::NoMatch
    ));
    let mut symmetric = recipe(2, 3, false, &hoe);
    symmetric.assume_symmetry = true;
    let catalog = catalog(vec![symmetric]);
    assert_eq!(
        unique_id(match_crafting_grid(&catalog, 3, &mirrored)),
        Some(1)
    );
}

/// Among matches, the lowest priority wins even with a different output.
#[test]
fn lowest_priority_wins_among_matches() {
    let mut generic = recipe(1, 1, false, &[Some("a:x")]);
    generic.recipe_id = "test:b".into();
    generic.priority = -1;
    let mut specific = recipe(0, 0, true, &[Some("a:x")]);
    specific.recipe_id = "test:a".into();
    specific.priority = 2;
    specific.results[0].network_id = 10;
    let catalog = catalog(vec![specific, generic]);
    assert_eq!(
        unique_id(match_crafting_grid(
            &catalog,
            2,
            &[item("a:x"), None, None, None]
        )),
        Some(2)
    );
}

/// Tied recipes craft the first recipe ID, whatever their shape, results or network IDs.
#[test]
fn tied_recipes_craft_the_first_recipe_id() {
    let grid = [None, item("a:log"), None, None];
    let single = recipe(1, 1, false, &[Some("a:log")]);
    let wide = recipe(2, 1, false, &[Some("a:log"), None]);
    let shapeless = recipe(0, 0, true, &[Some("a:log")]);
    for (first, second) in [
        (&single, &wide),
        (&wide, &single),
        (&single, &shapeless),
        (&shapeless, &single),
    ] {
        let (mut first, mut second) = (first.clone(), second.clone());
        first.recipe_id = "test:a".into();
        second.recipe_id = "test:b".into();
        second.results = vec![OutputFixture::new(10, 1), OutputFixture::new(11, 1)];
        let ahead = catalog(vec![first.clone(), second.clone()]);
        assert_eq!(unique_id(match_crafting_grid(&ahead, 2, &grid)), Some(1));
        let behind = catalog(vec![second, first]);
        assert_eq!(unique_id(match_crafting_grid(&behind, 2, &grid)), Some(2));
    }
}

/// Recipe IDs compare byte by byte, and only between equal priorities.
#[test]
fn tied_recipe_ids_compare_in_byte_order_after_priority() {
    let grid = [item("a:x"), None, None, None];
    let tied = |recipe_id: &str, priority| RecipeFixture {
        recipe_id: recipe_id.into(),
        priority,
        ..recipe(1, 1, false, &[Some("a:x")])
    };
    for (winner, loser) in [
        (("test:Z", 0), ("test:a", 0)),
        (("test:10", 0), ("test:9", 0)),
        (("test:a", 0), ("test:a_b", 0)),
        (("a:z", 0), ("b:a", 0)),
        (("test:b", 0), ("test:a", 1)),
    ] {
        let catalog = catalog(vec![tied(loser.0, loser.1), tied(winner.0, winner.1)]);
        assert_eq!(
            unique_id(match_crafting_grid(&catalog, 2, &grid)),
            Some(2),
            "{winner:?} before {loser:?}"
        );
    }
}

/// Binary recipe IDs, which need not be UTF-8, compare by their raw bytes too.
#[test]
fn tied_binary_recipe_ids_compare_in_byte_order() {
    let grid = [item("a:x"), None, None, None];
    let tied = |recipe_id: [u8; 4]| RecipeFixture {
        recipe_id: recipe_id.into(),
        ..recipe(1, 1, false, &[Some("a:x")])
    };
    for (winner, loser) in [
        ([0, 0, 0, 0x7f], [0, 0, 0, 0x80]),
        ([0, 0, 0, 0x80], [0, 0, 0, 0x81]),
        ([0, 0, 0, 0xff], [0, 0, 1, 0]),
    ] {
        let catalog = catalog(vec![tied(loser), tied(winner)]);
        assert_eq!(
            unique_id(match_crafting_grid(&catalog, 2, &grid)),
            Some(2),
            "{winner:?} before {loser:?}"
        );
    }
}

/// Vanilla tag membership comes from the pinned table.
#[test]
fn vanilla_tags_match_their_members_only() {
    let mut sticks = recipe(
        1,
        2,
        false,
        &[Some("minecraft:planks"), Some("minecraft:planks")],
    );
    for ingredient in &mut sticks.ingredients {
        ingredient.descriptor[0].0 = "item_tag".into();
    }
    let catalog = catalog(vec![sticks]);
    let planks = [
        item("minecraft:oak_planks"),
        None,
        item("minecraft:birch_planks"),
        None,
    ];
    assert_eq!(
        unique_id(match_crafting_grid(&catalog, 2, &planks)),
        Some(1)
    );
    let logs = [
        item("minecraft:oak_log"),
        None,
        item("minecraft:oak_log"),
        None,
    ];
    assert!(matches!(
        match_crafting_grid(&catalog, 2, &logs),
        CraftGridMatch::NoMatch
    ));
}
