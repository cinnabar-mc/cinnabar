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

enum LecternObservation {
    Unchanged,
    Changed,
    MissingBook { pending_open: Option<u64> },
}

/// Opens a newly admitted window in time for this frame, leaving turns to the game tick.
pub(super) fn open_lectern(
    player: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    world: Option<client_world::ui_read::InventoryUi<'_>>,
) -> bool {
    matches!(
        observe_lectern(player, runtime, world, None),
        LecternObservation::Changed
    )
}

impl UiRuntime {
    /// Restores the saved spread once per game tick before input, even without a server reply.
    /// A first read can miss the book until the world commits through the window open.
    pub fn tick_lectern(
        &mut self,
        player: &mut player_state::PlayerState,
        world: client_world::ui_read::InventoryUi<'_>,
        tick: u64,
        committed_sequence: impl FnOnce() -> u64,
    ) -> bool {
        match observe_lectern(player, self, Some(world), Some(tick)) {
            LecternObservation::Unchanged => false,
            LecternObservation::Changed => true,
            LecternObservation::MissingBook { pending_open } => {
                // Only retire a previous reader while the new window awaits its block entity.
                if pending_open.is_some_and(|open| committed_sequence() < open) {
                    return self.screen_state_mut().book.take().is_some();
                }
                // Losing the book dismisses the window without a user exit update.
                self.screen_state_mut().book = None;
                self.close_inventory(player);
                true
            }
        }
    }
}

/// Only the first observation of a tick can supersede a local page turn.
fn observe_lectern(
    player: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    world: Option<client_world::ui_read::InventoryUi<'_>>,
    tick: Option<u64>,
) -> LecternObservation {
    use LecternObservation::{Changed, MissingBook, Unchanged};

    if !runtime.inventory_open() {
        return Unchanged;
    }
    let current = runtime.screen_state_mut().book.as_mut();
    if current
        .as_ref()
        .is_some_and(|book| matches!(book.source, BookSource::Held(_)))
    {
        return Unchanged;
    }
    let ledger = player.inventory.ledger();
    if ledger.window_kind() != Some(protocol::WindowKind::Lectern) {
        if current.is_none() {
            return Unchanged;
        }
        runtime.screen_state_mut().book = None;
        runtime.session.inventory_open =
            ledger.personal_inventory_desired_open() || ledger.storage_inventory_desired_open();
        return Changed;
    }
    let (Some(world), Some(position)) = (world, ledger.window_position()) else {
        return Unchanged;
    };
    let open_sequence = ledger.window_open_sequence();
    let current = current.filter(|book| {
        book.source == BookSource::Lectern(position) && book.lectern_open_sequence == open_sequence
    });
    if current
        .as_ref()
        .is_some_and(|book| tick.is_none() || book.lectern_tick == tick)
    {
        return Unchanged;
    }
    let pending_open = open_sequence.filter(|_| current.is_none());
    let Some(nbt) = world.block_entity_compound(position.into()) else {
        return MissingBook { pending_open };
    };
    let Some(page) = lectern_page(&nbt) else {
        return MissingBook { pending_open };
    };
    if let Some(book) = current
        && book
            .lectern_nbt
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &nbt))
    {
        book.lectern_tick = tick;
        if book.page == page {
            return Unchanged;
        }
        book.page = page;
        return Changed;
    }
    let mut book = lectern_book(position, nbt, page);
    book.lectern_open_sequence = open_sequence;
    book.lectern_tick = tick;
    runtime.open_book(book);
    Changed
}

/// A present book can have zero pages. A saved spread of -1 invalidates the reader.
fn lectern_page(nbt: &world::NbtCompound) -> Option<usize> {
    if !matches!(nbt.get("hasBook"), Some(NbtValue::Byte(value)) if *value != 0) {
        return None;
    }
    nbt.compound("book")?;
    let spread = match nbt.get("page") {
        Some(NbtValue::Int(-1)) => return None,
        Some(NbtValue::Int(page)) => *page,
        _ => 0,
    };
    Some(usize::try_from(spread).unwrap_or_default() * 2)
}

/// Converts the saved book's individual pages for the two-page reader.
fn lectern_book(position: [i32; 3], nbt: Arc<world::NbtCompound>, page: usize) -> BookState {
    let pages = nbt
        .compound("book")
        .and_then(|book| book.compound("tag"))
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
    state.page = page;
    state.lectern_nbt = Some(nbt);
    state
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
