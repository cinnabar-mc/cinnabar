//! Recipe-book placement: returns the grid to the inventory, lays a recipe's ingredients into
//! it, as many crafts' worth as the inventory allows, and keeps the recipe as ghost items for
//! the cells it could not fill.

use protocol::{NetworkItemStack, RecipeHandle, RecipeIngredientView, StackRequestContainer};

use super::super::cells::{Cell, Held};
use super::super::gesture::{Built, StackRequestActionKind, counted_merge, counted_transfer};
use super::super::registry::OccupiedStackRelation;
use super::super::{InventoryGestureError, PLAYER_INVENTORY_SLOT_COUNT, PlayerInventoryLedger};
use super::CraftingGrid;

/// The grid placement and last crafted output belong to one open crafting screen.
#[derive(Clone, Debug, Default)]
pub(crate) struct RecipeBookState {
    /// The storage and personal window generations it belongs to.
    window: (Option<u64>, Option<u64>),
    /// Player cells before the placement drew from them; returns refill these first.
    original: Vec<Option<NetworkItemStack>>,
    selection: Option<Selection>,
    last_crafted: Option<crate::screen_recipes::BookOutputKey>,
}

/// The selected recipe's layout while the grid still holds what the placement left.
#[derive(Clone, Debug)]
struct Selection {
    output: NetworkItemStack,
    ghosts: Vec<Option<NetworkItemStack>>,
    grid: Vec<Option<(i32, u32, u16)>>,
}

impl PlayerInventoryLedger {
    /// Moves `recipe`'s ingredients from the inventory into the crafting grid after returning
    /// what the grid held, one request per transfer. Cells the inventory cannot fill keep the
    /// ingredient as a ghost until the grid changes. Returns the last request id, or 0.
    pub fn begin_recipe_placement(
        &mut self,
        recipe: &RecipeHandle,
    ) -> Result<i32, InventoryGestureError> {
        if !matches!(
            self.window_kind(),
            None | Some(protocol::WindowKind::Workbench)
        ) {
            return Err(InventoryGestureError::InvalidRequest);
        }
        self.gesture_preflight(true)?;
        // Returning the grid needs every player cell known, or it could drop what would fit.
        if self.known[..self.confirmed.player_len()]
            .iter()
            .any(|known| !known)
        {
            return Err(InventoryGestureError::ResyncRequired);
        }
        let mut staged = self.clone();
        let last = staged.place_recipe(recipe)?;
        *self = staged;
        Ok(last)
    }

    /// Evacuates the current grid and submits the selected recipe's shared allocation.
    fn place_recipe(&mut self, recipe: &RecipeHandle) -> Result<i32, InventoryGestureError> {
        let grid = self.crafting_grid();
        let mut last = self.evacuate_grid(grid)?;
        let original = (0..PLAYER_INVENTORY_SLOT_COUNT as u8)
            .map(|slot| self.displayed_stack(slot).cloned())
            .collect();
        let Some(layout) = grid_layout(recipe, grid) else {
            // A recipe larger than the grid only clears it.
            let book = self.recipe_book_mut();
            book.original = original;
            book.selection = None;
            return Ok(last);
        };
        let slots: Vec<u8> = grid.slots().collect();
        // Ghosts name what the inventory held before any cell drew from it.
        let ghosts: Vec<_> = layout
            .iter()
            .map(|ingredient| {
                ingredient
                    .as_ref()
                    .and_then(|ingredient| self.ghost_item(ingredient))
            })
            .collect();
        let inputs = self.auto_craft_inputs();
        let allocation = inputs.allocation(&layout);
        let plan = (1..=u8::MAX)
            .rev()
            .find_map(|crafts| allocation.plan(crafts, true))
            .unwrap_or_else(|| allocation.partial_plan());
        for (index, transfers) in plan.into_iter().enumerate() {
            let cell = Cell::Craft(slots[index]);
            for (source, amount, _) in transfers {
                if let Some(request) = self.transfer_recipe_items(source, cell, amount)? {
                    last = request;
                }
            }
        }
        let selection = Selection {
            output: recipe.output().stack(),
            ghosts,
            grid: self.grid_contents(grid),
        };
        let book = self.recipe_book_mut();
        book.original = original;
        book.selection = Some(selection);
        Ok(last)
    }

