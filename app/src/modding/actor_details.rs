//! Immutable equipment and visible effects shared by callbacks, including suspended frames.
use client_extensions::modding::player_state::canonical_item;
use client_world::{
    ActorArmorSnapshot, ActorEquipmentSnapshot, CanonicalItemStack, VisibleEffects, WorldAuthority,
};
use mod_host::{
    ActorEffect, ActorEquipment, PlayerStateSlot,
    module_observations::{ActorDetails, ActorImports, ActorRows, ModuleObservations},
};
use protocol::ActorHandedness;
use std::{collections::HashMap, sync::Arc};

const _: () = assert!(VisibleEffects::MAX as usize == mod_api::MAX_ACTOR_EFFECTS);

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
    effects: Option<VisibleEffects>,
}

#[derive(Default)]
pub(super) struct Snapshot {
    readers: Readers,
    /// Each actor store has its own registry generations, so these also separate sessions.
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
                    VisibleEffects::of(actor)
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
                effects: key.effects.and_then(|entries| {
                    entries
                        .map(|(effect_id, ambient)| {
                            (effect_id != 0).then_some(ActorEffect { effect_id, ambient })
                        })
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

/// Rows retained between frames for the reads that take runtime IDs.
#[derive(Default)]
pub(super) struct ActorObserver {
    lives: super::actor_lives::Lives,
    details: Snapshot,
}

/// One frame's rows, captured at most once and only when an active reader's callback needs them.
pub(super) struct FrameActors<'a> {
    observer: &'a mut ActorObserver,
    world: Option<&'a WorldAuthority>,
    bones: Option<Arc<super::actor_bones::Poses>>,
    rows: Option<ModuleObservations>,
}

impl<'a> FrameActors<'a> {
    /// Without a live `world` every read is absent.
    pub fn new(
        observer: &'a mut ActorObserver,
        world: Option<&'a WorldAuthority>,
        publication: Option<&mut super::actor_bones::Publication>,
    ) -> Self {
        Self {
            observer,
            world,
            bones: publication.and_then(|poses| poses.take(world)),
            rows: None,
        }
    }

    /// Installs the rows for an event callback, which runs before the frame's observations.
    pub fn observe(&mut self, hosts: &mut super::ModHosts, index: usize) -> anyhow::Result<()> {
        let host = hosts.host(index);
        let grants = host.grants();
        if !host.is_active() || !host.has_events() || !(grants.players || grants.entities) {
            return Ok(());
        }
        let rows = self.capture(hosts);
        hosts.host_mut(index).observe_event_actors(rows)
    }

    /// The rows for frame callbacks, or none once event callbacks stopped every reader.
    pub fn finish(mut self, hosts: &super::ModHosts) -> ModuleObservations {
        self.capture(hosts)
    }

    /// Samples the active readers now, reusing rows already captured in this frame.
    fn capture(&mut self, hosts: &super::ModHosts) -> ModuleObservations {
        let readers = super::presentation_facts::Readers::active(hosts);
        let Some(world) = self.world.filter(|_| readers.actors) else {
            self.observer.details = Default::default();
            return Default::default();
        };
        let observer = &mut *self.observer;
        self.rows
            .get_or_insert_with(|| ModuleObservations {
                actor_lives: observer.lives.publish(Some(world), |id| {
                    readers.heads && world.actor_player_head(id).is_some()
                }),
                actor_bones: self.bones.take(),
                actor_details: observer.details.capture(world, readers.details),
                ..Default::default()
            })
            .clone()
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
