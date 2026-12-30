//! Category cooldown values for the published hotbar.

use super::consumed::ConsumedTicks;
use bevy::ecs::change_detection::Tick;
use chunk_pipeline::WorldStream;
use client_state::PlayerRuntime;
use client_ui::ui_runtime::UiRuntime;
use gameplay::{item_use::ItemUseRuntime, melee::MeleeRuntime};
use std::sync::Arc;

type Progress = [f32; protocol::HOTBAR_SLOT_COUNT as usize];

/// Registry facts for the last displayed item in each slot, including negative lookups.
#[derive(Default)]
pub(super) struct HotbarCache {
    generation: Option<Arc<()>>,
    inputs: ConsumedTicks<3>,
    tick: u64,
    progress: Progress,
    slots: [Option<ItemFacts>; protocol::HOTBAR_SLOT_COUNT as usize],
}

struct ItemFacts {
    network_id: i32,
    cooldown: Option<client_world::ResolvedUseCooldown>,
    attack: Option<protocol::ItemAttackCooldown>,
}

impl HotbarCache {
    /// Reuses one tick's progress until the inventory, use or melee state changes.
    /// The UI ledger borrows the player inventory directly, independent of open screens.
    pub(super) fn read(
        &mut self,
        stream: Option<&WorldStream>,
        tick: u64,
        inputs: [Tick; 3],
        now: Tick,
        sample: impl FnOnce(&mut Self, &WorldStream, u64) -> Progress,
    ) -> Progress {
        let Some(stream) = stream else {
            return Progress::default();
        };
        self.observe(stream.authority().item_presentation_generation());
        if self.tick != tick || !self.inputs.unchanged(inputs) {
            self.progress = sample(self, stream, tick);
            self.tick = tick;
            self.inputs.record(inputs, now);
        }
        self.progress
    }

    /// Discards all slot facts when a session, registry or compiled use profile changes.
    fn observe(&mut self, generation: &Arc<()>) {
        if !self
            .generation
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, generation))
        {
            self.generation = Some(Arc::clone(generation));
            self.slots = Default::default();
            self.inputs = Default::default();
        }
    }

    /// Resolves a slot again only when its displayed item identity changes.
    fn facts(
        &mut self,
        slot: usize,
        network_id: i32,
        resolve: impl FnOnce() -> ItemFacts,
    ) -> &ItemFacts {
        let entry = &mut self.slots[slot];
        if entry
            .as_ref()
            .is_some_and(|facts| facts.network_id != network_id)
        {
            *entry = None;
        }
        entry.get_or_insert_with(resolve)
    }
}

/// Resolves each displayed hotbar stack's remaining category cooldown.
pub(super) fn hotbar_cooldowns(
    cache: &mut HotbarCache,
    player_runtime: &PlayerRuntime,
    runtime: &UiRuntime,
    stream: Option<&WorldStream>,
    item_use: &ItemUseRuntime,
    melee: &MeleeRuntime,
    tick: u64,
) -> [f32; protocol::HOTBAR_SLOT_COUNT as usize] {
    let Some(stream) = stream else {
        return Default::default();
    };
    let authority = stream.authority();
    cache.observe(authority.item_presentation_generation());
    let ledger = runtime.inventory_ledger(player_runtime);
    std::array::from_fn(|slot| {
        let Some(stack) = ledger.displayed_stack(slot as u8) else {
            return 0.0;
        };
        let network_id = stack.network_id;
        let facts = cache.facts(slot, network_id, || ItemFacts {
            network_id,
            cooldown: authority.item_use_profile(network_id).cooldown,
            attack: authority
                .item_identifier(network_id)
                .as_deref()
                .and_then(|identifier| authority.item_attack_timing(identifier))
                .and_then(|timing| timing.attack_cooldown.clone()),
        });
        let use_progress = facts
            .cooldown
            .map_or(0.0, |cooldown| item_use.cooldown_progress(cooldown, tick));
        let attack_progress = facts
            .attack
            .as_ref()
            .map_or(0.0, |cooldown| melee.cooldown_progress(cooldown, tick));
        use_progress.max(attack_progress)
    })
}

#[cfg(test)]
mod tests;