    /// Returns every grid stack: first to the player cells the last placement drew it from,
    /// then wherever it fits, dropping what does not.
    fn evacuate_grid(&mut self, grid: CraftingGrid) -> Result<i32, InventoryGestureError> {
        let original = self
            .recipe_book()
            .map(|placement| placement.original.clone())
            .unwrap_or_default();
        let mut last = 0;
        for slot in grid.slots() {
            let cell = Cell::Craft(slot);
            for (player, before) in original.iter().enumerate() {
                let (Some(held), Some(before)) = (self.view().get(cell).cloned(), before) else {
                    continue;
                };
                if !Self::same_item(&held.stack, before) {
                    continue;
                }
                let destination = Cell::Inventory(player as u8);
                let now = self.view().get(destination).cloned();
                let missing = before
                    .count
                    .saturating_sub(now.as_ref().map_or(0, |now| now.stack.count))
                    .min(held.stack.count);
                if missing != 0
                    && let Some(request) = self.transfer_recipe_items(cell, destination, missing)?
                {
                    last = request;
                }
            }
        }
        for slot in grid.slots() {
            let cell = Cell::Craft(slot);
            if self.view().get(cell).is_some() {
                last = self.return_close_cell(cell)?;
            }
        }
        Ok(last)
    }

    /// Moves a recipe quantity in encodable requests, reading updated identities each time.
    /// Player sources use the combined inventory address required for grid placement.
    fn transfer_recipe_items(
        &mut self,
        source: Cell,
        destination: Cell,
        total: u16,
    ) -> Result<Option<i32>, InventoryGestureError> {
        let mut last = None;
        for amount in super::action_amounts(total) {
            let Some(held) = self.view().get(source).cloned() else {
                break;
            };
            let into = self.view().get(destination).cloned();
            let Some(mut built) =
                self.build_transfer(source, &held, destination, into.as_ref(), amount)?
            else {
                break;
            };
            if let (Cell::Inventory(_), protocol::StackRequestAction::Place { source, .. }) =
                (source, &mut built.action)
            {
                source.container = StackRequestContainer::CombinedInventory;
            }
            let personal_generation = self.gesture_preflight(true)?;
            last = Some(self.submit_built(built, personal_generation)?);
        }
        Ok(last)
    }

    /// A Place into an empty or compatible cell; `None` when `into` cannot take it.
    fn build_transfer(
        &self,
        source: Cell,
        held: &Held,
        destination: Cell,
        into: Option<&Held>,
        amount: u16,
    ) -> Result<Option<Built>, InventoryGestureError> {
        self.check_surfaces([source, destination])?;
        let held = self
            .named(Some(held.clone()))?
            .ok_or(InventoryGestureError::EmptyGesture)?;
        let address = self.window_address();
        let Some(into) = into else {
            return counted_transfer(
                StackRequestActionKind::Place,
                source,
                destination,
                &held.stack,
                address,
                Some(amount),
            )
            .map(Some);
        };
        let OccupiedStackRelation::Compatible { capacity } =
            self.occupied_stack_relation(&held, into)
        else {
            return Ok(None);
        };
        let amount = amount.min(capacity.saturating_sub(into.stack.count));
        if amount == 0 {
            return Ok(None);
        }
        counted_merge(
            StackRequestActionKind::Place,
            source,
            destination,
            &held.stack,
            &into.stack,
            address,
            amount,
            capacity,
        )
        .map(Some)
    }

    /// The item a cell shows while empty: the held item the ingredient accepts, else the first
    /// registered one.
    fn ghost_item(&self, ingredient: &RecipeIngredientView) -> Option<NetworkItemStack> {
        if let Some(cell) = self
            .recipe_source_cells()
            .into_iter()
            .find(|cell| self.source_accepts(*cell, ingredient))
        {
            let stack = &self.view().get(cell)?.stack;
            return Some(NetworkItemStack {
                network_id: stack.network_id,
                metadata: stack.metadata,
                block_runtime_id: stack.block_runtime_id,
                count: 1,
                ..NetworkItemStack::empty()
            });
        }
        let metadata = if ingredient.aux == protocol::RECIPE_ANY_AUX {
            0
        } else {
            u32::from(ingredient.aux)
        };
        self.item_registry_snapshot()?
            .values()
            .find(|entry| {
                crate::ingredient_accepts(ingredient, &entry.identifier, metadata, &entry.item_tags)
            })
            .map(|entry| NetworkItemStack {
                network_id: entry.network_id,
                metadata,
                count: 1,
                ..NetworkItemStack::empty()
            })
    }

