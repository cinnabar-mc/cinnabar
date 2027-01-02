//! Text and artwork projected for the active container screen.

use super::item_icons::ItemResolver;
use crate::ui_runtime::{
    UiRuntime,
    presentation::{self, UiPresentationRuntime},
};
use presentation::{
    hud_layout::{TooltipLine, WindowIcons, WindowText},
    inventory_pointer::InventoryScreen,
};
use ui_screens::containers::bundle_tooltip::{BundleCell, BundleTooltip};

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

/// Adds the hovered item's tooltip and mod tooltip lines, or a bundle's own tooltip.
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
        let mod_lines = identifier.as_deref().into_iter().flat_map(|identifier| {
            presentation
                .mod_ui()
                .mod_presentation()
                .tooltip_lines(identifier, stack.metadata)
                .map(|line| TooltipLine {
                    text: line.text.clone(),
                    color: line.color.map(|channel| (channel * 255.).round() as u8),
                })
        });
        if runtime.inventory_ledger(player_runtime).is_bundle(&stack) {
            window_text.bundle = Some(bundle_tooltip(
                player_runtime,
                items,
                &stack,
                name.as_deref(),
                mod_lines,
            ));
            return;
        }
        window_text.tooltip = presentation::inventory_tooltip::tooltip_lines(
            runtime,
            runtime.inventory_ledger(player_runtime),
            &stack,
            identifier.as_deref(),
            name.as_deref(),
        );
        window_text.tooltip.extend(mod_lines);
    }
}

/// What the tooltip of the hovered `bundle` shows. Vanilla has no room for `mod_lines`, so they
/// join the selected stack's name above the box.
fn bundle_tooltip(
    player_runtime: &player_state::PlayerState,
    items: &ItemResolver<'_>,
    bundle: &protocol::NetworkItemStack,
    stated_name: Option<&str>,
    mod_lines: impl Iterator<Item = TooltipLine>,
) -> BundleTooltip {
    let runtime = items.runtime;
    let ledger = runtime.inventory_ledger(player_runtime);
    let name = |stack: &protocol::NetworkItemStack, stated: Option<&str>| {
        presentation::inventory_tooltip::name_line(
            runtime,
            items.identifier(stack).as_deref(),
            stack.metadata,
            stated,
            &runtime.stack_facts(stack).display,
        )
    };
    let cells: Vec<_> = ledger
        .bundle_tooltip(bundle)
        .map(|(index, stack)| BundleCell {
            index,
            stack: stack.clone(),
            icon: items.icon(stack, None),
            durability: items.durability(stack, None),
        })
        .collect();
    let selected = runtime
        .screen_state()
        .bundle_cell
        .and_then(|selected| cells.iter().find(|cell| cell.index == selected));
    let caption: Vec<_> = selected
        .and_then(|cell| name(&cell.stack, None))
        .into_iter()
        .chain(mod_lines)
        .collect();
    let identifier = items.identifier(bundle);
    let own_description = identifier.as_deref().and_then(|identifier| {
        let item = identifier.strip_prefix("minecraft:").unwrap_or(identifier);
        runtime.translation(&format!("item.{item}.empty.description"))
    });
    BundleTooltip {
        // Native falls back to the untranslated word.
        name: name(bundle, stated_name).map_or_else(|| "Bundle".to_owned(), |line| line.text),
        grid: ledger.bundle_grid(bundle),
        selected: selected.map(|cell| cell.index),
        cells,
        caption: presentation::forms::containers::tooltip_text(&caption).unwrap_or_default(),
        fill: ledger.bundle_fill(bundle),
        empty_description: own_description
            .or_else(|| runtime.translation("item.bundle.empty.description"))
            .map(|text| text.to_string())
            .unwrap_or_default(),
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

    #[test]
    fn a_bundle_tooltip_shows_its_newest_stack_first_and_marks_the_selected_one() {
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = crate::test_support::bundle_session(&mut player, &[1, 2, 3]);
        runtime
            .screen_state_mut()
            .set_hover(Some(InventoryCellHit::Player(0)));
        let view = crate::test_support::mini_engine_presentation();
        let captured = |runtime: &UiRuntime| {
            let items = ItemResolver {
                runtime,
                presentation: &view,
                authority: None,
            };
            let mut window_text = WindowText::default();
            capture_tooltip(&player, &items, &mut window_text);
            // The bundle's own tooltip draws in place of the hover text.
            assert_eq!(window_text.tooltip, []);
            window_text.bundle.unwrap()
        };
        let tooltip = captured(&runtime);
        let cells: Vec<_> = tooltip
            .cells
            .iter()
            .map(|cell| (cell.index, cell.stack.count))
            .collect();
        // Three stacks leave the first of four cells blank.
        assert_eq!(cells, [(1, 3), (2, 2), (3, 1)]);
        assert_eq!((tooltip.grid.columns, tooltip.grid.rows), (4, 1));
        assert_eq!(tooltip.fill, (6, 64));
        assert_eq!((tooltip.selected, tooltip.caption.as_str()), (None, ""));
        runtime.scroll_bundle(&player, [-1.0, -1.0]);
        assert_eq!(captured(&runtime).selected, Some(2));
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
