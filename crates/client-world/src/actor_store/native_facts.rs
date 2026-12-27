//! Resolves native constructors once per session entry or actor admission.
use super::*;
use assets::interactions::factory_identifier;

impl ActorFacts {
    /// Copies the native base's compiled facts; unknown bases keep unresolved class behavior.
    pub(super) fn entity_fact(&self, kind: &ActorKind) -> EntityFact {
        let ActorKind::Entity { identifier } = kind else {
            return EntityFacts::pinned().player();
        };
        let identifier = factory_identifier(identifier);
        self.custom_actor_facts
            .get(&*identifier)
            .copied()
            .unwrap_or_else(|| EntityFacts::pinned().get(&identifier))
    }
}

impl ActorStore {
    /// Admits each first definition and refreshes actors that preceded its registry entry.
    pub(super) fn apply_entity_bases(&mut self, registry: &protocol::ActorIdentifierRegistry) {
        for entry in registry.entries.iter() {
            let identifier = factory_identifier(&entry.identifier);
            if EntityFacts::pinned().get(&identifier).class_key != 0
                || self.facts.custom_actor_facts.contains_key(&*identifier)
            {
                continue;
            }
            if self.facts.custom_actor_facts.len() >= protocol::MAX_ACTOR_IDENTIFIERS {
                self.skips.actor_identifier_skips += 1;
                continue;
            }
            let base = if entry.base_identifier.is_empty() {
                &entry.identifier
            } else {
                &entry.base_identifier
            };
            let mut fact = EntityFacts::pinned().get(&factory_identifier(base));
            if !entry.base_identifier.is_empty() && fact.class_key == 0 {
                self.skips.actor_identifier_skips += 1;
            }
            if entry.base_identifier.is_empty() && fact.class_key == 0 {
                fact.interactions = assets::interactions::EntityInteractionTraits::GENERIC_MOB;
            }
            self.facts
                .custom_actor_facts
                .insert(std::sync::Arc::from(identifier), fact);
        }
        for actor in self.actors.values_mut() {
            let fact = self.facts.entity_fact(&actor.kind);
            let previous_fact = actor.entity_fact;
            let previous = actor.network_position_offset();
            let previous_spawn = actor.spawn_network_offset();
            if fact.native_class == NativeEntityClass::Minecart
                && previous_fact.native_class == NativeEntityClass::Unresolved
                && previous == 0.0
                && previous_spawn == 0.0
            {
                actor.retain_spawn_heights();
            }
            actor.entity_fact = fact;
            let offset = actor.network_position_offset();
            actor.shift_poses_y(
                previous - offset,
                previous_spawn - actor.spawn_network_offset(),
            );
            self.effect_members.update(actor);
            if actor.entity_fact != previous_fact {
                actor.sync_wither_death();
                actor
                    .status
                    .terrain_interlock
                    .admit_class(fact.native_class);
                self.animation
                    .insert(self.session_id, self.dimension, actor);
            }
        }
    }
}

#[cfg(test)]
mod tests;
