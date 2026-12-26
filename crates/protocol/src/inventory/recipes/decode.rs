use super::{
    brewing::BrewingMix,
    budget::{Credits, MAX_UPDATE_BYTES},
    crafting::RecipeOutput,
    grammar,
    identity::{RecipeIdentity, RecipeUnlockingContext},
    model::{Batch, Ingredient, MAX_INGREDIENTS, Output, Recipe, RecipeUpdate, Record},
    reader::{Reader, Refusal},
    screen::{BrewingRecipe, MultiRecipe, ScreenIngredient, ScreenRecipe, ScreenRecipes},
};
use std::{mem::size_of, sync::Arc};

pub(super) fn decode(body: &[u8]) -> Result<RecipeUpdate, super::super::InventoryPacketError> {
    decode_with_credits(body, &Credits::shared())
}

/// Admits the complete update under the supplied shared allocation owner.
pub(super) fn decode_with_credits(
    body: &[u8],
    credits: &Arc<Credits>,
) -> Result<RecipeUpdate, super::super::InventoryPacketError> {
    let parse = || -> Result<RecipeUpdate, Refusal> {
        let mut reader = Reader::new(body)?;
        let mut retained_names = 0usize;
        let mut screen_count = 0usize;
        let mut screen_names = 0usize;
        let mut multi_count = 0usize;
        let mut brewing_count = 0usize;
        let mut screen_brewing_count = 0usize;
        let mut record_count = 0usize;
        let mut recipe_count = 0usize;
        let mut identities_count = 0usize;
        let mut extra_outputs = 0usize;
        let (clear, _) = grammar::walk(
            &mut reader,
            |_, candidate, identity| {
                record_count += 1;
                recipe_count += usize::from(candidate.is_some());
                identities_count += usize::from(identity.is_some());
                retained_names += candidate.as_ref().map_or(0, |candidate| {
                    candidate
                        .ingredients
                        .iter()
                        .filter(|item| item.count > 0)
                        .count()
                });
                extra_outputs += candidate.map_or(0, |candidate| candidate.extra.len());
                Ok(())
            },
            |item| {
                match item {
                    grammar::ScreenItem::Recipe(record) => {
                        screen_count += 1;
                        screen_names += record.len;
                    }
                    grammar::ScreenItem::Multi { .. } => multi_count += 1,
                    grammar::ScreenItem::Brewing(_) => screen_brewing_count += 1,
                    grammar::ScreenItem::Skipped => {}
                }
                Ok(())
            },
            |_| {
                brewing_count += 1;
                Ok(())
            },
        )?;
        // Station names and ingredient slices each have two Arc counters plus
        // allocation overhead. The reader charges the string payload separately.
        const STATION_ALLOCATION: usize = 2 * size_of::<usize>() + 16;
        let charge = record_count
            .checked_mul(size_of::<Record>())
            .and_then(|n| n.checked_add(recipe_count.checked_mul(size_of::<Recipe>())?))
            .and_then(|n| n.checked_add(retained_names.checked_mul(128)?))
            .and_then(|n| n.checked_add(extra_outputs.checked_mul(size_of::<Output>() + 16)?))
            .and_then(|n| {
                n.checked_add(
                    screen_names.checked_mul(size_of::<ScreenIngredient>() + STATION_ALLOCATION)?,
                )
            })
            .and_then(|n| {
                n.checked_add(
                    screen_count.checked_mul(size_of::<ScreenRecipe>() + STATION_ALLOCATION)?,
                )
            })
            .and_then(|n| n.checked_add(multi_count.checked_mul(size_of::<MultiRecipe>())?))
            .and_then(|n| n.checked_add(brewing_count.checked_mul(size_of::<BrewingMix>())?))
            .and_then(|n| {
                n.checked_add(screen_brewing_count.checked_mul(size_of::<BrewingRecipe>())?)
            })
            .and_then(|n| {
                n.checked_add(identities_count.checked_mul(size_of::<RecipeIdentity>() + 64)?)
            })
            .and_then(|n| n.checked_add(reader.string_bytes()))
            .and_then(|n| n.checked_add(reader.copied_item_data))
            .and_then(|n| n.checked_add(512))
            .ok_or(Refusal::Policy)?;
        if charge > MAX_UPDATE_BYTES {
            return Err(Refusal::Policy);
        }
        let permit = credits.reserve(charge).ok_or(Refusal::Policy)?;
        let mut records = Vec::new();
        records
            .try_reserve_exact(record_count)
            .map_err(|_| Refusal::Policy)?;
        let mut reader = Reader::new(body)?;
        let mut brewing = Vec::new();
        brewing
            .try_reserve_exact(brewing_count)
            .map_err(|_| Refusal::Policy)?;
        let mut identities = Vec::new();
        identities
            .try_reserve_exact(identities_count)
            .map_err(|_| Refusal::Policy)?;
        let mut screens = ScreenRecipes::default();
        screens
            .recipes
            .try_reserve_exact(screen_count)
            .map_err(|_| Refusal::Policy)?;
        screens
            .multi
            .try_reserve_exact(multi_count)
            .map_err(|_| Refusal::Policy)?;
        screens
            .brewing
            .try_reserve_exact(screen_brewing_count)
            .map_err(|_| Refusal::Policy)?;
        grammar::walk(
            &mut reader,
            |id, candidate, identity| {
                let identity_index = if let Some(identity) = identity {
                    let index = u32::try_from(identities.len()).map_err(|_| Refusal::Policy)?;
                    identities.push(RecipeIdentity {
                        name: owned_bytes(identity.name)?,
                        tag: owned_text(identity.tag)?,
                        context: RecipeUnlockingContext::from_index(identity.context),
                        network_id: id,
                    });
                    Some(index)
                } else {
                    None
                };
                let recipe = if let Some(candidate) = candidate {
                    let mut ingredients: [Option<Ingredient>; MAX_INGREDIENTS] =
                        std::array::from_fn(|_| None);
                    for (index, item) in candidate.ingredients.into_iter().enumerate() {
                        if item.count == 0 {
                            continue;
                        }
                        let mut name = String::new();
                        name.try_reserve_exact(item.name.len())
                            .map_err(|_| Refusal::Policy)?;
                        name.push_str(item.name);
                        ingredients[index] = Some(Ingredient {
                            name,
                            tag: item.tag,
                            aux: item.aux as u16,
                            count: item.count as u8,
                        });
                    }
                    Some(Box::new(Recipe {
                        width: candidate.width,
                        height: candidate.height,
                        shapeless: candidate.shapeless,
                        mirror: candidate.mirror,
                        priority: candidate.priority,
                        ingredients,
                        output: candidate.output.owned()?,
                        extra_outputs: candidate.extra.read()?.into_boxed_slice(),
                    }))
                } else {
                    None
                };
                records.push(Record {
                    id,
                    recipe,
                    identity_index,
                });
                Ok(())
            },
            |item| {
                match item {
                    grammar::ScreenItem::Skipped => screens.skipped += 1,
                    grammar::ScreenItem::Brewing(recipe) => screens.brewing.push(recipe),
                    grammar::ScreenItem::Multi { uuid, id } => {
                        screens.multi.push(MultiRecipe { uuid, id })
                    }
                    grammar::ScreenItem::Recipe(record) => {
                        let mut ingredients = Vec::new();
                        ingredients
                            .try_reserve_exact(record.len)
                            .map_err(|_| Refusal::Policy)?;
                        ingredients.extend(record.ingredients[..record.len].iter().map(|item| {
                            ScreenIngredient {
                                name: Arc::from(item.name),
                                tag: item.tag,
                                aux: item.aux as u16,
                            }
                        }));
                        screens.recipes.push(ScreenRecipe {
                            id: record.id,
                            kind: record.kind,
                            ingredients: ingredients.into(),
                            output: record.output.map(|output| output.owned()).transpose()?.map(
                                |output| RecipeOutput {
                                    network_id: output.id,
                                    aux: output.aux,
                                    count: output.count,
                                    block_runtime_id: output.block,
                                    user_data: output.user_data,
                                },
                            ),
                        });
                    }
                }
                Ok(())
            },
            |mix| {
                brewing.push(mix);
                Ok(())
            },
        )?;
        records.sort_unstable_by_key(|record| record.id);
        // Ambiguous duplicates are tombstones, independent of arrival order.
        let mut duplicates = Vec::new();
        let mut output = 0;
        let mut input = 0;
        while input < records.len() {
            let id = records[input].id;
            let mut end = input + 1;
            while end < records.len() && records[end].id == id {
                end += 1;
            }
            if end != input + 1 {
                records[input].recipe = None;
                duplicates.push(id);
            }
            records.swap(output, input);
            output += 1;
            input = end;
        }
        records.truncate(output);
        screens.recipes.sort_unstable_by_key(|recipe| recipe.id);
        screens.multi.sort_unstable_by_key(|recipe| recipe.id);
        // Duplicates across all families invalidate every view of that ID.
        let mut duplicate = 0;
        screens.recipes.retain(|recipe| {
            while duplicate < duplicates.len() && duplicates[duplicate] < recipe.id {
                duplicate += 1;
            }
            duplicate == duplicates.len() || duplicates[duplicate] != recipe.id
        });
        duplicate = 0;
        screens.multi.retain(|recipe| {
            while duplicate < duplicates.len() && duplicates[duplicate] < recipe.id {
                duplicate += 1;
            }
            duplicate == duplicates.len() || duplicates[duplicate] != recipe.id
        });
        Ok(RecipeUpdate {
            batch: Some(Arc::new(Batch {
                records,
                identities,
                screen: Arc::new(screens),
                brewing,
                clear,
                _permit: permit,
            })),
        })
    };
    match parse() {
        Ok(update) => Ok(update),
        Err(Refusal::Policy) => Ok(RecipeUpdate::unavailable()),
        Err(Refusal::Wire) => Err(super::super::InventoryPacketError::MalformedWire),
    }
}

