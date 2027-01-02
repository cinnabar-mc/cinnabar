use super::*;

impl InventoryEvent {
    /// The event with no block on the items that name `air`, the session's air block. Some
    /// servers label items that place no block that way, and vanilla answers with none.
    /// Call it before a catalog retains the event's recipes, which cannot change afterwards.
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
            Self::VirtualOpen(open) => Arc::make_mut(&mut open.slots).iter_mut().for_each(clear),
            Self::Creative(catalog) => {
                Arc::make_mut(&mut catalog.items)
                    .iter_mut()
                    .for_each(|item| clear(&mut item.stack));
                Arc::make_mut(&mut catalog.groups)
                    .iter_mut()
                    .filter_map(|group| group.icon.as_mut())
                    .for_each(clear);
            }
            Self::Recipes(update) => update.clear_result_block(air),
            // Listed so that a new event has to say whether it carries items.
            Self::Trims(_)
            | Self::RecipeUnlocks(_)
            | Self::CraftingRules(_)
            | Self::Authority(_)
            | Self::SelectedSlot(_)
            | Self::Response(_)
            | Self::Open(_)
            | Self::Equip { .. }
            | Self::Close(_)
            | Self::VirtualClose(_)
            | Self::RegistryCleanup(_)
            | Self::Data(_)
            | Self::EnchantOptions(_)
            | Self::Trade(_)
            | Self::FurnaceOptions(_)
            | Self::Options(_)
            | Self::ArmorDamage(_) => {}
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };

    /// Every event that carries items drops a block that is air and keeps any other.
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
                let open = |block| {
                    InventoryEvent::VirtualOpen(VirtualContainerOpenEvent {
                        container,
                        session_id: 1,
                        title: "Shop".into(),
                        slots: [stack(block), stack(block)].into(),
                    })
                };
                assert_eq!(open(sent).without_air_blocks(air), open(kept));
                let creative = |block| {
                    InventoryEvent::Creative(CreativeContentEvent {
                        groups: [CreativeGroup {
                            category: CreativeCategory::Items,
                            name: "itemGroup.name.bucket".into(),
                            icon: Some(stack(block)),
                        }]
                        .into(),
                        items: [CreativeItem {
                            creative_network_id: 1,
                            stack: stack(block),
                            group: 0,
                        }]
                        .into(),
                        skipped: 0,
                    })
                };
                assert_eq!(creative(sent).without_air_blocks(air), creative(kept));
                // The bench recipe has a second result; the stonecutter lists its own.
                let recipes = |block: u32| {
                    let result = OutputFixture {
                        block_runtime_id: i32::from_ne_bytes(block.to_ne_bytes()),
                        ..OutputFixture::new(5, 1)
                    };
                    let recipe = |net_id, tag: &str, results| RecipeFixture {
                        net_id,
                        tag: tag.into(),
                        ..RecipeFixture::shapeless(
                            "test:labelled",
                            vec![IngredientFixture::named("minecraft:stone", 0)],
                            results,
                        )
                    };
                    let update = CraftingDataFixture::clearing(vec![
                        recipe(1, "crafting_table", vec![result.clone(), result.clone()]),
                        recipe(2, "stonecutter", vec![result]),
                    ])
                    .update();
                    assert_eq!(update.skipped_screen_recipes(), 0);
                    InventoryEvent::Recipes(update)
                };
                assert_eq!(recipes(sent).without_air_blocks(air), recipes(kept));
            }
        }
    }
}
