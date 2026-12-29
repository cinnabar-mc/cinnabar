//! Applies server-started category timers before local input can use the item.

use client_interaction::{item_use::ItemUseRuntime, melee::MeleeRuntime};

/// Drains the committed timers received before sequence `before`, or all of them, at the last
/// completed tick. One category gates both uses and attacks, so each timer reaches both owners.
pub(crate) fn apply(
    stream: &mut chunk_pipeline::WorldStream,
    before: Option<u64>,
    tick: u64,
    mut item_use: Option<&mut ItemUseRuntime>,
    mut melee: Option<&mut MeleeRuntime>,
) {
    let before = before.unwrap_or(u64::MAX);
    while let Some(protocol::ItemCooldownEvent { category, ticks }) =
        stream.pop_item_cooldown(before)
    {
        if let Some(item_use) = item_use.as_deref_mut()
            && let Some(category) = stream.authority().use_cooldown_category(&category)
        {
            item_use.start_cooldown(client_world::ResolvedUseCooldown { category, ticks }, tick);
        }
        if let Some(melee) = melee.as_deref_mut() {
            melee.start_cooldown(&protocol::ItemAttackCooldown { category, ticks }, tick);
        }
    }
}
