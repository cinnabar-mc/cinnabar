//! Recipe lookups for the stonecutter, smithing table and cartography table,
//! answered from the CraftingData catalog and the items in the open screen.

mod book_cache;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use assets::facts::{
    COMPASS_IDENTIFIER, EMPTY_MAP_IDENTIFIER, FILLED_MAP_IDENTIFIER, GLASS_PANE_IDENTIFIER,
    PAPER_IDENTIFIER,
};
use protocol::{
    CartographyMultiRecipe, NetworkItemStack, RecipeCatalog, RecipeHandle, ScreenRecipe,
    ScreenRecipeKind, WindowKind,
};
use sha2::{Digest, Sha256};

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

/// The cartography table's input combination, as the native client classifies it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CartographyMode {
    #[default]
    None,
    Rename,
    BasicMap,
    LocatorMap,
    Extend,
    Clone,
    Lock,
}

/// The selected cartography operation and its predicted result before name text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CartographyPlan {
    pub mode: CartographyMode,
    pub recipe_network_id: u32,
    pub output: NetworkItemStack,
}

/// Metadata of a map made to show players.
const LOCATOR_MAP_METADATA: u32 = 2;
/// Lowest metadata of an explorer map; plain maps stay below it.
const FIRST_EXPLORER_MAP_METADATA: u32 = 3;
/// Metadata of a locked filled map.
const LOCKED_MAP_METADATA: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CartographyItem {
    FilledMap,
    EmptyMap,
    Paper,
    Compass,
    GlassPane,
    Other,
}

fn bare_identifier(identifier: &str) -> &str {
    identifier.strip_prefix("minecraft:").unwrap_or(identifier)
}

fn matches_identifier(identifier: &str, canonical: &str) -> bool {
    identifier == canonical || canonical.strip_prefix("minecraft:") == Some(identifier)
}

fn cartography_item(identifier: &str) -> CartographyItem {
    if matches_identifier(identifier, FILLED_MAP_IDENTIFIER) || bare_identifier(identifier) == "map"
    {
        CartographyItem::FilledMap
    } else if matches_identifier(identifier, EMPTY_MAP_IDENTIFIER) {
        CartographyItem::EmptyMap
    } else if matches_identifier(identifier, PAPER_IDENTIFIER) {
        CartographyItem::Paper
    } else if matches_identifier(identifier, COMPASS_IDENTIFIER) {
        CartographyItem::Compass
    } else if matches_identifier(identifier, GLASS_PANE_IDENTIFIER) {
        CartographyItem::GlassPane
    } else {
        CartographyItem::Other
    }
}

fn cartography_multi(a: CartographyItem, b: CartographyItem) -> Option<CartographyMultiRecipe> {
    use CartographyItem::{Compass, EmptyMap, FilledMap, GlassPane, Paper};
    let pair = |left, right| (a == left && b == right) || (a == right && b == left);
    if pair(FilledMap, EmptyMap) {
        Some(CartographyMultiRecipe::Clone)
    } else if pair(FilledMap, Paper) {
        Some(CartographyMultiRecipe::Extend)
    } else if pair(FilledMap, GlassPane) {
        Some(CartographyMultiRecipe::Lock)
    } else if pair(FilledMap, Compass) || pair(EmptyMap, Compass) {
        Some(CartographyMultiRecipe::Upgrade)
    } else {
        None
    }
}

/// Whether the native table offers `recipe` for this map, as far as the item itself tells.
fn cartography_offers(
    recipe: CartographyMultiRecipe,
    filled: bool,
    map: &NetworkItemStack,
) -> bool {
    let locked = filled && map.metadata == LOCKED_MAP_METADATA;
    match recipe {
        CartographyMultiRecipe::Clone => true,
        CartographyMultiRecipe::Extend => map.metadata < FIRST_EXPLORER_MAP_METADATA,
        CartographyMultiRecipe::Lock => !locked,
        CartographyMultiRecipe::Upgrade => !locked && !is_locator_map(map),
    }
}

