//! Dropped item stacks' draw facts for `player-state.read-dropped-items`.
use super::*;
use mod_host::DroppedItemObservation;

/// Whether the actor is an item-class dropped stack with resolved contents that the renderer
/// still draws in place; a picked-up item flies to its collector instead.
fn is_dropped_item(
    authority: &client_world::WorldAuthority,
    actor: &client_world::ActorSnapshot,
) -> bool {
    actor.entity_fact.native_class == assets::facts::entity::NativeEntityClass::Item
        && actor.status.pickup.is_none()
        && authority
            .actor_equipment_in_hand(actor.runtime_id, protocol::ActorHandedness::Right)
            .is_some_and(|equipment| !equipment.item.identity.is_empty())
}

/// One dropped item's draw facts: contents, draw origin, motion and ground contact.
fn dropped_item_observation(
    authority: &client_world::WorldAuthority,
    world: &WorldObservation,
    actor: &client_world::ActorSnapshot,
    partial: f32,
) -> DroppedItemObservation {
    let equipment = authority
        .actor_equipment_in_hand(actor.runtime_id, protocol::ActorHandedness::Right)
        .expect("dropped item equipment admitted by is_dropped_item");
    let item = &equipment.item;
    let mut position = actor
        .interpolated_position(partial)
        .unwrap_or(client_world::Presented::new(actor.position))
        .into_inner();
    // The renderer draws item actors from their network position.
    position[1] += protocol::ITEM_ACTOR_NETWORK_OFFSET;
    DroppedItemObservation {
        session: world.session,
        dimension: world.dimension,
        runtime_id: actor.runtime_id,
        // A truncated identifier would name a different item, so oversized or
        // control-bearing names report none instead.
        identifier: item
            .identifier
            .as_deref()
            .filter(|identifier| {
                identifier.len() <= mod_api::MAX_ITEM_IDENTIFIER_BYTES
                    && !identifier.chars().any(char::is_control)
            })
            .map(str::to_owned)
            .filter(|identifier| !identifier.is_empty()),
        metadata: item.identity.metadata,
        count: item.identity.count,
        position: (position[0], position[1], position[2]),
        velocity: (actor.velocity[0], actor.velocity[1], actor.velocity[2]),
        on_ground: actor.on_ground,
    }
}

/// The nearest dropped item stacks around the local feet, nearest first.
pub(super) fn dropped_item_observations(
    authority: &client_world::WorldAuthority,
    world: &WorldObservation,
    partial: f32,
) -> Vec<DroppedItemObservation> {
    let origin = [world.position.0, world.position.1, world.position.2];
    super::nearest_observed_actors(
        authority
            .remote_actors()
            .filter(|actor| is_dropped_item(authority, actor)),
        origin,
    )
    .map(|actor| dropped_item_observation(authority, world, actor, partial))
    .collect()
}
