//! Text and artwork projected for the active container screen.

use super::item_icons::ItemResolver;
use crate::ui_runtime::{
    UiRuntime,
    presentation::{self, UiPresentationRuntime},
};
use presentation::{
    hud_layout::{WindowIcons, WindowText},
    inventory_pointer::InventoryScreen,
};

/// Resolves the active screen after any lectern observation, then captures its text and artwork.
pub(super) fn capture(
    player_runtime: &player_state::PlayerState,
    items: &ItemResolver<'_>,
    world: Option<client_world::ui_read::InventoryUi<'_>>,
    window_icons: &mut WindowIcons,
) -> (WindowText, bool) {
    let runtime = items.runtime;
    let inventory_screen = InventoryScreen::of_runtime(player_runtime, runtime);
    let mut window_text = WindowText::default();
    let mut book_changed = false;
    if items
        .presentation
        .inventory_preparation_needed(player_runtime, runtime)
    {
        book_changed |=
            super::recipes::recipe_entries(player_runtime, items, inventory_screen, window_icons);
    }
    if runtime.inventory_open() {
        capture_titles(player_runtime, runtime, world, &mut window_text);
        book_changed |=
            super::recipes::recipe_entries(player_runtime, items, inventory_screen, window_icons);
        super::recipes::screen_outputs(player_runtime, items, window_icons);
        capture_tooltip(player_runtime, items, &mut window_text);
    }
    (window_text, book_changed)
}

/// Captures the window's custom title and the block entity that picks its screen.
fn capture_titles(
    player_runtime: &player_state::PlayerState,
    runtime: &UiRuntime,
    world: Option<client_world::ui_read::InventoryUi<'_>>,
    window_text: &mut WindowText,
) {
    let ledger = runtime.inventory_ledger(player_runtime);
    // Actor-backed server menus carry their title on the owning actor, preferring its filtered name.
    // Keep formatting markers intact: resource-pack layouts use them.
    window_text.custom_title = ledger
        .virtual_container_title()
        .map(|title| {
            runtime
                .translation(title)
                .map_or_else(|| title.to_string(), |translated| translated.to_string())
        })
        .or_else(|| {
            ledger.trading().map(|trade| {
                runtime
                    .translation(&trade.title)
                    .map_or_else(|| trade.title.to_string(), |title| title.to_string())
            })
        })
        .or_else(|| {
            ledger
                .window_actor()
                .and_then(|actor| world?.actor_container_name(actor))
                .map(|name| name.to_string())
                .or_else(|| {
                    ledger
                        .window_position()
                        .and_then(|position| world?.block_entity_custom_name(position.into()))
                })
        });
    window_text.block_entity = runtime
        .session
        .storage_block
        .as_ref()
        .map(|(_, block_entity)| block_entity.to_string());
}

/// Adds the hovered item's tooltip, mod tooltip lines, and bundle contents in display order.
fn capture_tooltip(
    player_runtime: &player_state::PlayerState,
    items: &ItemResolver<'_>,
    window_text: &mut WindowText,
) {
    let runtime = items.runtime;
    let presentation = items.presentation;
    // The tooltip follows the hovered cell's stack.
    let hovered = super::hovered_stack(player_runtime, runtime);
    if let Some((stack, name)) = hovered {
        if let Some(name) = name.as_deref()
            && matches!(
                runtime.screen_state().hover,
                Some(ui_screens::container_actions::InventoryCellHit::RecipeBook(
                    _
                ))
            )
        {
            window_text.tooltip = vec![presentation::inventory_tooltip::group_heading(name)];
            return;
        }
        let identifier = items.identifier(&stack);
        window_text.tooltip = presentation::inventory_tooltip::tooltip_lines(
            runtime,
            runtime.inventory_ledger(player_runtime),
            &stack,
            identifier.as_deref(),
            name.as_deref(),
        );
        if let Some(identifier) = identifier.as_deref() {
            window_text.tooltip.extend(
                presentation
                    .mod_ui()
                    .mod_presentation()
                    .tooltip_lines(identifier, stack.metadata)
                    .map(|line| presentation::hud_layout::TooltipLine {
                        text: line.text.clone(),
                        color: line.color.map(|channel| (channel * 255.).round() as u8),
                    }),
            );
        }
        window_text
            .tooltip
            .extend(presentation::inventory_tooltip::bundle_lines(
                runtime.inventory_ledger(player_runtime),
                &stack,
                runtime.screen_state().bundle_cell,
                |held| {
                    items
                        .identifier(held)
                        .map_or_else(|| "?".to_owned(), |id| runtime.localized_item_name(&id))
                },
            ));
    }
}

/// Starts a capture's icons from the retained recipe-book entries, moved out rather than copied.
pub(super) fn retained_icons(presentation: &mut UiPresentationRuntime) -> WindowIcons {
    WindowIcons {
        book_entries: std::mem::take(&mut presentation.hud.hud_frame.window_icons.book_entries),
        ..WindowIcons::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_screens::container_actions::InventoryCellHit;

    /// The list ran oldest first and cut off at eight, so a selection could be out of sight.
    #[test]
    fn a_bundle_lists_its_newest_stack_first_and_marks_the_selected_one() {
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = crate::test_support::bundle_session(&mut player, &[1, 2, 3]);
        runtime
            .screen_state_mut()
            .set_hover(Some(InventoryCellHit::Player(0)));
        let view = crate::test_support::mini_engine_presentation();
        let listed = |runtime: &UiRuntime| -> Vec<(String, bool)> {
            let items = ItemResolver {
                runtime,
                presentation: &view,
                authority: None,
            };
            let mut window_text = WindowText::default();
            capture_tooltip(&player, &items, &mut window_text);
            // The first line names the bundle.
            window_text.tooltip[1..]
                .iter()
                .map(|line| (line.text.clone(), line.color == [85, 255, 85, 255]))
                .collect()
        };
        let lines = |selected: Option<usize>| {
            ["3x ?", "2x ?", "1x ?"]
                .into_iter()
                .enumerate()
                .map(|(row, text)| (text.to_owned(), selected == Some(row)))
                .collect::<Vec<_>>()
        };
        assert_eq!(listed(&runtime), lines(None));
        runtime.scroll_bundle(&player, [-1.0, -1.0]);
        assert_eq!(listed(&runtime), lines(Some(1)));
    }

    #[test]
    fn closed_inventory_capture_retains_prepared_book_artwork() {
        let mut presentation = crate::test_support::mini_engine_presentation();
        let icon = ui::IconRef {
            page: 0,
            uv: [1; 4],
            color_mask: None,
            glint: false,
        };
        let expected = vec![Some(icon); 2048];
        let _ = retained_icons(&mut presentation);
        presentation.hud_frame_mut().window_icons.book_entries = expected.clone();
        let (captured, allocations) = test_alloc::count(|| retained_icons(&mut presentation));
        assert_eq!(captured.book_entries.len(), expected.len());
        assert_eq!(captured.book_entries, expected);
        assert!(
            allocations < 2,
            "closed capture copied prepared artwork {allocations} times"
        );
    }
}
