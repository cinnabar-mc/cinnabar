//! Authoritative inventory event admission.
//!
//! Packet windows and named response containers have separate address rules.
//! Each admitted write resolves onto one retained cell; unknown addresses are
//! counted and skipped without ending the session.

use protocol::{
    CanonicalCell, ContainerIdentity, InventoryContentEvent, InventoryEvent, NetworkItemStack,
    SlotIdentity, project_container_cell,
};

use super::cells::{ARMOR_CELLS, CellSurface, FIRST_CRAFT_SLOT, Held};
use super::control::ControlWindow;
use super::helpers::valid_storage_window_id;
use super::{
    Cell, LARGE_STORAGE_SLOT_COUNT, PLAYER_INVENTORY_SLOT_COUNT, PlayerInventoryLedger,
    SMALL_STORAGE_SLOT_COUNT, StorageWindow, restatement::BeforeRewrite,
};

impl PlayerInventoryLedger {
    /// The shared world FIFO position that opened this window, if admitted from the network.
    #[must_use]
    pub fn window_open_sequence(&self) -> Option<u64> {
        self.storage.as_ref()?.open_sequence
    }

    /// Only an event that installs a new window generation sets its FIFO position. Returns
    /// whether `event` only rewrote cells with what they already held.
    pub(crate) fn apply_sequenced(&mut self, event: &InventoryEvent, sequence: u64) -> bool {
        let previous = self.storage_generation();
        let before = BeforeRewrite::of(self, event);
        self.apply(event);
        if let Some(window) = &mut self.storage
            && previous != Some(window.generation)
        {
            window.open_sequence = Some(sequence);
        }
        let Some(cells) = before.and_then(|before| before.restated_cells(self)) else {
            return false;
        };
        self.confirmed = cells;
        true
    }

    pub fn apply(&mut self, event: &InventoryEvent) {
        self.personal_writes = 0;
        for update in event.slot_updates() {
            tracing::debug!(target: "cinnabar::inventory_requests",
                identity = ?update.identity, network_id = update.stack.network_id,
                stack_id = update.stack.stack_network_id, count = update.stack.count,
                "authoritative inventory slot");
        }
        if let InventoryEvent::Content(content) = event {
            tracing::debug!(target: "cinnabar::inventory_requests",
                container = ?content.container, slots = content.slots.len(),
                items = ?content.slots.iter().take(PLAYER_INVENTORY_SLOT_COUNT)
                    .map(|stack| (stack.network_id, stack.stack_network_id, stack.count))
                    .collect::<Vec<_>>(),
                "authoritative inventory content");
        }
        self.admit(event);
        self.refold();
        self.reconcile_personal();
    }

