//! Runtime observations that must precede the HUD publication.

use crate::ui_runtime::{
    UiRuntime,
    book_screen::{BookSource, BookState},
    presentation::UiPresentationRuntime,
};
use std::sync::Arc;
use world::NbtValue;

/// Derives the armor stat from all four worn stacks, retaining unknown protection.
pub(super) fn armor(
    player_runtime: &player_state::PlayerState,
    runtime: &UiRuntime,
    authority: Option<client_world::ui_read::InventoryUi<'_>>,
) -> Option<u16> {
    let worn = runtime.local_armor(player_runtime);
    let worn = [&worn.helmet, &worn.chestplate, &worn.leggings, &worn.boots];
    let protection = worn.map(|stack| {
        if stack.is_empty() {
            Some(0)
        } else {
            authority.and_then(|authority| authority.item_armour(stack.network_id).protection())
        }
    });
    protection
        .into_iter()
        .try_fold(0u32, |sum, points| Some(sum.saturating_add(points?)))
        .map(|points| points.min(20) as u16)
}

/// Applies an authoritative lectern change before selecting the active screen.
pub(super) fn open_lectern(
    player_runtime: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    world: Option<client_world::ui_read::InventoryUi<'_>>,
) -> bool {
    if !runtime.inventory_open() {
        return false;
    }
    let current = runtime.screen_state().book.as_ref();
    if current.is_some_and(|book| matches!(book.source, BookSource::Held(_))) {
        return false;
    }
    let ledger = runtime.inventory_ledger(player_runtime);
    if ledger.window_kind() != Some(protocol::WindowKind::Lectern) {
        if current.is_none() {
            return false;
        }
        runtime.screen_state_mut().book = None;
        runtime.session.inventory_open =
            ledger.personal_inventory_desired_open() || ledger.storage_inventory_desired_open();
        return true;
    }
    let (Some(world), Some(position)) = (world, ledger.window_position()) else {
        return false;
    };
    let nbt = world.block_entity_compound(position.into());
    if let (Some(book), Some(nbt)) = (current, &nbt)
        && book.source == BookSource::Lectern(position)
        && book
            .lectern_nbt
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, nbt))
    {
        return false;
    }
    if let Some(book) = nbt.and_then(|nbt| lectern_book(position, nbt)) {
        runtime.open_book(book);
        return true;
    }
    // Losing the book dismisses the reader without a user exit packet.
    if runtime.screen_state_mut().book.take().is_some() {
        runtime.session.inventory_open = false;
        return true;
    }
    false
}

/// A present book can have zero pages. A saved spread of -1 invalidates the reader.
fn lectern_book(position: [i32; 3], nbt: Arc<world::NbtCompound>) -> Option<BookState> {
    if !matches!(nbt.get("hasBook"), Some(NbtValue::Byte(value)) if *value != 0) {
        return None;
    }
    let spread = match nbt.get("page") {
        Some(NbtValue::Int(-1)) => return None,
        Some(NbtValue::Int(page)) => *page,
        _ => 0,
    };
    let pages = nbt
        .compound("book")?
        .compound("tag")
        .and_then(|tag| tag.list("pages"))
        .unwrap_or_default()
        .iter()
        .map(|page| match page {
            NbtValue::Compound(page) => page.string("text").unwrap_or_default().to_owned(),
            _ => String::new(),
        })
        .collect();
    let mut state = BookState::new(
        BookSource::Lectern(position),
        pages,
        false,
        String::new(),
        String::new(),
    );
    state.page = usize::try_from(spread).unwrap_or_default() * 2;
    state.lectern_nbt = Some(nbt);
    Some(state)
}

/// Logs changed HUD counters once after the frame has been captured.
pub(super) fn note_diagnostics(runtime: &UiRuntime, presentation: &mut UiPresentationRuntime) {
    let diagnostics = runtime.gameplay_hud().diagnostics();
    if diagnostics != presentation.hud.last_hud_diagnostics {
        tracing::debug!(
            skipped_effect_actions = diagnostics.skipped_effect_actions,
            evicted_effects = diagnostics.evicted_effects,
            odd_metadata_values = diagnostics.odd_metadata_values,
            dropped_inventory_events = diagnostics.dropped_inventory_events,
            unknown_container_events = diagnostics.unknown_container_events,
            odd_attribute_values = diagnostics.odd_attribute_values,
            odd_hud_packets = diagnostics.odd_hud_packets,
            oversized_chat_rows = diagnostics.oversized_chat_rows,
            unknown_effect_ids = diagnostics.unknown_effect_ids,
            "gameplay HUD skipped odd remote data"
        );
        presentation.hud.last_hud_diagnostics = diagnostics;
    }
}
