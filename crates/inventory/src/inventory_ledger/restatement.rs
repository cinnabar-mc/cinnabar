//! Recognises server events that rewrite cells with what they already hold.

use protocol::{ContainerIdentity, InventoryEvent};

use super::{Cells, PLAYER_INVENTORY_SLOT_COUNT, PlayerInventoryLedger, cells::ARMOR_CELLS};

/// What a cell rewrite can change that a frame draws, retained while it applies.
pub(super) struct BeforeRewrite {
    cells: Cells,
    known: [bool; PLAYER_INVENTORY_SLOT_COUNT],
    armor_known: [bool; ARMOR_CELLS],
    offhand_known: bool,
    skipped_unknown_containers: u64,
}

impl BeforeRewrite {
    /// Retains `ledger`'s cells before `event`, or `None` when it can do more than rewrite fixed
    /// cells that no window or prediction covers.
    pub(super) fn of(ledger: &PlayerInventoryLedger, event: &InventoryEvent) -> Option<Self> {
        let fixed = |container: &ContainerIdentity| container.dynamic_id.is_none();
        let rewrites = match event {
            InventoryEvent::Slot(update) => fixed(&update.identity.container),
            InventoryEvent::Content(content) => fixed(&content.container),
            InventoryEvent::Transaction(transaction) => transaction
                .slots
                .iter()
                .all(|update| fixed(&update.identity.container)),
            _ => false,
        };
        (rewrites && uncovered(ledger)).then(|| Self {
            cells: ledger.confirmed.clone(),
            known: ledger.known,
            armor_known: ledger.armor_known,
            offhand_known: ledger.offhand_revision.is_some(),
            skipped_unknown_containers: ledger.skipped_unknown_containers,
        })
    }

    /// The retained cells when the rewrite left every one of `ledger`'s as it was. Keeping them
    /// lets projections keyed by their allocations stand.
    pub(super) fn restated_cells(self, ledger: &PlayerInventoryLedger) -> Option<Cells> {
        let restated = uncovered(ledger)
            && ledger.known == self.known
            && ledger.armor_known == self.armor_known
            && ledger.offhand_revision.is_some() == self.offhand_known
            && ledger.skipped_unknown_containers == self.skipped_unknown_containers
            && ledger.confirmed == self.cells;
        restated.then_some(self.cells)
    }
}

/// Whether no window or prediction shows anything but the ledger's confirmed cells.
fn uncovered(ledger: &PlayerInventoryLedger) -> bool {
    ledger.queue.is_empty()
        && ledger.view.is_none()
        && ledger.personal.is_none()
        && ledger.storage.is_none()
}

#[cfg(test)]
mod tests {
    use protocol::{
        ContainerIdentity, InventoryContentEvent, InventorySlotEvent, NetworkItemStack,
        PLAYER_INVENTORY_WINDOW_ID, SlotIdentity,
    };

    use super::*;

    fn stack(count: u16) -> NetworkItemStack {
        NetworkItemStack {
            network_id: 5,
            count,
            stack_network_id: 9,
            // Every packet decodes its own allocation.
            extra_data: vec![1, 2, 3].into(),
            ..NetworkItemStack::empty()
        }
    }

    fn slot(slot: u16, stack: NetworkItemStack) -> InventoryEvent {
        InventoryEvent::Slot(InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity::window(PLAYER_INVENTORY_WINDOW_ID),
                slot,
            },
            stack,
            storage_item: None,
        })
    }

    /// Servers resend unchanged slots and whole inventories; only a change may redraw the HUD.
    #[test]
    fn only_changed_cells_are_reported() {
        let content = |first| {
            let mut slots = vec![NetworkItemStack::empty(); PLAYER_INVENTORY_SLOT_COUNT];
            slots[0] = stack(first);
            InventoryEvent::Content(InventoryContentEvent {
                container: ContainerIdentity::window(PLAYER_INVENTORY_WINDOW_ID),
                slots: slots.into(),
                storage_item: NetworkItemStack::empty(),
            })
        };
        let mut ledger = PlayerInventoryLedger::default();
        for (sequence, event, restated) in [
            (1, slot(3, NetworkItemStack::empty()), false), // the slot becomes known
            (2, content(4), false),
            (3, content(4), true),
            (4, slot(0, stack(4)), true),
            (5, slot(1, NetworkItemStack::empty()), true),
            (6, slot(0, stack(3)), false),
            (7, slot(0, NetworkItemStack::empty()), false),
        ] {
            let revision = ledger.authoritative_slot_revision(0);
            let shown = ledger.presentation_snapshot();
            assert_eq!(
                ledger.apply_sequenced(&event, sequence),
                restated,
                "{sequence}"
            );
            assert_eq!(shown.matches(&ledger), restated, "{sequence}");
            if matches!(sequence, 3 | 4) {
                assert_ne!(
                    ledger.authoritative_slot_revision(0),
                    revision,
                    "a restatement still rejects older predictions"
                );
            }
        }
        assert!(
            !ledger.apply_sequenced(
                &InventoryEvent::Authority(protocol::InventoryAuthority::Server),
                8
            ),
            "other events always count as changes"
        );
    }
}
