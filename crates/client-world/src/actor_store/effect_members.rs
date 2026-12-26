//! Ordered candidate membership for actor effects, retained at ingress.

use protocol_ids::ActorDataKey;
use std::collections::{BTreeMap, BTreeSet};

use assets::facts::entity::NativeEntityClass;

use super::{ActorSnapshot, entities, mob_effect_particles::shows_mob_effects};

#[derive(Debug, Default)]
pub(super) struct EffectMembers {
    pub blocks: BTreeSet<u64>,
    pub ropes: BTreeSet<u64>,
    hook_owner: BTreeMap<u64, i64>,
    owned_hooks: BTreeSet<(i64, u64)>,
    pub tridents: BTreeSet<u64>,
    pub crystals: BTreeSet<u64>,
    pub dragons: BTreeSet<u64>,
    pub clouds: BTreeSet<u64>,
    pub withers: BTreeSet<u64>,
    pub dragon_fireballs: BTreeSet<u64>,
    pub paintings: BTreeSet<u64>,
    /// Mobs and players the server lists visible status effects on.
    pub mob_effects: BTreeSet<u64>,
    pub collidable: super::colliders::ActorColliders,
    /// Streamed bed positions for actors currently sleeping in a known bed.
    pub sleepers: BTreeMap<u64, [i32; 3]>,
}

impl EffectMembers {
    /// Refreshes candidate membership after the actor's kind or metadata changes.
    pub fn update(&mut self, actor: &mut ActorSnapshot) {
        let class = actor.entity_fact.native_class;
        let runtime = actor.runtime_id;
        let bed = actor.is_sleeping().then(|| actor.bed_position()).flatten();
        let previous = match bed {
            Some(bed) => self.sleepers.insert(runtime, bed),
            None => self.sleepers.remove(&runtime),
        };
        if previous != bed {
            actor.status.sleep_rotation = None;
        }
        self.collidable.update(actor);
        if class == NativeEntityClass::FishingHook {
            let owner = entities::metadata_i64(actor, ActorDataKey::Owner.wire_value());
            self.set_hook_owner(runtime, owner);
        } else if self.ropes.contains(&runtime) {
            self.set_hook_owner(runtime, None);
        }
        set(
            &mut self.paintings,
            runtime,
            class == NativeEntityClass::Painting,
        );
        set(&mut self.mob_effects, runtime, shows_mob_effects(actor));
        set(
            &mut self.blocks,
            runtime,
            matches!(
                class,
                NativeEntityClass::FallingBlock | NativeEntityClass::Tnt
            ),
        );
        set(
            &mut self.tridents,
            runtime,
            class == NativeEntityClass::ThrownTrident,
        );
        set(
            &mut self.crystals,
            runtime,
            class == NativeEntityClass::EnderCrystal,
        );
        set(
            &mut self.dragons,
            runtime,
            class == NativeEntityClass::EnderDragon,
        );
        set(
            &mut self.clouds,
            runtime,
            class == NativeEntityClass::AreaEffectCloud,
        );
        set(
            &mut self.withers,
            runtime,
            matches!(&actor.kind, protocol::ActorKind::Entity { identifier } if identifier.as_ref() == assets::facts::VanillaEntity::Wither.identifier()),
        );
        set(
            &mut self.dragon_fireballs,
            runtime,
            class == NativeEntityClass::DragonFireball,
        );
        set(
            &mut self.ropes,
            runtime,
            class == NativeEntityClass::FishingHook
                || entities::metadata_i64(actor, ActorDataKey::LeashHolder.wire_value())
                    .is_some_and(|holder| holder != entities::INVALID_LEASH_HOLDER_ID),
        );
    }

    /// Keeps each hook distinct when several hooks share an owner.
    fn set_hook_owner(&mut self, runtime: u64, owner: Option<i64>) {
        if self.hook_owner.get(&runtime).copied() == owner {
            return;
        }
        if let Some(previous) = self.hook_owner.remove(&runtime) {
            self.owned_hooks.remove(&(previous, runtime));
        }
        if let Some(owner) = owner {
            self.hook_owner.insert(runtime, owner);
            self.owned_hooks.insert((owner, runtime));
        }
    }

    /// Includes hooks whose owner has not spawned yet.
    pub fn has_fishing_hook(&self, owner: i64) -> bool {
        self.owned_hooks
            .range((owner, 0)..=(owner, u64::MAX))
            .next()
            .is_some()
    }

    /// Removes every membership for an actor lifetime that has ended.
    pub fn remove(&mut self, runtime: u64) {
        self.blocks.remove(&runtime);
        self.ropes.remove(&runtime);
        self.set_hook_owner(runtime, None);
        self.tridents.remove(&runtime);
        self.crystals.remove(&runtime);
        self.dragons.remove(&runtime);
        self.clouds.remove(&runtime);
        self.withers.remove(&runtime);
        self.dragon_fireballs.remove(&runtime);
        self.paintings.remove(&runtime);
        self.mob_effects.remove(&runtime);
        self.collidable.remove(runtime);
        self.sleepers.remove(&runtime);
    }
}

/// Keeps a runtime ID in an ordered set exactly while its predicate holds.
fn set(members: &mut BTreeSet<u64>, runtime: u64, present: bool) {
    if present {
        members.insert(runtime);
    } else {
        members.remove(&runtime);
    }
}

#[cfg(test)]
mod tests;
