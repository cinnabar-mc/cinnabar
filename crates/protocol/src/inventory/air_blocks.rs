use super::*;

impl InventoryEvent {
    /// The event with no block on the items that name `air`, the session's air block. Some
    /// servers label items that place no block that way, and vanilla answers with none.
    #[must_use]
    pub fn without_air_blocks(mut self, air: u32) -> Self {
        let clear = |stack: &mut NetworkItemStack| {
            if stack.block_runtime_id != 0
                && u32::from_ne_bytes(stack.block_runtime_id.to_ne_bytes()) == air
            {
                stack.block_runtime_id = 0;
            }
        };
        let clear_slot = |slot: &mut InventorySlotEvent| {
            clear(&mut slot.stack);
            if let Some(stack) = &mut slot.storage_item {
                clear(stack);
            }
        };
        match &mut self {
            Self::Slot(slot) => clear_slot(slot),
            Self::Content(content) => {
                Arc::make_mut(&mut content.slots).iter_mut().for_each(clear);
                clear(&mut content.storage_item);
            }
            Self::Transaction(transaction) => Arc::make_mut(&mut transaction.slots)
                .iter_mut()
                .for_each(clear_slot),
            _ => {}
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every item write drops a block that is air and keeps any other.
    #[test]
    fn items_that_name_air_carry_no_block() {
        let stack = |block: u32| NetworkItemStack {
            network_id: 5,
            count: 1,
            block_runtime_id: i32::from_ne_bytes(block.to_ne_bytes()),
            ..NetworkItemStack::empty()
        };
        let container = ContainerIdentity {
            window_id: Some(0),
            slot_type: None,
            dynamic_id: None,
        };
        let slot = |block| InventorySlotEvent {
            identity: SlotIdentity { container, slot: 0 },
            stack: stack(block),
            storage_item: Some(stack(block)),
        };
        // A hashed air id sets the sign bit.
        for air in [12_530, 3_690_217_760] {
            for (sent, kept) in [(air, 0), (air + 1, air + 1), (0, 0)] {
                assert_eq!(
                    InventoryEvent::Slot(slot(sent)).without_air_blocks(air),
                    InventoryEvent::Slot(slot(kept))
                );
                let content = |block| {
                    InventoryEvent::Content(InventoryContentEvent {
                        container,
                        slots: [stack(block), stack(block)].into(),
                        storage_item: stack(block),
                    })
                };
                assert_eq!(content(sent).without_air_blocks(air), content(kept));
                let transaction = |block| {
                    InventoryEvent::Transaction(InventoryTransactionEvent {
                        slots: [slot(block)].into(),
                        skipped_actions: 0,
                    })
                };
                assert_eq!(transaction(sent).without_air_blocks(air), transaction(kept));
            }
        }
    }
}
