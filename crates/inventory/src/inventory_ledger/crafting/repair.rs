//! Matching for repairing an item by combining two copies in the grid.
use super::*;
use crate::{GrindstoneItem, evaluate_grindstone};
use protocol::{NetworkItemStack, RecipeCatalog};
use sha2::{Digest, Sha256};

impl PlayerInventoryLedger {
    /// Matches exactly two copies of one plain item, at least one damaged, and previews the
    /// repaired copy when the server advertises the repair recipe. The merge follows the
    /// grindstone's rule.
    pub(crate) fn repair_craft(&self, catalog: &RecipeCatalog) -> Option<SpecialCraft> {
        let recipe_id = catalog.repair_multi_recipe_id()?;
        let occupied: Vec<_> = self
            .crafting_grid()
            .slots()
            .filter_map(|slot| {
                let stack = self.target_stack(super::super::InventoryTarget::Craft(slot))?;
                Some((slot, stack))
            })
            .collect();
        let [(first_slot, first), (second_slot, second)] = occupied[..] else {
            return None;
        };
        if first.network_id != second.network_id
            || first.metadata != second.metadata
            || !plain_item(first)
            || !plain_item(second)
        {
            return None;
        }
        let entry = self.negotiated_item_entry(first.network_id)?;
        if entry
            .components
            .as_ref()
            .is_some_and(|components| components.repairable_declared)
        {
            return None;
        }
        let facts = self.item_facts();
        let max = facts.get(first.network_id).durability.maximum()?;
        let [top, bottom] = [first, second].map(|stack| GrindstoneItem {
            kind: facts.kind(stack.network_id),
            count: stack.count,
            damage: protocol::item_stack_damage(stack).unwrap_or(0).min(max),
            max_damage: Some(max),
            ..Default::default()
        });
        if top.damage == 0 && bottom.damage == 0 {
            return None;
        }
        let damage = evaluate_grindstone(Some(&top), Some(&bottom))?.damage?;
        let fresh = if entry.identifier.as_ref() == assets::facts::VanillaItem::Shield.identifier()
        {
            protocol::RecipeOutputData::Shield { blocking_tick: 0 }
        } else {
            protocol::RecipeOutputData::Empty
        };
        let extra = protocol::edit_item_extra(
            &fresh.bytes(),
            &protocol::ItemNbtEdit {
                damage: Some(i32::try_from(damage).ok()?),
                ..Default::default()
            },
        )?;
        let mut output = first.clone();
        output.stack_network_id = 0;
        output.nbt_digest = Sha256::digest(&extra).into();
        output.extra_data = extra;
        Some(SpecialCraft {
            recipe_id,
            output,
            sources: [
                (first_slot, first.stack_network_id),
                (second_slot, second.stack_network_id),
            ],
        })
    }
}

/// Whether the stack carries nothing a repair would have to merge or drop: no enchantments, name,
/// trim or unbreakable flag, and readable data.
fn plain_item(stack: &NetworkItemStack) -> bool {
    protocol::item_anvil_data(&stack.extra_data)
        .is_some_and(|data| data.enchantments.is_empty() && data.custom_name.is_none())
        && !protocol::item_extra_unbreakable(&stack.extra_data)
        && !protocol::item_has_trim(&stack.extra_data)
}