    /// Captures the grid identity used to expire a recipe selection after an edit.
    fn grid_contents(&self, grid: CraftingGrid) -> Vec<Option<(i32, u32, u16)>> {
        grid.slots()
            .map(|slot| {
                self.view()
                    .get(Cell::Craft(slot))
                    .map(|held| (held.stack.network_id, held.stack.metadata, held.stack.count))
            })
            .collect()
    }

    /// Identifies the open storage and personal inventory generations.
    fn recipe_window(&self) -> (Option<u64>, Option<u64>) {
        (
            self.storage_generation(),
            self.personal_generation_for_gesture(),
        )
    }

    /// Ignores results and placements from an earlier window.
    fn recipe_book(&self) -> Option<&RecipeBookState> {
        (self.recipe_book.window == self.recipe_window()).then_some(&self.recipe_book)
    }

    /// Starts a fresh book on the first edit in a new crafting screen.
    fn recipe_book_mut(&mut self) -> &mut RecipeBookState {
        let window = self.recipe_window();
        if self.recipe_book.window != window {
            self.recipe_book = RecipeBookState {
                window,
                ..Default::default()
            };
        }
        &mut self.recipe_book
    }

    /// Only a successful craft replaces the last result. Special recipes have no book row.
    pub(in crate::inventory_ledger) fn record_book_result(
        &mut self,
        recipe: Option<&RecipeHandle>,
    ) {
        self.recipe_book_mut().last_crafted = recipe.map(|recipe| recipe.output().book_key());
    }

    /// The filtered book keeps this result even after the last ingredient is spent.
    pub(crate) fn last_crafted_output(&self) -> Option<crate::screen_recipes::BookOutputKey> {
        self.recipe_book()?.last_crafted
    }

    /// A changed search or tab forgets the last result, even if the player returns to it.
    pub fn clear_last_crafted_output(&mut self) {
        self.recipe_book.last_crafted = None;
    }

    /// Whether editing the search can change the book's remembered result.
    pub fn has_last_crafted_output(&self) -> bool {
        self.last_crafted_output().is_some()
    }

    /// Returns the selection only while its owning inventory window remains open.
    fn recipe_selection(&self) -> Option<&Selection> {
        self.recipe_book()?.selection.as_ref()
    }

    /// The ingredient an empty crafting cell at UI `slot` shows for the selected recipe.
    pub fn crafting_ghost_stack(&self, slot: u8) -> Option<&NetworkItemStack> {
        let index = self.crafting_grid().slots().position(|cell| cell == slot)?;
        if self.view().get(Cell::Craft(slot)).is_some() {
            return None;
        }
        self.recipe_selection()?.ghosts.get(index)?.as_ref()
    }

    /// The selected recipe's result, shown while the grid makes nothing.
    pub fn crafting_ghost_output(&self) -> Option<&NetworkItemStack> {
        Some(&self.recipe_selection()?.output)
    }

    /// Drops the selected recipe's ghosts, as a tab or filter change does.
    pub fn clear_recipe_selection(&mut self) {
        self.recipe_book.selection = None;
    }

    /// Any grid change after the placement ends the selection.
    pub(in crate::inventory_ledger) fn observe_recipe_selection(&mut self) {
        let grid = self.crafting_grid();
        let contents = self.grid_contents(grid);
        if self
            .recipe_selection()
            .is_some_and(|selection| selection.grid != contents)
        {
            self.clear_recipe_selection();
        }
    }
}

/// Each grid cell's ingredient with the recipe at the top left, or `None` when the recipe
/// needs a larger grid. Shapeless ingredients fill cells in order.
fn grid_layout(
    recipe: &RecipeHandle,
    grid: CraftingGrid,
) -> Option<Vec<Option<RecipeIngredientView>>> {
    let size = usize::from(grid.width());
    let views = recipe.ingredient_views();
    let mut cells = vec![None; size * size];
    if recipe.is_shapeless() {
        if views.len() > cells.len() {
            return None;
        }
        for (cell, view) in cells.iter_mut().zip(views) {
            *cell = view;
        }
        return Some(cells);
    }
    let (width, height) = recipe.dimensions();
    let (width, height) = (usize::from(width), usize::from(height));
    if width > size || height > size {
        return None;
    }
    for (index, view) in views.into_iter().enumerate() {
        cells[(index / width) * size + index % width] = view;
    }
    Some(cells)
}
