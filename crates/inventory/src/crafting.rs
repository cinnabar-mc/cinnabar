//! Crafting-table recipe identification for a player's 2x2 or 3x3 grid.
//!
//! Shaped recipes match their full extent at any offset in the grid (or its
//! mirror when the recipe allows); shapeless recipes match a one-to-one cell
//! assignment.

use protocol::{
    MAX_RECIPE_INGREDIENTS as MAX_INGREDIENTS, RecipeCatalog, RecipeDefinition as Recipe,
    RecipeHandle, RecipeIngredient as Ingredient, vanilla_tag_contains,
};

/// One occupied grid cell as the matcher sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CraftGridItem<'a> {
    pub identifier: &'a str,
    pub metadata: u32,
    pub count: u16,
    /// Tags the session item registry declares for this item.
    pub tags: &'a [std::sync::Arc<str>],
}

#[derive(Debug, Clone)]
pub enum CraftGridMatch {
    Unavailable,
    NoMatch,
    Ambiguous,
    Unique(RecipeHandle),
    /// A banner applied to a shield, or two damaged copies of one item repaired into one,
    /// through the advertised special recipe.
    Special(crate::inventory_ledger::SpecialCraft),
}

/// Whether a decoded ingredient view accepts an item and its declared tags.
pub fn ingredient_accepts(
    ingredient: &protocol::RecipeIngredientView,
    identifier: &str,
    metadata: u32,
    tags: &[std::sync::Arc<str>],
) -> bool {
    accepts_name(
        &ingredient.name,
        ingredient.tag,
        ingredient.aux,
        identifier,
        metadata,
        tags,
    )
}

/// Whether a decoded screen ingredient accepts an item and its declared tags.
pub fn screen_ingredient_accepts(
    ingredient: &protocol::ScreenIngredient,
    identifier: &str,
    metadata: u32,
    tags: &[std::sync::Arc<str>],
) -> bool {
    accepts_name(
        &ingredient.name,
        ingredient.tag,
        ingredient.aux,
        identifier,
        metadata,
        tags,
    )
}

/// Apply the existing tag-or-name matching rule to one decoded descriptor.
pub(crate) fn accepts_name(
    name: &str,
    tag: bool,
    aux: u16,
    identifier: &str,
    metadata: u32,
    tags: &[std::sync::Arc<str>],
) -> bool {
    if tag {
        tags.iter().any(|tag| &**tag == name)
            || vanilla_tag_contains(name, identifier) == Some(true)
    } else {
        name == identifier && (aux == protocol::RECIPE_ANY_AUX || u32::from(aux) == metadata)
    }
}

/// Whether one item satisfies the indexed nonempty ingredient for this many crafts.
#[must_use]
pub fn recipe_ingredient_accepts(
    recipe: &RecipeHandle,
    index: usize,
    item: &CraftGridItem<'_>,
    crafts: u8,
) -> bool {
    recipe
        .recipe()
        .ingredients()
        .iter()
        .flatten()
        .nth(index)
        .is_some_and(|ingredient| accepts(ingredient, item, u16::from(crafts)))
}

/// Apply one ingredient's identity, metadata and count requirements.
fn accepts(ingredient: &Ingredient, item: &CraftGridItem<'_>, crafts: u16) -> bool {
    let kind = if ingredient.is_tag() {
        // An unknown tag with no declaring item fails closed.
        item.tags.iter().any(|tag| **tag == *ingredient.name())
            || vanilla_tag_contains(ingredient.name(), item.identifier) == Some(true)
    } else {
        ingredient.name() == item.identifier && ingredient.accepts_metadata(item.metadata)
    };
    kind && u16::from(ingredient.count())
        .checked_mul(crafts)
        .is_some_and(|needed| item.count >= needed)
}