    fn admit(&mut self, event: &InventoryEvent) {
        match event {
            // Recipe execution is not activated by protocol admission alone.
            InventoryEvent::Recipes(_) => {}
            InventoryEvent::Authority(authority) => {
                let changed = self
                    .authority
                    .is_some_and(|previous| previous != *authority);
                if changed {
                    self.confirmed.clear_result();
                    self.personal = None;
                    self.confirmed.set(Cell::Cursor, None);
                    self.storage = None;
                    self.pending_virtual_closes.clear();
                    self.unconfirmed_virtual_closes.clear();
                    self.controls.personal.desired_open = false;
                    self.controls.storage.desired_open = false;
                    self.controls.personal_open_omitted = false;
                    self.discard_requests(|_| true);
                }
                self.authority = Some(*authority);
                if changed {
                    self.verify_backing_authority();
                }
            }
            InventoryEvent::Open(open) => self.apply_open(*open),
            InventoryEvent::Trade(trade) => self.apply_trade(trade),
            InventoryEvent::Close(close) => self.apply_close(*close),
            InventoryEvent::VirtualOpen(open) => self.apply_virtual_open(open),
            InventoryEvent::VirtualClose(close) => self.apply_virtual_close(*close),
            InventoryEvent::RegistryCleanup(removed) => self.apply_bundle_cleanup(removed),
            InventoryEvent::Content(content) => self.apply_content(content),
            InventoryEvent::Slot(update) => {
                self.apply_slot_update(
                    update.identity,
                    &update.stack,
                    update.storage_item.as_ref(),
                );
            }
            InventoryEvent::Transaction(transaction) => {
                self.skipped_unknown_containers = self
                    .skipped_unknown_containers
                    .saturating_add(transaction.skipped_actions as u64);
                if transaction.skipped_actions != 0 {
                    tracing::warn!(target: "cinnabar::inventory_requests",
                        count = transaction.skipped_actions,
                        "skipped unsupported normal transaction actions");
                }
                if transaction.slots.iter().any(|update| {
                    update.identity.container.window_id
                        == Some(protocol::PLAYER_INVENTORY_WINDOW_ID)
                        && usize::from(update.identity.slot) >= self.confirmed.player_len()
                }) {
                    self.skipped_unknown_containers = self
                        .skipped_unknown_containers
                        .saturating_add(transaction.slots.len() as u64);
                    return;
                }
                for update in transaction.slots.iter() {
                    let mut identity = update.identity;
                    if identity.container.window_id == Some(protocol::OFFHAND_WINDOW_ID) {
                        identity.container = ContainerIdentity {
                            window_id: None,
                            slot_type: Some(protocol::CONTAINER_NAME_OFFHAND),
                            dynamic_id: None,
                        };
                    }
                    self.apply_slot_update(identity, &update.stack, None);
                }
            }
            InventoryEvent::Response(event) => self.apply_response(event),
            InventoryEvent::Data(data) => self.apply_window_data(data),
            InventoryEvent::EnchantOptions(options) => {
                if self.storage.is_some() {
                    self.enchant_options = Some(std::sync::Arc::clone(&options.options));
                }
            }
            InventoryEvent::Creative(content) => self.creative = Some(content.clone()),
            InventoryEvent::Trims(registry) => self.trims = registry.clone(),
            InventoryEvent::ArmorDamage(event) => self.apply_armor_damage(event),
            _ => {}
        }
    }

    /// Admits one authoritative content rewrite through the canonical
    /// projection. A content payload addresses its surface from index zero,
    /// so the projected first cell identifies the surface.
    fn apply_content(&mut self, content: &InventoryContentEvent) {
        self.trace_storage_sized_content(content);
        if self.apply_ui_content(content) || self.apply_registry_content(content) {
            return;
        }
        if content.container.window_id != Some(protocol::OFFHAND_WINDOW_ID)
            && self.apply_ordinary_content(content.container, &content.slots)
        {
            return;
        }
        if content.container.window_id == Some(protocol::DYNAMIC_STORAGE_WINDOW_ID)
            && content.container.slot_type == Some(protocol::CONTAINER_NAME_DYNAMIC)
        {
            if let Some(id) = content.container.dynamic_id
                && self.admit_bundle_key(id, Some(&content.storage_item))
            {
                self.apply_bundle_content(id, &content.slots);
            } else {
                self.note_unrouted_container();
            }
            return;
        }
        match project_container_cell(&content.container, 0) {
            Some(CanonicalCell::PlayerInventory(_)) => {
                let count = content.slots.len().min(PLAYER_INVENTORY_SLOT_COUNT);
                for index in 0..self.confirmed.player_len().max(count) {
                    self.prepare_authoritative_cell(Cell::Inventory(index as u8));
                    self.note_authoritative_write(Cell::Inventory(index as u8));
                }
                self.confirmed.replace_player(&content.slots[..count]);
                self.known.fill(true);
                self.surface_refreshed(CellSurface::Player);
            }
            Some(CanonicalCell::Cursor) => {
                // The cursor holds exactly one cell; anything else is odd
                // remote data addressed to the cursor surface.
                if let [stack] = content.slots.as_ref() {
                    self.set_authoritative_cell(Cell::Cursor, Held::new(stack));
                    self.surface_refreshed(CellSurface::Cursor);
                } else {
                    self.note_unrouted_container();
                }
            }
            Some(CanonicalCell::Armor(_)) => {
                for (slot, stack) in content.slots.iter().take(ARMOR_CELLS).enumerate() {
                    self.set_authoritative_cell(Cell::Armor(slot as u8), Held::new(stack));
                }
                if content.slots.len() >= ARMOR_CELLS - 1 {
                    self.surface_refreshed(CellSurface::Armor);
                }
            }
            Some(CanonicalCell::Offhand) => {
                if let Some(stack) = content.slots.first() {
                    self.set_authoritative_cell(Cell::Offhand, Held::new(stack));
                    self.surface_refreshed(CellSurface::Offhand);
                } else {
                    self.note_unrouted_container();
                }
            }
            Some(CanonicalCell::UiSlot(slot)) => match content.slots.as_ref() {
                [stack] => {
                    self.set_authoritative_cell(Cell::Craft(slot), Held::new(stack));
                }
                _ => self.note_unrouted_container(),
            },
            Some(
                CanonicalCell::GenericStorage { .. }
                | CanonicalCell::WindowSlot { .. }
                | CanonicalCell::CraftInput(_)
                | CanonicalCell::TableCraftInput(_)
                | CanonicalCell::CreatedOutput,
            )
            | None => {
                self.note_unrouted_container();
            }
        }
    }

