//! Immutable equipment and visible effects shared by callbacks, including suspended frames.
use client_extensions::modding::player_state::canonical_item;
use client_world::{
    ActorArmorSnapshot, ActorEquipmentSnapshot, CanonicalItemStack, WorldAuthority,
};
use mod_host::{
    ActorEffect, ActorEquipment, PlayerStateSlot,
    module_observations::{ActorDetails, ActorImports, ActorRows},
};
use protocol::ActorHandedness;
use std::{collections::HashMap, sync::Arc};

const _: () = assert!(
    client_world::ActorSnapshot::MAX_VISIBLE_EFFECTS as usize == mod_api::MAX_ACTOR_EFFECTS
);

/// Combine grants with imports per component before combining components.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Readers {
    pub players: ActorImports,
    pub entities: ActorImports,
}

impl Readers {
    /// Select the imports authorized for this actor kind.
    fn for_kind(self, kind: &protocol::ActorKind) -> ActorImports {
        if matches!(kind, protocol::ActorKind::Player { .. }) {
            self.players
        } else {
            self.entities
        }
    }

    /// Include only the observations this active component can request.
    pub fn include(&mut self, grants: &mod_host::ModGrants, imports: ActorImports) {
        for (allowed, reads) in [
            (grants.players, &mut self.players),
            (grants.entities, &mut self.entities),
        ] {
            if allowed {
                reads.equipment |= imports.equipment;
                reads.effects |= imports.effects;
            }
        }
    }
}

/// Sequence numbers identify packets within one actor lifetime. Dropped stacks can
/// change count independently of a new hand packet.
#[derive(PartialEq, Eq)]
struct Sources {
    spawn: u64,
    hands: [Option<(u64, u16)>; 2],
    armor: Option<u64>,
    effects: Option<u64>,
}

#[derive(Default)]
pub(super) struct Snapshot {
    readers: Readers,
    registry: Option<Arc<()>>,
    sources: HashMap<u64, Sources>,
    rows: Option<Arc<ActorRows>>,
}

impl Snapshot {
    /// Project only changed rows. Copy the table only if a previous invocation still owns it.
    pub fn capture(&mut self, world: &WorldAuthority, readers: Readers) -> Option<Arc<ActorRows>> {
        if self.readers != readers {
            *self = Self {
                readers,
                ..Default::default()
            };
        }
        if readers == Readers::default() {
            return None;
        }
        let generation = world.item_presentation_generation();
        let registry_changed = self
            .registry
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, generation));
        if registry_changed {
            self.registry = Some(generation.clone());
        }
        let rows = self.rows.get_or_insert_with(Arc::default);
        let mut count = 0;
        for actor in world.remote_actors() {
            let id = actor.runtime_id;
            let reads = readers.for_kind(&actor.kind);
            if reads == ActorImports::default() {
                continue;
            }
            count += 1;
            let hands = [ActorHandedness::Right, ActorHandedness::Left].map(|side| {
                if reads.equipment {
                    world.actor_equipment_in_hand(id, side)
                } else {
                    None
                }
            });
            let armor = if reads.equipment {
                world
                    .actor_armor(id)
                    .filter(|armor| armor.actor.spawn_revision == actor.spawn_revision)
            } else {
                None
            };
            let key = Sources {
                spawn: actor.spawn_revision,
                hands: hands
                    .map(|held| held.map(|h| (h.event.ingress_sequence, h.item.identity.count))),
                armor: armor.map(|a| a.event.ingress_sequence),
                effects: if reads.effects {
                    actor.visible_effect_word()
                } else {
                    None
                },
            };
            if !(registry_changed && reads.equipment) && self.sources.get(&id) == Some(&key) {
                continue;
            }
            let row = ActorDetails {
                equipment: reads
                    .equipment
                    .then(|| equipment(&actor.kind, hands, armor)),
                effects: key
                    .effects
                    .and_then(|_| actor.visible_effects())
                    .map(|entries| {
                        entries
                            .map(|(effect_id, ambient)| ActorEffect { effect_id, ambient })
                            .collect()
                    }),
            };
            self.sources.insert(id, key);
            Arc::make_mut(rows).insert(id, Arc::new(row));
        }
        if count != self.sources.len() {
            self.sources.retain(|&id, _| {
                id != world.local_player_runtime_id()
                    && world.actor(id).is_some_and(|actor| {
                        readers.for_kind(&actor.kind) != ActorImports::default()
                    })
            });
            Arc::make_mut(rows).retain(|id, _| self.sources.contains_key(id));
        }
        Some(rows.clone())
    }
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

/// Preserve the separate body armor slot and the provenance of spawn placeholders.
fn equipment(
    kind: &protocol::ActorKind,
    hands: [Option<&ActorEquipmentSnapshot>; 2],
    armor: Option<&ActorArmorSnapshot>,
) -> ActorEquipment {
    let [main_hand, offhand] = hands.map(|held| slot(held.and_then(|h| h.reported_item(kind))));
    ActorEquipment {
        main_hand,
        offhand,
        helmet: slot(armor.map(|a| &a.helmet.item)),
        chestplate: slot(armor.map(|a| &a.chestplate.item)),
        leggings: slot(armor.map(|a| &a.leggings.item)),
        boots: slot(armor.map(|a| &a.boots.item)),
        body: slot(armor.map(|a| &a.body.item)),
    }
}