/// Whether the map already shows players, by its metadata or its item data.
fn is_locator_map(map: &NetworkItemStack) -> bool {
    map.metadata == LOCATOR_MAP_METADATA || protocol::item_map_displays_players(&map.extra_data)
}

/// Edits a predicted stack's item data; `None` when that data is malformed.
fn edit_stack(stack: &mut NetworkItemStack, edit: &protocol::ItemNbtEdit) -> Option<()> {
    stack.extra_data = protocol::edit_item_extra(&stack.extra_data, edit)?;
    stack.nbt_digest = Sha256::digest(&stack.extra_data).into();
    Some(())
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

    /// The cartography inputs holding a filled or empty map, first input first.
    pub fn cartography_map_slots(&self) -> impl Iterator<Item = u8> {
        [12u8, 13u8].into_iter().filter(move |&slot| {
            item_in(self.ledger(), slot).is_some_and(|item| {
                matches!(
                    cartography_item(&item.identifier),
                    CartographyItem::FilledMap | CartographyItem::EmptyMap
                )
            })
        })
    }

    /// The slot holding the map a cartography operation changes, preferring a filled map.
    fn cartography_map_slot(&self) -> Option<u8> {
        let ledger = self.ledger();
        let mut empty = None;
        for slot in [12u8, 13u8] {
            let Some(item) = item_in(ledger, slot) else {
                continue;
            };
            match cartography_item(&item.identifier) {
                CartographyItem::FilledMap => return Some(slot),
                CartographyItem::EmptyMap if empty.is_none() => empty = Some(slot),
                _ => {}
            }
        }
        empty
    }

    fn cartography_shapeless_recipe(&self) -> Option<&ScreenRecipe> {
        let ledger = self.ledger();
        let catalog = self.screen_catalog()?;
        // Count occupied slots before resolving names so an unknown stack cannot masquerade
        // as an empty cell.
        let mut occupied = [12u8, 13u8]
            .into_iter()
            .filter(|&slot| ledger.target_stack(InventoryTarget::Craft(slot)).is_some());
        let first = item_in(ledger, occupied.next()?)?;
        let second = match occupied.next() {
            Some(slot) => Some(item_in(ledger, slot)?),
            None => None,
        };
        catalog
            .screen_recipes(ScreenRecipeKind::Cartography)
            .find(|recipe| match &second {
                None => recipe.ingredients.len() == 1 && accepts(recipe, 0, &first),
                Some(second) => {
                    recipe.ingredients.len() == 2
                        && ((accepts(recipe, 0, &first) && accepts(recipe, 1, second))
                            || (accepts(recipe, 0, second) && accepts(recipe, 1, &first)))
                }
            })
    }

    /// The cartography table operation the current inputs select.
    pub fn cartography_plan(&self) -> Option<CartographyPlan> {
        let ledger = self.ledger();
        if ledger.window_kind() != Some(WindowKind::Cartography) {
            return None;
        }
        let slots: Vec<Item> = [12u8, 13u8]
            .into_iter()
            .filter(|&slot| ledger.target_stack(InventoryTarget::Craft(slot)).is_some())
            .map(|slot| item_in(ledger, slot))
            .collect::<Option<Vec<_>>>()?;
        let map_slot = self.cartography_map_slot();
        let map_stack = map_slot.and_then(|slot| {
            ledger
                .target_stack(InventoryTarget::Craft(slot))
                .filter(|stack| stack.count > 0)
        });
        if slots.len() == 1
            && map_stack.is_some()
            && matches!(
                cartography_item(&slots[0].identifier),
                CartographyItem::FilledMap | CartographyItem::EmptyMap
            )
        {
            let mut output = map_stack?.clone();
            output.stack_network_id = 0;
            output.count = 1;
            return Some(CartographyPlan {
                mode: CartographyMode::Rename,
                recipe_network_id: 0,
                output,
            });
        }
        if let [left, right] = slots.as_slice() {
            let (left_kind, right_kind) = (
                cartography_item(&left.identifier),
                cartography_item(&right.identifier),
            );
            let filled = [left_kind, right_kind].contains(&CartographyItem::FilledMap);
            // A refused or unadvertised operation leaves the inputs to the shapeless recipes.
            if let Some(multi) = cartography_multi(left_kind, right_kind)
                && let Some(map) = map_stack.filter(|map| cartography_offers(multi, filled, map))
                && let Some(recipe_network_id) = self
                    .screen_catalog()
                    .and_then(|catalog| catalog.cartography_multi_recipe_id(multi))
            {
                let mut output = map.clone();
                output.stack_network_id = 0;
                output.count = 1;
                let mode = match multi {
                    CartographyMultiRecipe::Clone => {
                        output.count = 2;
                        CartographyMode::Clone
                    }
                    CartographyMultiRecipe::Extend => CartographyMode::Extend,
                    CartographyMultiRecipe::Lock => {
                        output.metadata = LOCKED_MAP_METADATA;
                        CartographyMode::Lock
                    }
                    CartographyMultiRecipe::Upgrade => {
                        if filled {
                            let edit = protocol::ItemNbtEdit {
                                map_displays_players: true,
                                ..Default::default()
                            };
                            edit_stack(&mut output, &edit)?;
                        } else {
                            output.metadata = LOCATOR_MAP_METADATA;
                        }
                        CartographyMode::LocatorMap
                    }
                };
                return Some(CartographyPlan {
                    mode,
                    recipe_network_id,
                    output,
                });
            }
        }
        let recipe = self.cartography_shapeless_recipe()?;
        let declared = recipe.output.as_ref()?;
        let output = declared.stack();
        let mode = if is_locator_map(&output) {
            CartographyMode::LocatorMap
        } else if ledger
            .negotiated_item_entry(declared.network_id)
            .is_some_and(|entry| cartography_item(&entry.identifier) == CartographyItem::EmptyMap)
        {
            CartographyMode::BasicMap
        } else {
            CartographyMode::None
        };
        Some(CartographyPlan {
            mode,
            recipe_network_id: recipe.id,
            output,
        })
    }

    /// The cartography table mode the current inputs select.
    pub fn cartography_mode(&self) -> CartographyMode {
        self.cartography_plan()
            .map_or(CartographyMode::None, |plan| plan.mode)
    }

    /// The cartography result the table shows and a take moves.
    pub fn predicted_cartography_output(&self, name: &str) -> Option<NetworkItemStack> {
        self.named_cartography_plan(name).map(|plan| plan.output)
    }

    /// The current operation with the text box name applied to its result: the stack the server
    /// states, which needs no local operation, else the prediction.
    pub fn named_cartography_plan(&self, name: &str) -> Option<CartographyPlan> {
        let ledger = self.ledger();
        let local = self.cartography_plan();
        // Without a local operation the box is empty, which must not clear the stated name.
        let keeps_name = local.is_none() && name.is_empty();
        let mut plan = match ledger.created_output_stack() {
            Some(stated) if ledger.window_kind() == Some(WindowKind::Cartography) => {
                CartographyPlan {
                    output: stated.clone(),
                    ..local.unwrap_or_default()
                }
            }
            _ => local?,
        };
        let desired = (!name.is_empty()).then_some(name);
        if !keeps_name && protocol::item_custom_name(&plan.output.extra_data).as_deref() != desired
        {
            let edit = protocol::ItemNbtEdit {
                custom_name: Some(desired.map(str::to_owned)),
                ..Default::default()
            };
            edit_stack(&mut plan.output, &edit)?;
        }
        Some(plan)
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
            WindowKind::Cartography => self.cartography_shapeless_recipe(),
            _ => None,
        }
    }

    /// The result the open screen previews before it is taken: the chosen recipe's on the
    /// stonecutter and smithing table, the grid's recipe on a crafter. The cartography table
    /// previews [`Self::predicted_cartography_output`].
    pub fn predicted_screen_output(&self, choice: Option<u32>) -> Option<protocol::RecipeOutput> {
        match self.ledger().window_kind()? {
            WindowKind::Stonecutter | WindowKind::Smithing => {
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
