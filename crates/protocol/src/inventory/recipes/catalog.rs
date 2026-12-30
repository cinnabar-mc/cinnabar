use super::{
    budget::{Credits, MAX_RECORDS, Permit},
    identity::{self, RecipeIdentityHandle},
    model::{Batch, RecipeHandle, RecipeUpdate},
    screen::{BrewingRecipe, ScreenRecipe, ScreenRecipeKind, ScreenRecipes},
};
use std::{mem::size_of, sync::Arc};

mod screens;

#[derive(Debug)]
struct Entry {
    id: u32,
    handle: Option<RecipeHandle>,
    /// Station names retain the same decoded owner and credit as crafting handles.
    screen_batch: Option<Arc<Batch>>,
}

/// Catalog snapshots share the index, screen vectors and their complete reservation.
#[derive(Debug)]
struct CatalogEntries {
    // Drop merged views before their source owners can release decoded-name credits.
    screen: Arc<ScreenRecipes>,
    identities: Vec<RecipeIdentityHandle>,
    entries: Vec<Entry>,
    _permit: Permit,
}

/// Conservative allowance for the shared catalog owner, Arc and permit metadata.
const MERGE_METADATA_BYTES: usize = 128;

/// Both indexes reserve old plus incoming records before deduplication. Station
/// views count only surviving records. Brewing has a separate replacement list.
pub(super) const MAX_VIEW_BYTES: usize = MAX_RECORDS
    * (2 * (size_of::<Entry>() + size_of::<RecipeIdentityHandle>())
        + size_of::<ScreenRecipe>()
        + size_of::<BrewingRecipe>())
    + MERGE_METADATA_BYTES;

/// Admitted wire recipes and their retained lifetime credits.
#[derive(Debug, Default, Clone)]
pub struct RecipeCatalog {
    session: u64,
    sequence: u64,
    revision: u64,
    storage: Option<Arc<CatalogEntries>>,
    available: bool,
    exhausted: bool,
}

impl RecipeCatalog {
    pub fn begin_session(&mut self, session: u64) {
        self.session = session;
        self.sequence = 0;
        self.retire();
    }
    fn retire(&mut self) {
        self.storage = None;
        self.available = false;
        match self.revision.checked_add(1) {
            Some(next) => self.revision = next,
            None => self.exhausted = true,
        }
    }
    /// One stonecutter, cartography or smithing recipe by network id.
    #[must_use]
    pub fn screen_recipe(&self, id: u32) -> Option<&ScreenRecipe> {
        let recipes = self.screen_recipe_entries();
        let index = recipes.binary_search_by_key(&id, |recipe| recipe.id).ok()?;
        recipes.get(index)
    }

    /// Catalog positions are valid until the catalog revision changes.
    pub fn screen_recipe_entries(&self) -> &[ScreenRecipe] {
        self.storage
            .as_ref()
            .map_or(&[][..], |storage| storage.screen.recipes.as_slice())
    }

    /// The brewing stand's recipes.
    #[must_use]
    pub fn brewing_recipes(&self) -> &[BrewingRecipe] {
        self.storage
            .as_ref()
            .map_or(&[][..], |storage| storage.screen.brewing.as_slice())
    }

    /// Every retained recipe of one screen kind.
    pub fn screen_recipes(&self, kind: ScreenRecipeKind) -> impl Iterator<Item = &ScreenRecipe> {
        self.screen_recipe_entries()
            .iter()
            .filter(move |recipe| recipe.kind == kind)
    }

    /// The network id of the item-repair multi-recipe the anvil names.
    #[must_use]
    pub fn repair_multi_recipe_id(&self) -> Option<u32> {
        self.unique_multi_recipe_id(super::screen::MultiRecipe::is_repair)
    }

    /// The current banner-on-shield recipe, absent when its advertisement is ambiguous.
    pub fn shield_multi_recipe_id(&self) -> Option<u32> {
        self.unique_multi_recipe_id(super::screen::MultiRecipe::is_shield)
    }