    /// Emits a bounded prefix of fixed-field storage-sized content diagnostics
    /// for each ledger session. Enable only this target with
    /// `RUST_LOG=cinnabar::inventory_storage_admission=debug`.
    ///
    /// Item descriptors and payload bytes are deliberately excluded. This is
    /// observation only: routing and admission remain unchanged.
    fn trace_storage_sized_content(&mut self, content: &InventoryContentEvent) {
        if !matches!(
            content.slots.len(),
            SMALL_STORAGE_SLOT_COUNT | LARGE_STORAGE_SLOT_COUNT
        ) || self.storage_content_traces_remaining == 0
        {
            return;
        }
        self.storage_content_traces_remaining -= 1;
        let projection = match project_container_cell(&content.container, 0) {
            Some(CanonicalCell::GenericStorage { .. }) => "generic_storage",
            Some(CanonicalCell::PlayerInventory(_)) => "player_inventory",
            Some(CanonicalCell::Cursor) => "cursor",
            Some(CanonicalCell::Armor(_)) => "armor",
            Some(CanonicalCell::Offhand) => "offhand",
            Some(CanonicalCell::UiSlot(_)) => "ui_slot",
            Some(CanonicalCell::WindowSlot { .. }) => "window_slot",
            Some(
                CanonicalCell::CraftInput(_)
                | CanonicalCell::TableCraftInput(_)
                | CanonicalCell::CreatedOutput,
            )
            | None => "unrouted",
        };
        let (open_window_id, open_generation) =
            self.storage.as_ref().map_or((None, None), |storage| {
                (Some(storage.window_id), Some(storage.generation))
            });
        tracing::debug!(
            target: "cinnabar::inventory_storage_admission",
            content_window_id = ?content.container.window_id,
            content_slot_type = ?content.container.slot_type,
            content_dynamic_id = ?content.container.dynamic_id,
            content_slot_count = content.slots.len(),
            projection,
            open_window_id = ?open_window_id,
            open_generation = ?open_generation,
            "storage-sized inventory content"
        );
    }

    /// Admits one authoritative slot update through the canonical projection.
    fn apply_slot_update(
        &mut self,
        identity: SlotIdentity,
        stack: &NetworkItemStack,
        storage_item: Option<&NetworkItemStack>,
    ) {
        if self.apply_ui_slot(identity, stack) || self.apply_registry_slot(identity, stack) {
            return;
        }
        if identity.container.window_id != Some(protocol::OFFHAND_WINDOW_ID)
            && self.apply_ordinary_slot(identity.container, identity.slot, stack)
        {
            return;
        }
        if identity.container.window_id == Some(protocol::OFFHAND_WINDOW_ID)
            && self.authority != Some(protocol::InventoryAuthority::Client)
        {
            self.note_unrouted_container();
            return;
        }
        if identity.container.window_id == Some(protocol::DYNAMIC_STORAGE_WINDOW_ID)
            && identity.container.slot_type == Some(protocol::CONTAINER_NAME_DYNAMIC)
        {
            if let Some(id) = identity.container.dynamic_id
                && self.admit_bundle_key(id, storage_item)
            {
                self.apply_bundle_slot(id, identity.slot, stack);
            } else {
                self.note_unrouted_container();
            }
            return;
        }
        let Some(cell) =
            project_container_cell(&identity.container, identity.slot).and_then(fixed_cell)
        else {
            self.note_unrouted_container();
            return;
        };
        match cell {
            Cell::Inventory(index) => {
                if !self.confirmed.contains(Cell::Inventory(index)) {
                    self.note_unrouted_container();
                    return;
                }
                self.set_authoritative_cell(Cell::Inventory(index), Held::new(stack));
                self.known[usize::from(index)] = true;
                self.note_authoritative_write(Cell::Inventory(index));
            }
            // A single-cell surface is completely restated by one slot update.
            Cell::Cursor => {
                self.set_authoritative_cell(Cell::Cursor, Held::new(stack));
                self.surface_refreshed(CellSurface::Cursor);
            }
            Cell::Offhand => {
                self.set_authoritative_cell(Cell::Offhand, Held::new(stack));
                self.surface_refreshed(CellSurface::Offhand);
            }
            _ => {
                if !self.set_authoritative_cell(cell, Held::new(stack)) {
                    self.note_unrouted_container();
                }
            }
        }
    }

