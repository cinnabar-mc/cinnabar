//! Recipe lookups for the stonecutter, smithing table and cartography table,
//! answered from the CraftingData catalog and the items in the open screen.

mod book_cache;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use protocol::{RecipeCatalog, RecipeHandle, ScreenRecipe, ScreenRecipeKind, WindowKind};

pub(crate) use book_cache::Cache as BookCache;

/// Identity returned by [`protocol::RecipeOutput::book_key`], independent of stack count.
pub(crate) type BookOutputKey = (i32, u16, u32, Option<[u8; 32]>);

use super::inventory_ledger::{InventoryTarget, PlayerInventoryLedger};
use crate::InventorySession;

/// One grouped book output with a preferred candidate and independent material availability.
#[derive(Debug, Clone)]
pub struct BookRecipe {
    /// The current candidate used for selection; actions recheck its discovery permission.
    pub recipe: RecipeHandle,
    /// Whether inventory ingredients can supply any fitting variant of this output.
    pub craftable: bool,
}

struct BookGroup {
    entry: BookRecipe,
    rank: (bool, bool, bool, i32),
    held: bool,
}

impl BookGroup {
    /// Ranks a candidate while keeping its material state independent from discovery.
    fn new(recipe: &RecipeHandle, unlocked: bool, craftable: bool, held: bool) -> Self {
        Self {
            entry: BookRecipe {
                recipe: recipe.clone(),
                craftable,
            },
            rank: (!unlocked, !craftable, !held, recipe.recipe().priority()),
            held,
        }
    }

    /// Retains the preferred candidate and accumulates materials across sibling variants.
    fn include(&mut self, candidate: Self) {
        let craftable = self.entry.craftable || candidate.entry.craftable;
        let held = self.held || candidate.held;
        if candidate.rank < self.rank {
            *self = candidate;
        }
        self.entry.craftable = craftable;
        self.held = held;
    }
}

struct Item {
    identifier: Arc<str>,
    metadata: u32,
    tags: Arc<[Arc<str>]>,
}

/// Resolve one screen cell through the current session registry.
fn item_in(ledger: &PlayerInventoryLedger, slot: u8) -> Option<Item> {
    let stack = ledger.target_stack(InventoryTarget::Craft(slot))?;
    let entry = ledger.negotiated_item_entry(stack.network_id)?;
    Some(Item {
        identifier: Arc::clone(&entry.identifier),
        metadata: stack.metadata,
        tags: Arc::clone(&entry.item_tags),
    })
}

/// Match a screen ingredient against the already-resolved item.
fn accepts(recipe: &ScreenRecipe, index: usize, item: &Item) -> bool {
    recipe.ingredients.get(index).is_some_and(|ingredient| {
        crate::screen_ingredient_accepts(ingredient, &item.identifier, item.metadata, &item.tags)
    })
}

impl InventorySession {
    /// Decorates the base with server-advertised trim identifiers, retaining its complete data.
    fn smithing_trim_output(&self) -> Option<protocol::NetworkItemStack> {
        use sha2::{Digest, Sha256};
        let ledger = self.ledger();
        let template = item_in(ledger, 53)?;
        let addition = item_in(ledger, 52)?;
        let trim = ledger
            .trim_registry()
            .resolve(&template.identifier, &addition.identifier)?;
        let mut stack = ledger.target_stack(InventoryTarget::Craft(51))?.clone();
        if protocol::item_trim(&stack.extra_data).as_ref() == Some(&trim) {
            return None;
        }
        stack.extra_data = protocol::apply_item_trim(&stack.extra_data, &trim)?;
        stack.nbt_digest = Sha256::digest(&stack.extra_data).into();
        stack.count = 1;
        stack.stack_network_id = 0;
        Some(stack)
    }

    /// The smithing trim preview is a decorated stack rather than a static recipe output.
    pub fn predicted_smithing_trim(&self) -> Option<protocol::NetworkItemStack> {
        (self.active_screen_recipe(None)?.kind == ScreenRecipeKind::SmithingTrim)
            .then(|| self.smithing_trim_output())
            .flatten()
    }

    /// The committed recipe catalog while it is available.
    pub fn screen_catalog(&self) -> Option<&RecipeCatalog> {
        self.crafting_authority.catalog()
    }

    /// Stonecutter recipes the input item feeds, in catalog order.
    pub fn stonecutter_options(&self) -> Vec<&ScreenRecipe> {
        let (Some(catalog), Some(input)) = (self.screen_catalog(), item_in(self.ledger(), 3))
        else {
            return Vec::new();
        };
        catalog
            .screen_recipes(ScreenRecipeKind::Stonecutter)
            .filter(|recipe| accepts(recipe, 0, &input))
            .collect()
    }

