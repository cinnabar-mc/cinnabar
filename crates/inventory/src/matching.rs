use std::sync::Arc;

use protocol::{
    ItemRegistryEntry, RecipeCatalog, RecipeDefinition, RecipeRegistrySnapshot,
    VerifiedNetworkItemStack,
};

#[derive(Debug, Clone, Copy)]
pub enum ManualCraftCell<'a> {
    Unknown,
    Empty,
    Present(&'a VerifiedNetworkItemStack),
}

/// Display values only: no recipe ID, stack ID, prepared plan or send authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualCraftPreview {
    pub identifier: Arc<str>,
    pub count: u16,
    pub metadata: u32,
    pub block_runtime_id: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManualCraftMatch {
    Unavailable,
    NoMatch,
    Ambiguous,
    Unique(ManualCraftPreview),
}

/// Pure, bounded matching of the personal top-left, stride-two grid. Unknown
/// cells are unavailable; callers must retire stale cell authority to Unknown.
///
/// At most 8,192 catalog entries are visited; registry lookups are indexed.
/// Consumers should cache display output on catalog, registry and grid revision
/// changes, not scan every frame. Such a cache is never request authority.
pub fn match_manual_grid(
    catalog: &RecipeCatalog,
    session: u64,
    registry: &RecipeRegistrySnapshot,
    grid: &[ManualCraftCell<'_>; 4],
) -> ManualCraftMatch {
    match_manual_grid_where(catalog, session, registry, grid, |_| true)
}

/// Applies player discovery before deriving a passive preview from ingredient matches.
pub(crate) fn match_manual_grid_where(
    catalog: &RecipeCatalog,
    session: u64,
    registry: &RecipeRegistrySnapshot,
    grid: &[ManualCraftCell<'_>; 4],
    allowed: impl Fn(&protocol::RecipeHandle) -> bool,
) -> ManualCraftMatch {
    if session == 0 || catalog.session() != session || !catalog.is_available() {
        return ManualCraftMatch::Unavailable;
    }
    if grid
        .iter()
        .any(|cell| matches!(cell, ManualCraftCell::Unknown))
    {
        return ManualCraftMatch::Unavailable;
    }
    let grid = grid.map(|cell| match cell {
        ManualCraftCell::Present(stack) => Some(stack),
        ManualCraftCell::Unknown | ManualCraftCell::Empty => None,
    });
    let mut unique = None;
    for handle in catalog.crafting_recipes() {
        if !allowed(handle) {
            continue;
        }
        let recipe = handle.recipe();
        let Some(output) = matched_output(recipe, &grid, registry) else {
            continue;
        };
        if unique.is_some() {
            return ManualCraftMatch::Ambiguous;
        }
        unique = Some((output, recipe.output()));
    }
    unique.map_or(ManualCraftMatch::NoMatch, |(binding, output)| {
        ManualCraftMatch::Unique(ManualCraftPreview {
            identifier: Arc::clone(&binding.identifier),
            count: u16::from(output.count),
            metadata: u32::from(output.aux),
            block_runtime_id: output.block_runtime_id,
        })
    })
}

/// The registry entry `recipe` produces when `grid` holds exactly its ingredients.
fn matched_output<'a>(
    recipe: &RecipeDefinition,
    grid: &[Option<&VerifiedNetworkItemStack>; 4],
    registry: &'a RecipeRegistrySnapshot,
) -> Option<&'a ItemRegistryEntry> {
    let binding = |id| {
        registry
            .get(id)
            .filter(|entry| protocol::recipe_binding_supported(entry))
    };
    if !recipe.is_personal_named() {
        return None;
    }
    let (width, height) = recipe.dimensions();
    let (width, height) = (usize::from(width), usize::from(height));
    for (index, input) in grid.iter().enumerate() {
        let (column, row) = (index % 2, index / 2);
        let expected = (column < width && row < height)
            .then(|| recipe.ingredients()[row * width + column].as_ref())
            .flatten();
        let matches = match (expected, input) {
            (None, None) => true,
            (Some(expected), Some(stack)) => {
                stack.count() >= u16::from(expected.count())
                    && expected.accepts_metadata(stack.metadata())
                    && binding(stack.network_id())
                        .is_some_and(|entry| entry.identifier.as_ref() == expected.name())
            }
            _ => false,
        };
        if !matches {
            return None;
        }
    }
    binding(recipe.output().network_id).filter(|output| {
        output
            .negotiated_max_stack_size
            .is_some_and(|capacity| recipe.output().count <= capacity)
    })
}