    /// Maps a request or response address onto a retained cell. Named open-window
    /// addresses use full window indices, bounded by the named segment.
    /// `None` marks an unrouted identity.
    pub(super) fn retained_response_cell(
        &self,
        container: &ContainerIdentity,
        slot: u16,
    ) -> Option<Cell> {
        match project_container_cell(container, slot)? {
            CanonicalCell::PlayerInventory(index) => self
                .confirmed
                .contains(Cell::Inventory(index))
                .then_some(Cell::Inventory(index)),
            CanonicalCell::Cursor => Some(Cell::Cursor),
            CanonicalCell::GenericStorage { slot, .. } => {
                self.storage.as_ref()?;
                let cell = Cell::Storage(slot);
                self.confirmed.contains(cell).then_some(cell)
            }
            CanonicalCell::WindowSlot { name, slot } => {
                let storage = self.storage.as_ref()?;
                let (protocol::StackRequestContainer::OpenWindow { name: expected, .. }, _) =
                    protocol::open_cell_request(storage.kind, slot, None, None)?
                else {
                    return None;
                };
                let cell = Cell::Storage(slot);
                (name == expected && self.confirmed.contains(cell)).then_some(cell)
            }
            canonical => fixed_cell(canonical),
        }
    }

    /// Counts one well-formed authoritative event whose container identity
    /// did not resolve onto a retained canonical ledger cell: unknown
    /// container codes, unreviewed surfaces, or indices outside every mapped
    /// surface. Skipped whole — no mutation, session continues.
    pub(super) fn note_unrouted_container(&mut self) {
        self.skipped_unknown_containers = self.skipped_unknown_containers.saturating_add(1);
    }

    pub(super) fn apply_open(&mut self, open: protocol::ContainerOpenEvent) {
        if open.window_type == super::PERSONAL_INVENTORY_WINDOW_TYPE {
            self.apply_personal_open(open);
            return;
        }
        let Some(window_id) = open.container.window_id else {
            self.note_unrouted_container();
            return;
        };
        let Some(kind) = protocol::WindowKind::from_window_type(open.window_type)
            .filter(|_| valid_storage_window_id(window_id))
        else {
            self.note_unrouted_container();
            return;
        };
        let cancelled = self.settle_open_request().cancelled
            && self.controls.mount_target == Some(open.runtime_entity_id);
        if matches!(self.personal, Some(super::PersonalWindow::Open { .. }))
            && self.authority != Some(protocol::InventoryAuthority::Client)
        {
            return;
        }
        // Servers may repeat an open without sending the already-known chest contents again.
        if self.storage.as_ref().is_some_and(|storage| {
            !storage.closing
                && storage.kind == protocol::WindowKind::Storage
                && storage.window_id != protocol::DYNAMIC_STORAGE_WINDOW_ID
                && open.container.window_id == Some(storage.window_id)
                && open.window_type == storage.window_type
                && open.position == storage.position
                && open.runtime_entity_id == storage.actor_unique_id
                && storage
                    .identity
                    .is_none_or(|identity| identity.dynamic_id.is_none())
        }) {
            self.pending_open_warnings =
                (self.pending_open_warnings + 1).min(super::MAX_PENDING_REQUESTS);
            return;
        }
        self.install_storage_window(
            window_id,
            open.window_type,
            kind,
            open.position,
            open.runtime_entity_id,
            None,
        );
        // A named window shows its fixed cells before any content arrives.
        if let Some(protocol::OpenCells::Named { lengths, .. }) = kind.open_cells() {
            self.confirmed
                .ensure_storage(lengths.iter().copied().min().unwrap_or(0));
        }
        if cancelled {
            self.request_storage_close();
        }
    }

