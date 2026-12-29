//! Keeps one authoritative snapshot while the local actor has no presentation body.

use super::*;

impl ActorStore {
    /// Retains accepted data in the same snapshot type later adopted by synthetic creation.
    pub(super) fn update_unspawned_local_actor(
        &mut self,
        runtime_id: u64,
        update: impl FnOnce(&mut ActorSnapshot, &mut hitbox::Budget, &properties::PropertyRegistry),
    ) {
        if self.remote_state_excluded_runtime_id != Some(runtime_id) {
            return;
        }
        let mut actor = self
            .local_feed
            .pending_local_actor
            .take()
            .unwrap_or_else(|| {
                ActorSnapshot::from_spawn(
                    ActorSpawnEvent {
                        dimension: self.dimension,
                        unique_id: 0,
                        runtime_id,
                        kind: ActorKind::Player {
                            uuid: [0; 16],
                            username: "".into(),
                        },
                        position: [0.0; 3],
                        velocity: [0.0; 3],
                        pitch: 0.0,
                        yaw: 0.0,
                        head_yaw: 0.0,
                        body_yaw: 0.0,
                        held_item: Default::default(),
                        metadata: [].into(),
                        attributes: [].into(),
                        properties: [].into(),
                        links: [].into(),
                    },
                    self.local_feed.local_actor_revision,
                    self.allocate_render_revision(),
                    EntityFacts::pinned().player(),
                    &self.facts.property_registry,
                    &mut self.hitbox_budget,
                )
            });
        update(
            &mut actor,
            &mut self.hitbox_budget,
            &self.facts.property_registry,
        );
        self.local_feed.pending_local_actor = Some(actor);
    }

    /// Keeps what the server set on the local player for the next dimension, where it is the
    /// same actor. Its health is kept with the vitals. Call it before the actors of the old
    /// dimension are dropped.
    pub(super) fn carry_local_authority(&mut self) {
        let Some(actor) = self
            .remote_state_excluded_runtime_id
            .and_then(|runtime_id| self.actors.get(&runtime_id))
        else {
            // Without a body the data already waits for one.
            return;
        };
        let mut kept = actor.clone();
        kept.attributes
            .remove(protocol_ids::Attribute::Health.wire_name());
        self.update_unspawned_local_actor(kept.runtime_id, |actor, _, _| {
            actor.metadata = kept.metadata;
            actor.hitboxes = kept.hitboxes;
            actor.explicit_dimensions = kept.explicit_dimensions;
            actor.attributes = kept.attributes;
        });
    }

    /// Starts the source lifetime before any data for its presentation actor can arrive.
    pub(crate) fn replace_local_actor_lifetime(&mut self, revision: u64) {
        self.local_feed.pending_local_actor = None;
        self.local_feed.local_actor_revision = revision;
    }

    /// Returns the stable source lifetime, including while its presentation actor is absent.
    pub(crate) fn local_actor_revision(&self) -> u64 {
        self.local_feed.local_actor_revision
    }

    /// Reads accepted local data before or after presentation actor creation.
    pub(crate) fn actor_authority(&self, runtime_id: u64) -> Option<&ActorSnapshot> {
        self.actors.get(&runtime_id).or_else(|| {
            self.local_feed
                .pending_local_actor
                .as_ref()
                .filter(|actor| actor.runtime_id == runtime_id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_cross_every_dimension_reset() {
        let mut store = ActorStore::new(1, 0);
        store.exclude_remote_state_for(7);
        let name = protocol_ids::Attribute::Movement.wire_name();
        store.apply(
            1,
            1,
            ActorEvent::Attributes(protocol::ActorAttributesUpdateEvent {
                dimension: 0,
                runtime_id: 7,
                tick: 0,
                attributes: [ActorAttribute {
                    name: name.into(),
                    min: 0.0,
                    max: 1.0,
                    current: 0.2,
                    default: Some(0.2),
                    modifiers: [].into(),
                }]
                .into(),
            }),
        );
        for (revision, dimension) in [(2, 1), (3, 0)] {
            store.reset_dimension(1, revision, dimension);
            store.sync_local_player(7, 70, &super::super::local_tests::local_feed(0.0, 0.0));
            assert_eq!(store.actors[&7].attributes[name].current, 0.2);
        }
    }

    #[test]
    fn a_dimension_reset_keeps_the_metadata_of_a_player_with_a_body() {
        let mut store = ActorStore::new(1, 0);
        store.exclude_remote_state_for(7);
        let key = ActorDataKey::Flags.wire_value();
        store.apply(
            1,
            1,
            ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 7,
                tick: 0,
                metadata: [protocol::ActorMetadata {
                    key,
                    value: ActorMetadataValue::Flags(1 << ActorFlag::NoAI.wire_value()),
                }]
                .into(),
                properties: [].into(),
            }),
        );
        for (revision, dimension) in [(2, 1), (3, 0)] {
            store.reset_dimension(1, revision, dimension);
            store.sync_local_player(7, 70, &super::super::local_tests::local_feed(0.0, 0.0));
            assert!(store.actors[&7].flag(ActorFlag::NoAI.wire_value()));
        }
        assert!(!store.actors[&7].flag(ActorFlag::HasGravity.wire_value()));
    }
}
