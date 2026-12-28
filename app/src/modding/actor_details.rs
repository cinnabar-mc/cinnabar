//! Borrow the world only during synchronous frame callbacks. No per-actor projection
//! runs until a guest requests an admitted ID of a granted kind.

use client_extensions::modding::player_state::canonical_item;
use client_world::{CanonicalItemStack, WorldAuthority};
use mod_host::module_observations::ActorScope;
use mod_host::{ActorEffect, ActorEquipment, PlayerStateSlot};
use protocol::ActorHandedness;

scoped_tls::scoped_thread_local!(static WORLD: WorldAuthority);

const _: () = assert!(
    client_world::ActorSnapshot::MAX_VISIBLE_EFFECTS as usize == mod_api::MAX_ACTOR_EFFECTS
);

/// Keep the borrow out of the persistent component store, including on callback failure.
pub(super) fn during_frame(world: Option<&WorldAuthority>, run: impl FnOnce()) {
    if let Some(world) = world {
        WORLD.set(world, run);
    } else {
        run();
    }
}

/// A resumed callback can only look up actors in its original stream state.
pub(super) fn scope(world: &WorldAuthority) -> ActorScope {
    ActorScope {
        session: world.actor_session_id(),
        dimension: world.current_dimension(),
        sequence: world.actor_sequence_frontier(),
    }
}

/// Release the lookup when the frame ends or the actor stream has advanced.
fn read<T>(
    expected: ActorScope,
    id: u64,
    lookup: impl FnOnce(&WorldAuthority) -> Option<T>,
) -> Option<T> {
    if !WORLD.is_set() {
        return None;
    }
    WORLD.with(|world| {
        if scope(world) != expected || id == world.local_player_runtime_id() {
            return None;
        }
        lookup(world)
    })
}

/// Preserve an absent cell separately from an explicitly empty stack.
fn slot(stack: Option<&CanonicalItemStack>) -> PlayerStateSlot {
    PlayerStateSlot {
        known: stack.is_some(),
        item: stack
            .filter(|stack| !stack.identity.is_empty())
            .map(|stack| canonical_item(stack, None)),
    }
}

/// A non-player spawn carries no hand data. Its synthetic empty stack is not evidence.
pub(super) fn equipment(expected: ActorScope, id: u64) -> Option<ActorEquipment> {
    read(expected, id, |world| {
        let actor = world.actor(id)?;
        let hand = |side| {
            slot(
                world
                    .actor_equipment_in_hand(id, side)
                    .and_then(|held| held.reported_item(&actor.kind)),
            )
        };
        let armor = world
            .actor_armor(id)
            .filter(|armor| Some(armor.actor) == world.actor_lifetime(id));
        Some(ActorEquipment {
            main_hand: hand(ActorHandedness::Right),
            offhand: hand(ActorHandedness::Left),
            helmet: slot(armor.map(|a| &a.helmet.item)),
            chestplate: slot(armor.map(|a| &a.chestplate.item)),
            leggings: slot(armor.map(|a| &a.leggings.item)),
            boots: slot(armor.map(|a| &a.boots.item)),
            body: slot(armor.map(|a| &a.body.item)),
        })
    })
}

/// Return only the effect fields present in the actor's synced metadata.
pub(super) fn effects(expected: ActorScope, id: u64) -> Option<Vec<ActorEffect>> {
    read(expected, id, |world| {
        Some(
            world
                .actor(id)?
                .visible_effects()?
                .map(|(effect_id, ambient)| ActorEffect { effect_id, ambient })
                .collect(),
        )
    })
}
