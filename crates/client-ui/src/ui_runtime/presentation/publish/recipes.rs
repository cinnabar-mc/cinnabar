//! Artwork for the open container's recipe lists and station previews.

use super::item_icons::ItemResolver;
use crate::ui_runtime::presentation::{
    self, hud_layout::WindowIcons, inventory_pointer::InventoryScreen,
};
use std::borrow::Cow;

/// Captures the engine recipe list with its existing cache generation; whether the recipe
/// book's entries changed.
pub(super) fn recipe_entries(
    player_runtime: &player_state::PlayerState,
    items: &ItemResolver<'_>,
    inventory_screen: InventoryScreen,
    window_icons: &mut WindowIcons,
) -> bool {
    let runtime = items.runtime;
    let presentation = items.presentation;
    if matches!(
        inventory_screen,
        InventoryScreen::Personal
            | InventoryScreen::Workbench
            | InventoryScreen::Creative
            | InventoryScreen::Window(
                protocol::WindowKind::Furnace
                    | protocol::WindowKind::BlastFurnace
                    | protocol::WindowKind::Smoker,
                _
            )
    ) && presentation::forms::recipe_book_shown(player_runtime, runtime)
    {
        // Entries resolve icons like slots do, so enchanted and foil items glint here too.
        let icon = |stack: &protocol::NetworkItemStack| items.icon(stack, None);
        if ui_screens::furnace_book::active(player_runtime) {
            window_icons.furnace_entries = presentation::forms::furnace_book::icons(
                player_runtime,
                runtime,
                presentation.session_icon_generation(),
                icon,
            );
        } else {
            let sources = presentation::forms::BookIconSources {
                registry: items.authority.map(|authority| {
                    std::sync::Arc::clone(authority.item_presentation_generation())
                }),
                catalog: presentation.images.icon_catalog.clone(),
                session_icons: presentation.session_icon_generation(),
                dials: presentation.dial_frames(),
            };
            let icons =
                presentation::forms::recipe_book_icons(player_runtime, runtime, sources, icon);
            if window_icons.book_entries[..] != icons[..] {
                window_icons.book_entries.resize(icons.len(), None);
                window_icons.book_entries.copy_from_slice(&icons);
                return true;
            }
        }
    }
    false
}

/// The stack sources shared by atlas preparation and container preview rendering.
#[derive(Default)]
pub(super) struct ScreenPreviews<'a> {
    choices: Option<Vec<Option<Cow<'a, protocol::NetworkItemStack>>>>,
    output: Option<Cow<'a, protocol::NetworkItemStack>>,
}

impl ScreenPreviews<'_> {
    /// Visits the same nonempty stacks that the container preview will draw.
    pub(super) fn stacks(&self) -> impl Iterator<Item = &protocol::NetworkItemStack> {
        self.choices
            .iter()
            .flat_map(|choices| choices.iter().flatten())
            .chain(self.output.iter())
            .map(|stack| stack.as_ref())
    }
}

/// Selects station and trading previews before any consumer retains their icon addresses.
pub(super) fn screen_previews<'a>(
    player: &'a player_state::PlayerState,
    runtime: &crate::ui_runtime::UiRuntime,
) -> ScreenPreviews<'a> {
    let ledger = runtime.inventory_ledger(player);
    let Some(kind) = ledger.window_kind() else {
        return ScreenPreviews::default();
    };
    if let Some(trade) = ledger.trading() {
        let choices = trade
            .offers
            .iter()
            .flat_map(|offer| {
                offer
                    .inputs
                    .iter()
                    .chain(std::iter::once(&offer.output))
                    .map(|stack| {
                        stack.as_ref().map(|stack| {
                            if stack.metadata == u32::from(protocol::RECIPE_ANY_AUX) {
                                let mut preview = stack.clone();
                                preview.metadata = 0;
                                Cow::Owned(preview)
                            } else {
                                Cow::Borrowed(stack)
                            }
                        })
                    })
            })
            .collect();
        return ScreenPreviews {
            choices: Some(choices),
            output: ledger.trade_output().map(Cow::Borrowed),
        };
    }
    let choices = (kind == protocol::WindowKind::Stonecutter).then(|| {
        let mut choices: Vec<_> = runtime
            .stonecutter_options(player)
            .iter()
            .take(ui_screens::container_actions::STONECUTTER_CELLS)
            .map(|recipe| {
                recipe
                    .output
                    .as_ref()
                    .map(|output| Cow::Owned(output.stack()))
            })
            .collect();
        choices.resize(ui_screens::container_actions::STONECUTTER_CELLS, None);
        choices
    });
    // The cartography result carries the box's name even when the server states it.
    let output = ledger
        .created_output_stack()
        .is_none_or(|_| kind == protocol::WindowKind::Cartography)
        .then(|| {
            match kind {
                protocol::WindowKind::Anvil => runtime.anvil_output(player),
                protocol::WindowKind::Grindstone => runtime.grindstone_output(player),
                protocol::WindowKind::Smithing => player.inventory.predicted_smithing_trim(),
                protocol::WindowKind::Cartography => runtime.cartography_output(player),
                _ => None,
            }
            .or_else(|| {
                runtime
                    .predicted_screen_output(player)
                    .map(|output| output.stack())
            })
        })
        .flatten()
        .map(Cow::Owned);
    ScreenPreviews { choices, output }
}

/// Resolves artwork from the same station preview stacks used by atlas preparation.
pub(super) fn screen_outputs(
    player_runtime: &player_state::PlayerState,
    items: &ItemResolver<'_>,
    window_icons: &mut WindowIcons,
) {
    let ledger = items.runtime.inventory_ledger(player_runtime);
    let previews = screen_previews(player_runtime, items.runtime);
    if let Some(choices) = previews.choices {
        window_icons.recipe = choices
            .iter()
            .map(|stack| stack.as_ref().and_then(|stack| items.icon(stack, None)))
            .collect();
    }
    if let Some(stack) = previews.output {
        let names_map = ledger.window_kind() == Some(protocol::WindowKind::Cartography);
        let default_name = names_map
            .then(|| items.identifier(&stack))
            .flatten()
            .map(|identifier| items.runtime.localized_item_name(&identifier).into());
        window_icons.recipe_output = Some(ui_screens::container_source::StationOutput {
            icon: items.icon(&stack, None),
            durability: items.durability(&stack, None),
            default_name,
            stack: stack.into_owned(),
        });
    }
}