    /// The recipe the open stonecutter, smithing or cartography screen applies now.
    pub fn active_screen_recipe(&self, choice: Option<u32>) -> Option<&ScreenRecipe> {
        let ledger = self.ledger();
        let catalog = self.screen_catalog()?;
        match ledger.window_kind()? {
            WindowKind::Stonecutter => {
                let choice = choice?;
                self.stonecutter_options()
                    .into_iter()
                    .find(|recipe| recipe.id == choice)
            }
            WindowKind::Smithing => {
                let (template, base, addition) = (
                    item_in(ledger, 53)?,
                    item_in(ledger, 51)?,
                    item_in(ledger, 52)?,
                );
                catalog
                    .screen_recipes(ScreenRecipeKind::SmithingTransform)
                    .chain(catalog.screen_recipes(ScreenRecipeKind::SmithingTrim))
                    .find(|recipe| {
                        accepts(recipe, 0, &template)
                            && accepts(recipe, 1, &base)
                            && accepts(recipe, 2, &addition)
                            && (recipe.kind != ScreenRecipeKind::SmithingTrim
                                || self.smithing_trim_output().is_some())
                    })
            }
            WindowKind::Cartography => {
                // A lone ingredient can occupy either slot. Count occupied slots before
                // resolving item names so an unknown stack cannot masquerade as an empty cell.
                let mut slots = [12, 13]
                    .into_iter()
                    .filter(|&slot| ledger.target_stack(InventoryTarget::Craft(slot)).is_some());
                let first = item_in(ledger, slots.next()?)?;
                let second = match slots.next() {
                    Some(slot) => Some(item_in(ledger, slot)?),
                    None => None,
                };
                catalog
                    .screen_recipes(ScreenRecipeKind::Cartography)
                    .find(|recipe| match &second {
                        None => recipe.ingredients.len() == 1 && accepts(recipe, 0, &first),
                        Some(second) => {
                            (accepts(recipe, 0, &first) && accepts(recipe, 1, second))
                                || (accepts(recipe, 0, second) && accepts(recipe, 1, &first))
                        }
                    })
            }
            _ => None,
        }
    }

    /// The result the open screen previews before it is taken: the chosen
    /// recipe's on the stonecutter, smithing and cartography tables, the
    /// grid's recipe on a crafter.
    pub fn predicted_screen_output(&self, choice: Option<u32>) -> Option<protocol::RecipeOutput> {
        match self.ledger().window_kind()? {
            WindowKind::Stonecutter | WindowKind::Smithing | WindowKind::Cartography => {
                self.active_screen_recipe(choice)?.output.clone()
            }
            WindowKind::Crafter => {
                let cells = self.ledger().crafter_grid_cells()?;
                if cells.iter().all(Option::is_none) {
                    return None;
                }
                let items: Vec<_> = cells
                    .iter()
                    .map(|cell| {
                        cell.as_ref()
                            .map(super::inventory_ledger::CraftGridCell::item)
                    })
                    .collect();
                match crate::match_crafting_grid(self.screen_catalog()?, 3, &items) {
                    crate::CraftGridMatch::Unique(recipe) => Some(recipe.output()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether a current book candidate has discovery permission, independent of ingredients.
    pub fn book_recipe_selectable(&self, recipe: &RecipeHandle) -> bool {
        self.crafting_authority.contains_recipe(recipe)
            && self.crafting_authority.book_recipe_unlocked(recipe)
    }

    /// Rechecks recipe discovery at the action frontier, then auto-crafts once or, with `all`,
    /// up to one output stack.
    pub fn begin_book_craft(
        &mut self,
        recipe: &RecipeHandle,
        all: bool,
    ) -> Result<i32, super::inventory_ledger::InventoryGestureError> {
        if !self.book_recipe_selectable(recipe) {
            return Err(super::inventory_ledger::InventoryGestureError::InvalidRequest);
        }
        self.ledger_mut().begin_auto_craft(recipe, all)
    }

    /// Rechecks recipe discovery at the action frontier, then lays the recipe into the grid.
    pub fn begin_book_placement(
        &mut self,
        recipe: &RecipeHandle,
    ) -> Result<i32, super::inventory_ledger::InventoryGestureError> {
        if !self.book_recipe_selectable(recipe) {
            return Err(super::inventory_ledger::InventoryGestureError::InvalidRequest);
        }
        self.ledger_mut().begin_recipe_placement(recipe)
    }

    /// Lists one variant per output for the open grid, with pagination after grouping.
    /// Discovery ranks candidates before ingredients and priority. Materials and held
    /// ingredients are aggregated independently across variants. Nonempty search may
    /// show locked outputs when limited crafting is off; actions recheck discovery.
    pub fn book_recipes(
        &self,
        filtering: bool,
        search_active: bool,
        skip: usize,
        take: usize,
    ) -> Vec<BookRecipe> {
        let (Some(catalog), Some(rules)) = (self.screen_catalog(), self.crafting_rules()) else {
            return Vec::new();
        };
        let listing = book_cache::listing(self);
        let show_locked = search_active && !rules.limited_crafting_enabled();
        (0..listing.groups.len())
            .map(|position| {
                let index = if filtering {
                    listing.craftable_first[position]
                } else {
                    position
                };
                listing.groups[index]
            })
            .filter(|group| {
                (!filtering || group.show_when_filtered) && (!group.locked || show_locked)
            })
            .filter_map(|group| {
                Some(BookRecipe {
                    recipe: catalog.recipe(group.recipe)?,
                    craftable: group.craftable,
                })
            })
            .skip(skip)
            .take(take)
            .collect()
    }
}
