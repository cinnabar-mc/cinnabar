//! Projects local player authority into a bounded read-only component payload.

use client_ui::ui_runtime::UiRuntime;
use client_world::WorldAuthority;
use inventory::{
    PlayerInventorySlot,
    inventory_ledger::{InventoryTarget, PLAYER_INVENTORY_SLOT_COUNT, StackResponseOverlay},
};
use mod_host::{
    Enchantment, EquipmentDetails, ItemDetails, PlayerStateEffect, PlayerStateItem,
    PlayerStateSlot, PlayerStateSnapshot,
};
use std::sync::Arc;

const ARMOR_SLOT_COUNT: usize = mod_api::PLAYER_STATE_ARMOR_SLOTS;

/// Capture one connected session; no data survives an owner/session mismatch.
pub fn snapshot(
    authority: &WorldAuthority,
    session: u64,
    player: &player_state::PlayerState,
    ui: &UiRuntime,
    now_millis: u64,
) -> Option<PlayerStateSnapshot> {
    if session == 0 || ui.session_id() != session || player.facts.session_id() != session {
        return None;
    }
    let mut slots = cells(player).map(|(state, overlay)| project_slot(authority, state, overlay));
    let inventory = slots.by_ref().take(PLAYER_INVENTORY_SLOT_COUNT).collect();
    let armor = slots.by_ref().take(ARMOR_SLOT_COUNT).collect();
    let offhand = slots.next()?;
    let now_tick = ui.estimated_server_tick(now_millis);
    let mut effects: Vec<_> = ui
        .gameplay_hud()
        .effects()
        .iter()
        .filter(|effect| effect.visible_at_tick(now_tick))
        .map(|effect| PlayerStateEffect {
            effect_id: effect.effect_id,
            amplifier: effect.amplifier,
            remaining_ticks: effect.remaining_ticks(now_tick),
            ambient: effect.ambient,
            particles: effect.particles,
        })
        .collect();
    effects.sort_by_key(|effect| effect.effect_id);
    effects.truncate(mod_api::MAX_PLAYER_STATE_EFFECTS);
    Some(PlayerStateSnapshot {
        session,
        dimension: authority.current_dimension(),
        selected_slot: player.selected_hotbar_slot(),
        inventory,
        armor,
        offhand,
        effects,
    })
}

type Cell<'a> = (PlayerInventorySlot<'a>, Option<&'a StackResponseOverlay>);

/// The presented cells and their response corrections: inventory, armor, then offhand.
fn cells(player: &player_state::PlayerState) -> impl Iterator<Item = Cell<'_>> {
    let ledger = player.inventory.ledger();
    let selected = player.selected_stack_snapshot();
    let inventory = (0..PLAYER_INVENTORY_SLOT_COUNT).map(move |slot| {
        let state = selected
            .filter(|selected| usize::from(selected.slot) == slot)
            .map_or_else(
                || ledger.slot_state(slot as u8).unwrap(),
                |selected| selected.state,
            );
        (state, ledger.presented_slot_overlay(slot as u8))
    });
    let gear = (0..ARMOR_SLOT_COUNT as u8)
        .map(InventoryTarget::Armor)
        .chain([InventoryTarget::Offhand])
        .map(move |target| {
            (
                ledger.gear_slot_state(target).unwrap(),
                ledger.presented_target_overlay(target),
            )
        });
    inventory.chain(gear)
}

/// Custom names and enchantments of the stacks `snapshot` shows, which must come from the same
/// `player`. Returns `previous` while nothing changed, so polling allocates nothing.
pub fn equipment_details(
    snapshot: &PlayerStateSnapshot,
    player: &player_state::PlayerState,
    ui: &UiRuntime,
    previous: Option<&Arc<EquipmentDetails>>,
) -> Arc<EquipmentDetails> {
    let slots = || {
        snapshot
            .inventory
            .iter()
            .chain(&snapshot.armor)
            .chain([&snapshot.offhand])
    };
    let stacks = || {
        cells(player)
            .zip(slots())
            .map(|((state, overlay), slot)| match state {
                PlayerInventorySlot::Present(stack) if slot.item.is_some() => {
                    StackDetails::read(ui, stack, overlay)
                }
                _ => None,
            })
    };
    if let Some(previous) = previous
        && (previous.session, previous.dimension) == (snapshot.session, snapshot.dimension)
        && previous
            .inventory
            .iter()
            .chain(&previous.armor)
            .chain([&previous.offhand])
            .zip(stacks())
            .all(|(old, new)| match (old, new) {
                (Some(old), Some(new)) => new.matches(old),
                (None, None) => true,
                _ => false,
            })
    {
        return Arc::clone(previous);
    }
    let mut rows = stacks().map(|stack| stack.map(|stack| stack.to_record()));
    Arc::new(EquipmentDetails {
        session: snapshot.session,
        dimension: snapshot.dimension,
        inventory: rows.by_ref().take(PLAYER_INVENTORY_SLOT_COUNT).collect(),
        armor: rows.by_ref().take(ARMOR_SLOT_COUNT).collect(),
        offhand: rows.next().flatten(),
    })
}

