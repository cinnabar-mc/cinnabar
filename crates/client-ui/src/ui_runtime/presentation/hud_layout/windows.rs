//! What the open container window shows beyond the ledger: icons, titles and tooltip lines.

use std::sync::Arc;

use ui::IconRef;
use ui_screens::container_actions::STONECUTTER_CELLS;
use ui_screens::containers::bundle_tooltip::BundleTooltip;

static EMPTY_FURNACE_ICONS: std::sync::LazyLock<Arc<[Option<IconRef>]>> =
    std::sync::LazyLock::new(|| Arc::from([]));
const UI_ICON_SLOTS: usize = protocol::UI_SLOT_COUNT;

/// One tooltip line and its color.
#[derive(Clone, Debug, PartialEq)]
pub struct TooltipLine {
    pub text: String,
    pub color: [u8; 4],
}

/// Item icons for the UI-slot cells, station results and recipe lists.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowIcons {
    pub ui: [Option<IconRef>; UI_ICON_SLOTS],
    /// Output icons of the stonecutter's recipe cells.
    pub recipe: Vec<Option<IconRef>>,
    /// The result a recipe screen would produce now, drawn while the server
    /// previews none.
    pub recipe_output: Option<ui_screens::container_source::StationOutput>,
    /// Icons of the recipe book's entries, in list order.
    pub book_entries: Vec<Option<IconRef>>,
    pub furnace_entries: Arc<[Option<IconRef>]>,
}

impl WindowIcons {
    /// Whether any icon but the recipe book's entries differs from `other`'s; captures borrow
    /// those entries from the retained frame rather than copying them.
    pub(in crate::ui_runtime::presentation) fn differs_besides_book(&self, other: &Self) -> bool {
        let Self {
            ui,
            recipe,
            recipe_output,
            book_entries: _,
            furnace_entries,
        } = self;
        *ui != other.ui
            || *recipe != other.recipe
            || *recipe_output != other.recipe_output
            || *furnace_entries != other.furnace_entries
    }
}

impl Default for WindowIcons {
    fn default() -> Self {
        Self {
            ui: [None; UI_ICON_SLOTS],
            recipe: vec![None; STONECUTTER_CELLS],
            recipe_output: None,
            book_entries: Vec::new(),
            furnace_entries: Arc::clone(&EMPTY_FURNACE_ICONS),
        }
    }
}

/// Resolved strings for the open screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowText {
    /// The actor or block entity's custom name, which vanilla shows unlocalized.
    pub custom_title: Option<String>,
    /// The open block entity's NBT `id` (`Chest`, `Barrel`, …).
    pub block_entity: Option<String>,
    pub tooltip: Vec<TooltipLine>,
    /// The hovered bundle's tooltip, which shows in place of `tooltip`.
    pub bundle: Option<BundleTooltip>,
}