/// Identifies the unique recipe a `width`-by-`width` grid forms.
#[must_use]
pub fn match_crafting_grid(
    catalog: &RecipeCatalog,
    width: u8,
    grid: &[Option<CraftGridItem<'_>>],
) -> CraftGridMatch {
    match_crafting_grid_where(catalog, width, grid, |_| true)
}

/// Matches eligible recipes without allowing rejected variants to affect priority or ambiguity.
pub(crate) fn match_crafting_grid_where(
    catalog: &RecipeCatalog,
    width: u8,
    grid: &[Option<CraftGridItem<'_>>],
    allowed: impl Fn(&RecipeHandle) -> bool,
) -> CraftGridMatch {
    if !catalog.is_available()
        || !matches!(width, 2 | 3)
        || grid.len() != usize::from(width) * usize::from(width)
    {
        return CraftGridMatch::Unavailable;
    }
    // The lowest priority wins; recipes tied at it must agree on every result.
    let mut best: Option<(i32, RecipeHandle)> = None;
    let mut ambiguous = false;
    for handle in catalog.crafting_recipes() {
        if !allowed(handle) {
            continue;
        }
        let recipe = handle.recipe();
        let matched = if recipe.is_shapeless() {
            shapeless_matches(recipe, grid)
        } else {
            shaped_matches(recipe, width, grid, false)
                || (recipe.allows_mirror() && shaped_matches(recipe, width, grid, true))
        };
        if !matched {
            continue;
        }
        match &best {
            Some((priority, _)) if recipe.priority() > *priority => {}
            Some((priority, chosen)) if recipe.priority() == *priority => {
                ambiguous |= chosen.recipe().output() != recipe.output()
                    || !chosen.recipe().extra_outputs().eq(recipe.extra_outputs());
            }
            _ => {
                best = Some((recipe.priority(), handle.clone()));
                ambiguous = false;
            }
        }
    }
    match best {
        None => CraftGridMatch::NoMatch,
        Some(_) if ambiguous => CraftGridMatch::Ambiguous,
        Some((_, handle)) => CraftGridMatch::Unique(handle),
    }
}

/// Match a shaped recipe's full extent, empty edges included, at any offset on a 3x3 bench.
/// Cells beyond a smaller grid are empty, but a recipe larger than the grid never matches.
fn shaped_matches(
    recipe: &Recipe,
    width: u8,
    grid: &[Option<CraftGridItem<'_>>],
    mirrored: bool,
) -> bool {
    const BENCH: usize = 3;
    let width = usize::from(width);
    let (columns, rows) = recipe.dimensions();
    let (columns, rows) = (usize::from(columns), usize::from(rows));
    if columns > width || rows > width {
        return false;
    }
    if grid.iter().flatten().count() != recipe.ingredients().iter().flatten().count() {
        return false;
    }
    let fits_at = |top: usize, left: usize| {
        (0..rows).all(|row| {
            (0..columns).all(|column| {
                let source = if mirrored {
                    columns - 1 - column
                } else {
                    column
                };
                let (y, x) = (top + row, left + column);
                let cell = (y < width && x < width)
                    .then(|| grid[y * width + x].as_ref())
                    .flatten();
                match (&recipe.ingredients()[row * columns + source], cell) {
                    (None, None) => true,
                    (Some(ingredient), Some(item)) => accepts(ingredient, item, 1),
                    _ => false,
                }
            })
        })
    };
    (0..=BENCH - rows).any(|top| (0..=BENCH - columns).any(|left| fits_at(top, left)))
}

/// Match each shapeless ingredient to a distinct occupied grid cell.
fn shapeless_matches(recipe: &Recipe, grid: &[Option<CraftGridItem<'_>>]) -> bool {
    let ingredients: Vec<&Ingredient> = recipe.ingredients().iter().flatten().collect();
    let items: Vec<&CraftGridItem<'_>> = grid.iter().flatten().collect();
    if ingredients.len() != items.len() || items.len() > MAX_INGREDIENTS {
        return false;
    }
    assign(&ingredients, &items, 0, &mut [false; MAX_INGREDIENTS])
}

/// Backtracking one-to-one assignment; at most nine cells.
fn assign(
    ingredients: &[&Ingredient],
    items: &[&CraftGridItem<'_>],
    next: usize,
    used: &mut [bool; MAX_INGREDIENTS],
) -> bool {
    let Some(ingredient) = ingredients.get(next) else {
        return true;
    };
    for (index, item) in items.iter().enumerate() {
        if used[index] || !accepts(ingredient, item, 1) {
            continue;
        }
        used[index] = true;
        if assign(ingredients, items, next + 1, used) {
            return true;
        }
        used[index] = false;
    }
    false
}

#[cfg(test)]
mod tests;