/// One stack's details, shared with the UI's cached item facts.
struct StackDetails {
    name: Option<Arc<str>>,
    facts: Arc<protocol::ItemStackFacts>,
}

impl StackDetails {
    /// None for a stack with neither a custom name nor an enchantment list. The name follows the
    /// inventory tooltip: a response correction, then the stack's own tag.
    fn read(
        ui: &UiRuntime,
        stack: &protocol::NetworkItemStack,
        overlay: Option<&StackResponseOverlay>,
    ) -> Option<Self> {
        let facts = ui.stack_facts(stack);
        let name = overlay
            .and_then(|overlay| overlay.custom_name.as_ref())
            .or(facts.display.name.as_ref())
            .cloned();
        (name.is_some() || facts.has_enchantment_list).then_some(Self { name, facts })
    }

    /// The custom name within the guest's bound, cut between characters.
    fn name(&self) -> Option<&str> {
        self.name
            .as_deref()
            .map(|name| &name[..name.floor_char_boundary(mod_api::MAX_ITEM_CUSTOM_NAME_BYTES)])
    }

    /// The enchantment list within the guest's bound, when the stack has one.
    fn enchantments(&self) -> Option<&[(i16, u8)]> {
        let rows = &self.facts.display.enchantments;
        self.facts
            .has_enchantment_list
            .then(|| &rows[..rows.len().min(mod_api::MAX_ITEM_ENCHANTMENTS)])
    }

    /// Compares without allocating.
    fn matches(&self, record: &ItemDetails) -> bool {
        self.name() == record.custom_name.as_deref()
            && match (self.enchantments(), &record.enchantments) {
                (Some(rows), Some(old)) => rows
                    .iter()
                    .copied()
                    .eq(old.iter().map(|row| (row.id, row.level))),
                (None, None) => true,
                _ => false,
            }
    }

    fn to_record(&self) -> ItemDetails {
        ItemDetails {
            custom_name: self.name().map(str::to_owned),
            enchantments: self.enchantments().map(|rows| {
                rows.iter()
                    .map(|&(id, level)| Enchantment { id, level })
                    .collect()
            }),
        }
    }
}

/// Keeps unknown slots distinct from empty and validated item observations.
fn project_slot(
    authority: &WorldAuthority,
    state: PlayerInventorySlot<'_>,
    overlay: Option<&StackResponseOverlay>,
) -> PlayerStateSlot {
    match state {
        PlayerInventorySlot::Unknown => PlayerStateSlot {
            known: false,
            item: None,
        },
        PlayerInventorySlot::Empty => PlayerStateSlot {
            known: true,
            item: None,
        },
        PlayerInventorySlot::Present(stack) => {
            let item = project_item(authority, stack, overlay);
            PlayerStateSlot {
                known: item.is_some(),
                item,
            }
        }
    }
}

/// Projects admitted item identity and durability into the bounded guest payload.
fn project_item(
    authority: &WorldAuthority,
    stack: &protocol::NetworkItemStack,
    overlay: Option<&StackResponseOverlay>,
) -> Option<PlayerStateItem> {
    let canonical = authority.canonical_item_stack(stack)?;
    Some(canonical_item(&canonical, overlay))
}

/// Projects the same canonical identity for local inventory and observed actor stacks.
pub fn canonical_item(
    canonical: &client_world::CanonicalItemStack,
    overlay: Option<&StackResponseOverlay>,
) -> PlayerStateItem {
    let stack = &canonical.identity;
    let identifier = canonical.identifier.as_ref().filter(|identifier| {
        !identifier.is_empty()
            && identifier.len() <= mod_api::MAX_ITEM_IDENTIFIER_BYTES
            && !identifier.chars().any(char::is_control)
    });
    let max_durability = canonical.durability.maximum();
    let damage = overlay
        .and_then(|overlay| overlay.durability_correction)
        .and_then(|damage| u32::try_from(damage).ok())
        .or(canonical.damage);
    PlayerStateItem {
        identifier: identifier.map(|identifier| identifier.to_string()),
        network_id: stack.network_id,
        metadata: stack.metadata,
        count: stack.count,
        block: matches!(
            canonical.visual,
            assets::ItemVisualRoute::BlockItem(_) | assets::ItemVisualRoute::RetainedBlock { .. }
        ),
        damage,
        max_durability,
    }
}

#[cfg(test)]
mod tests;