/// Copies text only after the complete decoded batch has reserved its allocation credit.
fn owned_text(value: &str) -> Result<String, Refusal> {
    let mut text = String::new();
    text.try_reserve_exact(value.len())
        .map_err(|_| Refusal::Policy)?;
    text.push_str(value);
    Ok(text)
}

/// Copies bytes under the same reserved credit as [`owned_text`].
fn owned_bytes(value: &[u8]) -> Result<Vec<u8>, Refusal> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(value.len())
        .map_err(|_| Refusal::Policy)?;
    bytes.extend_from_slice(value);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };

    /// Item data a decoded recipe copies, on any of its results, holds credit for its bytes;
    /// plain and shield envelopes are not copied and hold none.
    #[test]
    fn retained_result_data_is_charged() {
        let data = crate::edit_item_extra(
            &[],
            &crate::ItemNbtEdit {
                custom_name: Some(Some("Block of Sapphire".into())),
                ..Default::default()
            },
        )
        .unwrap();
        let used = |tag: &str, results: usize, user_data: &[u8]| {
            let owner = Credits::isolated(65536);
            let output = OutputFixture {
                user_data: user_data.to_vec(),
                ..OutputFixture::new(9, 1)
            };
            let recipe = RecipeFixture {
                tag: tag.into(),
                net_id: 1,
                ..RecipeFixture::shapeless(
                    "test:named",
                    vec![IngredientFixture::named("minecraft:stone", 0)],
                    vec![output; results],
                )
            };
            let body = CraftingDataFixture::clearing(vec![recipe]).encode();
            let update = decode_with_credits(&body, &owner).unwrap();
            assert!(!update.is_unavailable());
            owner.used()
        };
        for (tag, results) in [("crafting_table", 1), ("crafting_table", 2), ("furnace", 1)] {
            let plain = used(tag, results, &[]);
            assert!(
                used(tag, results, &data) >= plain + results * data.len(),
                "{tag} with {results} results"
            );
            for uncopied in [&[0; 10][..], &[0; 18]] {
                assert_eq!(used(tag, results, uncopied), plain, "{tag}");
            }
        }
    }

    /// Keeping server item data must not lower how many plain results one update may carry: these
    /// fit the limit only while a plain result costs no more than its own compact record.
    #[test]
    fn a_large_catalog_of_plain_results_stays_within_the_update_limit() {
        let recipes = (1..=3000)
            .map(|net_id| RecipeFixture {
                net_id,
                ..RecipeFixture::shapeless(
                    "test:plain",
                    vec![IngredientFixture::named("minecraft:stone", 0)],
                    vec![OutputFixture::new(9, 1); 40],
                )
            })
            .collect();
        let body = CraftingDataFixture::clearing(recipes).encode();
        let owner = Credits::isolated(MAX_UPDATE_BYTES);
        let update = decode_with_credits(&body, &owner).unwrap();
        assert!(!update.is_unavailable());
    }

    /// Servers may attach item data to every result; the digests kept with each must not push
    /// such a catalog over the update limit and lose all its recipes.
    #[test]
    fn a_large_catalog_of_tagged_results_stays_within_the_update_limit() {
        let data = [&[255, 255, 1, 10, 0, 0][..], &[1, 1, 0, b'a', 1], &[0; 9]].concat();
        let output = OutputFixture {
            user_data: data,
            ..OutputFixture::new(9, 1)
        };
        let recipes = (1..=1200)
            .map(|net_id| RecipeFixture {
                net_id,
                ..RecipeFixture::shapeless(
                    "test:tagged",
                    vec![IngredientFixture::named("minecraft:stone", 0)],
                    vec![output.clone(); 40],
                )
            })
            .collect();
        let body = CraftingDataFixture::clearing(recipes).encode();
        let owner = Credits::isolated(MAX_UPDATE_BYTES);
        let update = decode_with_credits(&body, &owner).unwrap();
        assert!(!update.is_unavailable());
    }

    #[test]
    fn large_station_catalog_retains_every_recipe_on_resend() {
        check_resend(25_000, 25_000);
        check_resend(10_000, 42_000);
    }

    fn check_resend(stations: u32, total: u32) {
        let recipes = (1..=total)
            .map(|net_id| RecipeFixture {
                net_id,
                tag: if net_id <= stations {
                    "stonecutter"
                } else {
                    "campfire"
                }
                .into(),
                ..RecipeFixture::shapeless(
                    &format!("addon:cut_{net_id:06}"),
                    vec![IngredientFixture::named("minecraft:stone", 0)],
                    vec![OutputFixture::new(9, 1)],
                )
            })
            .collect();
        let body = CraftingDataFixture::clearing(recipes).encode();
        let owner = Credits::isolated(crate::RECIPE_OWNED_BYTES);
        let mut catalog = crate::RecipeCatalog::default();
        catalog.begin_session(1);
        for sequence in 1..=2 {
            // The inventory ledger holds the previous catalog through replacement.
            let previous = catalog.clone();
            let update = decode_with_credits(&body, &owner).unwrap();
            assert!(!update.is_unavailable());
            assert!(catalog.apply_with_credits(1, sequence, &update, &owner));
            if sequence == 2 {
                assert!(previous.screen_recipe(stations).is_some());
            }
            assert_eq!(catalog.screen_recipe_entries().len(), stations as usize);
            assert!(catalog.screen_recipe(stations).is_some());
        }
    }

    #[test]
    fn dense_crafting_grids_still_fit_the_update_budget() {
        let recipes = (1..=5630)
            .map(|net_id| RecipeFixture {
                net_id,
                ..RecipeFixture::shaped(
                    &format!("test:crafted_product_{net_id:04}"),
                    3,
                    3,
                    vec![IngredientFixture::named("minecraft:stone", 0); 9],
                    vec![OutputFixture::new(9, 1)],
                )
            })
            .collect();
        let body = CraftingDataFixture::clearing(recipes).encode();
        let owner = Credits::isolated(MAX_UPDATE_BYTES);
        let update = decode_with_credits(&body, &owner).unwrap();
        assert!(!update.is_unavailable());
    }

    #[test]
    fn retained_updates_across_replacement_sessions_share_credit() {
        let owner = Credits::isolated(1024);
        let body = [0; 12];
        let old_session = decode_with_credits(&body, &owner).unwrap();
        let old_queue = old_session.clone();
        drop(old_session);
        let new_session = decode_with_credits(&body, &owner).unwrap();
        assert!(!new_session.is_unavailable());
        assert!(decode_with_credits(&body, &owner).unwrap().is_unavailable());
        assert_eq!(owner.used(), 1024);
        drop(old_queue);
        assert_eq!(owner.used(), 512);
        drop(new_session);
        assert_eq!(owner.used(), 0);
        assert!(decode_with_credits(&[1], &owner).is_err());
        assert_eq!(owner.used(), 0);
    }
}