    /// The advertised network id of one cartography-table multi recipe, absent when ambiguous.
    #[must_use]
    pub fn cartography_multi_recipe_id(
        &self,
        recipe: super::screen::CartographyMultiRecipe,
    ) -> Option<u32> {
        self.unique_multi_recipe_id(|multi| multi.cartography_recipe() == Some(recipe))
    }

    /// Resolves exactly one advertised special recipe without retaining a second ID index.
    fn unique_multi_recipe_id(
        &self,
        accepts: impl Fn(&super::screen::MultiRecipe) -> bool,
    ) -> Option<u32> {
        let mut repairs = self
            .storage
            .as_ref()?
            .screen
            .multi
            .iter()
            .filter(|multi| accepts(multi));
        let repair = repairs.next()?;
        repairs.next().is_none().then_some(repair.id)
    }

    /// Named metadata, including records outside the supported crafting domain.
    pub fn recipe_identities(&self) -> impl Iterator<Item = &super::identity::RecipeIdentity> {
        self.storage
            .iter()
            .flat_map(|storage| &storage.identities)
            .map(RecipeIdentityHandle::identity)
    }

    /// All records for this exact name, including tags excluded from recipe discovery.
    pub(super) fn identities_named(&self, name: &str) -> &[RecipeIdentityHandle] {
        let Some(storage) = &self.storage else {
            return &[];
        };
        let name = name.as_bytes();
        let start = storage
            .identities
            .partition_point(|entry| entry.identity().id_bytes() < name);
        let tail = &storage.identities[start..];
        &tail[..tail.partition_point(|entry| entry.identity().id_bytes() == name)]
    }