    /// Replaces every open screen with an empty storage window of a new generation; a virtual
    /// container passes its session ID and title.
    pub(super) fn install_storage_window(
        &mut self,
        window_id: i32,
        window_type: i8,
        kind: protocol::WindowKind,
        position: [i32; 3],
        actor_unique_id: i64,
        virtual_session: Option<(u64, std::sync::Arc<str>)>,
    ) {
        self.retire_replaced_windows(None);
        self.preserve_unsent_virtual_close();
        self.confirmed.clear_result();
        self.controls.personal.desired_open = false;
        self.controls.personal.confirmed = None;
        self.enchant_options = None;
        let generation = self.next_open_generation;
        self.next_open_generation = self.next_open_generation.wrapping_add(1).max(1);
        let (virtual_session_id, virtual_title) = virtual_session.unzip();
        self.controls.storage.confirmed = Some(ControlWindow {
            generation,
            window_id,
            window_type,
            virtual_session_id,
        });
        self.controls.storage.desired_open = true;
        self.storage = Some(StorageWindow {
            trade: None,
            virtual_title,
            window_id,
            window_type,
            kind,
            position,
            actor_unique_id,
            data: std::collections::BTreeMap::new(),
            generation,
            open_sequence: None,
            identity: None,
            block_container: None,
            superseded_identity: None,
            closing: false,
        });
        self.confirmed.clear_storage();
    }

    /// Synchronizes worn armor from local `MobArmorEquipment` without clobbering server stack
    /// network IDs on identical items or active local armor gestures. Returns whether restated.
    pub(crate) fn apply_local_armor_equipment(
        &mut self,
        event: &protocol::ArmorEquipmentEvent,
    ) -> bool {
        if self.authority != Some(protocol::InventoryAuthority::Client) {
            return true;
        }
        let slots = [
            &event.helmet,
            &event.chestplate,
            &event.leggings,
            &event.boots,
        ];
        let mut changed = false;
        for (slot, stack) in slots.into_iter().enumerate() {
            let cell = Cell::Armor(slot as u8);
            if self.cell_pending(cell) {
                continue;
            }
            let existing = self.confirmed.get(cell);
            let existing_matches = match (existing, stack.is_empty()) {
                (None, true) => true,
                (Some(held), false) => {
                    held.stack.network_id == stack.network_id
                        && held.stack.count == stack.count
                        && held.stack.metadata == stack.metadata
                        && held.stack.block_runtime_id == stack.block_runtime_id
                        && held.stack.nbt_digest == stack.nbt_digest
                }
                _ => false,
            };
            if existing_matches
                && (stack.stack_network_id <= 0
                    || existing
                        .is_some_and(|held| held.stack.stack_network_id == stack.stack_network_id))
            {
                if !self.armor_known[slot] {
                    self.note_observed_gear(cell);
                    changed = true;
                }
                continue;
            }
            if self.set_authoritative_cell(cell, Held::new(stack)) {
                changed = true;
            }
        }
        if changed {
            self.surface_refreshed(CellSurface::Armor);
            self.refold();
        }
        !changed
    }
}

/// Maps a fixed armor, offhand or crafting canonical cell onto its ledger cell.
fn fixed_cell(canonical: CanonicalCell) -> Option<Cell> {
    Some(match canonical {
        CanonicalCell::PlayerInventory(slot) => Cell::Inventory(slot),
        CanonicalCell::Cursor => Cell::Cursor,
        CanonicalCell::Armor(slot) => Cell::Armor(slot),
        CanonicalCell::Offhand => Cell::Offhand,
        CanonicalCell::CraftInput(index) => Cell::Craft(FIRST_CRAFT_SLOT + index),
        CanonicalCell::TableCraftInput(index) => Cell::Craft(FIRST_CRAFT_SLOT + 4 + index),
        CanonicalCell::CreatedOutput => Cell::CreatedOutput,
        CanonicalCell::UiSlot(slot) => Cell::Craft(slot),
        CanonicalCell::GenericStorage { .. } | CanonicalCell::WindowSlot { .. } => return None,
    })
}

/// The ledger cell for one UI inventory slot a screen uses.
pub(super) fn ui_cell(slot: u8) -> Option<Cell> {
    protocol::ui_slot_container_name(slot)?;
    Some(if slot == protocol::CREATED_OUTPUT_SLOT {
        Cell::CreatedOutput
    } else {
        Cell::Craft(slot)
    })
}