    /// A unique eligible record for consumers that need a specific recipe, beyond name membership.
    pub fn resolve_unlock_identifier(&self, name: &str) -> Option<RecipeIdentityHandle> {
        let mut matches = self
            .identities_named(name)
            .iter()
            .filter(|entry| entry.identity().accepts_unlocks());
        let first = matches.next()?;
        matches.next().is_none().then(|| first.clone())
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// The session whose admitted wire recipes this catalog retains.
    pub fn session(&self) -> u64 {
        self.session
    }
    pub fn is_available(&self) -> bool {
        self.available
    }
    pub fn recipe(&self, id: u32) -> Option<RecipeHandle> {
        let entries = &self.storage.as_ref()?.entries;
        let index = entries.binary_search_by_key(&id, |entry| entry.id).ok()?;
        entries[index].handle.clone()
    }
    /// Every retained crafting-table recipe, any shape.
    pub fn crafting_recipes(&self) -> impl Iterator<Item = &RecipeHandle> {
        self.storage
            .iter()
            .flat_map(|storage| &storage.entries)
            .filter_map(|entry| entry.handle.as_ref())
    }
    /// Every accepted FIFO update advances authority, including unavailable-only
    /// replacements. A policy refusal retires the complete previous catalog.
    pub fn apply(&mut self, session: u64, sequence: u64, update: &RecipeUpdate) -> bool {
        self.apply_with_credits(session, sequence, update, &Credits::shared())
    }
    pub(super) fn apply_with_credits(
        &mut self,
        session: u64,
        sequence: u64,
        update: &RecipeUpdate,
        credits: &Arc<Credits>,
    ) -> bool {
        if self.exhausted || session != self.session || session == 0 || sequence <= self.sequence {
            return false;
        }
        self.sequence = sequence;
        if self.revision == u64::MAX {
            self.retire();
            return true;
        }
        let Some(batch) = update.batch.as_ref() else {
            self.retire();
            return true;
        };
        // A clearing update retires the old catalog even if the new reservation fails.
        if batch.clear {
            self.storage = None;
        }
        let old = self
            .storage
            .as_ref()
            .map_or(&[][..], |storage| &storage.entries[..]);
        let capacity = match old.len().checked_add(batch.records.len()) {
            Some(n) if n <= MAX_RECORDS * 2 => n,
            _ => {
                self.retire();
                return true;
            }
        };
        let old_identities = self
            .storage
            .as_ref()
            .map_or(&[][..], |storage| &storage.identities[..]);
        let empty = ScreenRecipes::default();
        let old_screen = self
            .storage
            .as_ref()
            .map_or(&empty, |storage| &storage.screen);
        // A station entry retains its batch credit, so a replacement can reuse the decoded vectors.
        let share_screen = self.storage.is_none()
            && (!batch.screen.recipes.is_empty() || !batch.screen.multi.is_empty());
        let charge = capacity
            .checked_mul(size_of::<Entry>())
            .and_then(|n| {
                if share_screen {
                    return Some(n);
                }
                n.checked_add(screens::merged_charge(
                    old_screen,
                    &batch.screen,
                    &batch.records,
                )?)
            })
            .and_then(|n| {
                n.checked_add(
                    identity::merged_capacity(old_identities, batch)?
                        .checked_mul(size_of::<RecipeIdentityHandle>())?,
                )
            })
            .and_then(|n| n.checked_add(MERGE_METADATA_BYTES));
        let Some(permit) = charge.and_then(|n| credits.reserve(n)) else {
            self.retire();
            return true;
        };
        let mut merged = Vec::new();
        if merged.try_reserve_exact(capacity).is_err() {
            self.retire();
            return true;
        }
        let mut previous = 0;
        for (index, record) in batch.records.iter().enumerate() {
            while previous < old.len() && old[previous].id < record.id {
                merged.push(Entry {
                    id: old[previous].id,
                    handle: old[previous].handle.clone(),
                    screen_batch: old[previous].screen_batch.clone(),
                });
                previous += 1;
            }
            if previous < old.len() && old[previous].id == record.id {
                previous += 1;
            }
            merged.push(Entry {
                id: record.id,
                handle: record.recipe.as_ref().map(|_| RecipeHandle {
                    batch: Arc::clone(batch),
                    index,
                }),
                screen_batch: screens::contains(&batch.screen, record.id)
                    .then(|| Arc::clone(batch)),
            });
        }
        for entry in &old[previous..] {
            merged.push(Entry {
                id: entry.id,
                handle: entry.handle.clone(),
                screen_batch: entry.screen_batch.clone(),
            });
        }
        if merged.len() > MAX_RECORDS {
            self.retire();
            return true;
        }
        let screen = if share_screen {
            Arc::clone(&batch.screen)
        } else if let Some(screen) = screens::merge(old_screen, &batch.screen, &batch.records) {
            Arc::new(screen)
        } else {
            self.retire();
            return true;
        };
        let Some(identities) = identity::merge(old_identities, batch) else {
            self.retire();
            return true;
        };
        self.storage = Some(Arc::new(CatalogEntries {
            identities,
            entries: merged,
            screen,
            _permit: permit,
        }));
        self.available = true;
        self.revision += 1; // checked exhaustion above, before any new authority.
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::budget::{MAX_UPDATE_BYTES, RECIPE_OWNED_BYTES};
    use super::super::model::{Batch, Output, Recipe, Record};
    use super::*;
    mod screen_credits;

    fn update(owner: &Arc<Credits>, clear: bool) -> RecipeUpdate {
        RecipeUpdate {
            batch: Some(Arc::new(Batch {
                brewing: Vec::new(),
                identities: Vec::new(),
                screen: Default::default(),
                records: vec![Record {
                    identity_index: None,
                    id: 17,
                    recipe: Some(Box::new(Recipe {
                        width: 1,
                        height: 1,
                        shapeless: false,
                        mirror: false,
                        priority: 0,
                        ingredients: std::array::from_fn(|_| None),
                        output: Output {
                            id: 7,
                            aux: 0,
                            count: 4,
                            block: 0,
                            user_data: crate::RecipeOutputData::Absent,
                        },
                        extra_outputs: Box::new([]),
                    })),
                }],
                clear,
                _permit: owner.reserve(512).unwrap(),
            })),
        }
    }

    #[test]
    fn sorted_view_merge_keeps_omitted_ids_and_removes_interleaved_tombstones() {
        let records = [2, 3, 6, 8].map(|id| Record {
            id,
            recipe: None,
            identity_index: None,
        });
        let result: Vec<_> = screens::merged_views(&[1, 3, 5, 8, 9], &[2, 6], &records, |id| *id)
            .copied()
            .collect();
        assert_eq!(result, [1, 2, 5, 6, 9]);
    }

    #[test]
    fn catalog_and_external_handle_keep_batch_credit_until_final_drop() {
        let owner = Credits::isolated(4096);
        let mut catalog = RecipeCatalog::default();
        catalog.begin_session(1);
        let update = update(&owner, true);
        assert!(catalog.apply_with_credits(1, 1, &update, &owner));
        let handle = catalog.recipe(17).unwrap();
        drop(update);
        assert_eq!(
            owner.used(),
            512 + size_of::<Entry>() + MERGE_METADATA_BYTES
        );
        catalog.begin_session(2);
        assert_eq!(owner.used(), 512);
        assert_eq!(handle.network_id(), 17);
        drop(handle);
        assert_eq!(owner.used(), 0);
    }

    #[test]
    fn cloned_catalogs_share_structural_and_batch_credit_without_shared_mutation() {
        let owner = Credits::isolated(4096);
        let mut current = RecipeCatalog::default();
        current.begin_session(1);
        let first = update(&owner, true);
        current.apply_with_credits(1, 1, &first, &owner);
        drop(first);
        let old = current.clone();
        let last_old = old.clone();
        let charge = 512 + size_of::<Entry>() + MERGE_METADATA_BYTES;
        assert_eq!(owner.used(), charge);
        assert!(Arc::ptr_eq(
            current.storage.as_ref().unwrap(),
            old.storage.as_ref().unwrap()
        ));
        let mut replacement = update(&owner, true);
        Arc::get_mut(replacement.batch.as_mut().unwrap())
            .unwrap()
            .records[0]
            .recipe
            .as_mut()
            .unwrap()
            .output
            .count = 2;
        current.apply_with_credits(1, 2, &replacement, &owner);
        drop(replacement);
        assert_eq!(owner.used(), charge * 2);
        assert_eq!(current.recipe(17).unwrap().recipe().output.count, 2);
        assert_eq!(old.recipe(17).unwrap().recipe().output.count, 4);
        drop(current);
        assert_eq!(owner.used(), charge);
        drop(old);
        assert_eq!(owner.used(), charge);
        drop(last_old);
        assert_eq!(owner.used(), 0);
    }

    #[test]
    fn refused_replacement_does_not_remint_or_retire_a_retained_clone() {
        let owner = Credits::isolated(4096);
        let mut current = RecipeCatalog::default();
        current.begin_session(1);
        let first = update(&owner, true);
        current.apply_with_credits(1, 1, &first, &owner);
        drop(first);
        let old = current.clone();
        let charge = 512 + size_of::<Entry>() + MERGE_METADATA_BYTES;
        let replacement = update(&owner, true);
        let occupied = owner.reserve(4096 - owner.used()).unwrap();
        current.apply_with_credits(1, 2, &replacement, &owner);
        assert!(!current.is_available());
        assert!(old.recipe(17).is_some());
        assert_eq!(owner.used(), 4096);
        drop(occupied);
        assert_eq!(owner.used(), charge + 512);
        drop(replacement);
        assert_eq!(owner.used(), charge);
        drop(current);
        assert_eq!(owner.used(), charge);
        drop(old);
        assert_eq!(owner.used(), 0);
    }

    #[test]
    fn merge_scratch_refusal_retires_catalog_without_unaccounted_storage() {
        let owner = Credits::isolated(4096);
        let mut catalog = RecipeCatalog::default();
        catalog.begin_session(1);
        let first = update(&owner, true);
        assert!(catalog.apply_with_credits(1, 1, &first, &owner));
        drop(first);
        let replacement = update(&owner, false);
        let occupied = owner.reserve(4096 - owner.used()).unwrap();
        assert!(catalog.apply_with_credits(1, 2, &replacement, &owner));
        assert!(!catalog.is_available());
        assert!(catalog.recipe(17).is_none());
        drop(replacement);
        drop(occupied);
        assert_eq!(owner.used(), 0);
    }

    #[test]
    fn oversized_merged_catalog_releases_reserved_scratch_on_policy_return() {
        let owner = Credits::isolated(MAX_RECORDS * size_of::<Record>() + 8 * 1024 * 1024);
        let mut catalog = RecipeCatalog::default();
        catalog.begin_session(1);
        let first = update(&owner, true);
        catalog.apply_with_credits(1, 1, &first, &owner);
        drop(first);
        let charge = MAX_RECORDS * size_of::<Record>() + 512;
        let permit = owner.reserve(charge).unwrap();
        let replacement = RecipeUpdate {
            batch: Some(Arc::new(Batch {
                brewing: Vec::new(),
                identities: Vec::new(),
                screen: Default::default(),
                records: (100..100 + MAX_RECORDS as u32)
                    .map(|id| Record {
                        id,
                        recipe: None,
                        identity_index: None,
                    })
                    .collect(),
                clear: false,
                _permit: permit,
            })),
        };
        // Both individually bounded batches fit. Their disjoint merge reserves
        // scratch successfully, then exceeds the retained catalog cardinality.
        assert!(catalog.apply_with_credits(1, 2, &replacement, &owner));
        assert!(!catalog.is_available());
        assert_eq!(owner.used(), charge);
        drop(replacement);
        assert_eq!(owner.used(), 0);
    }

    /// A server may resend the largest catalog the update limit admits; the resent update and
    /// its index must fit beside the ones in use instead of emptying the recipe book.
    #[test]
    fn resending_a_full_catalog_replaces_it() {
        use crate::test_support::recipes::{
            CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
        };
        let recipes = (1..=8192u32)
            .map(|id| RecipeFixture {
                net_id: id,
                ..RecipeFixture::shapeless(
                    &format!("test:named_{id}"),
                    vec![IngredientFixture::named("minecraft:stone", 0)],
                    vec![OutputFixture::new(9, 1); 13],
                )
            })
            .collect();
        let body = CraftingDataFixture::clearing(recipes).encode();
        let owner = Credits::isolated(RECIPE_OWNED_BYTES);
        let mut catalog = RecipeCatalog::default();
        catalog.begin_session(1);
        for sequence in 1..=2 {
            let update = super::super::decode::decode_with_credits(&body, &owner).unwrap();
            if sequence == 1 {
                let charge = owner.used();
                assert!(charge > MAX_UPDATE_BYTES / 100 * 97, "{charge}");
            }
            assert!(catalog.apply_with_credits(1, sequence, &update, &owner));
            assert!(catalog.is_available(), "update {sequence}");
        }
        assert_eq!(catalog.crafting_recipes().count(), 8192);
    }

    #[test]
    fn multi_result_recipes_keep_every_result_and_need_all_of_them_valid() {
        use crate::test_support::recipes::{
            CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
        };
        let recipe = |id, results| RecipeFixture {
            net_id: id,
            ..RecipeFixture::shaped(
                "test:cake",
                1,
                1,
                vec![IngredientFixture::named("minecraft:milk_bucket", 0)],
                results,
            )
        };
        let update = CraftingDataFixture::clearing(vec![
            recipe(1, vec![OutputFixture::new(7, 1), OutputFixture::new(8, 3)]),
            recipe(2, vec![OutputFixture::new(7, 1), OutputFixture::new(0, 1)]),
        ])
        .update();
        let mut catalog = RecipeCatalog::default();
        catalog.begin_session(1);
        assert!(catalog.apply(1, 1, &update));
        let cake = catalog.recipe(1).unwrap();
        assert_eq!(cake.output().network_id, 7);
        let extra: Vec<_> = cake.extra_outputs().collect();
        assert_eq!(extra.len(), 1);
        assert_eq!((extra[0].network_id, extra[0].count), (8, 3));
        assert!(catalog.recipe(2).is_none());
    }
}
