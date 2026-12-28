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

    /// Starts the local player's lifetime in the next dimension, where the flags the server
    /// owns still hold. Call it before the actors of the old one are dropped.
    pub(super) fn carry_local_flags(&mut self, revision: u64) {
        let flags = self
            .remote_state_excluded_runtime_id
            .and_then(|runtime_id| self.actor_authority(runtime_id))
            .map(|actor| (actor.runtime_id, movement_flags::server_owned_flags(actor)));
        self.replace_local_actor_lifetime(revision);
        if let Some((runtime_id, flags)) = flags.filter(|(_, flags)| !flags.is_empty()) {
            self.update_unspawned_local_actor(runtime_id, |actor, _, _| {
                actor.metadata.extend(flags)
            });
        }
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
    fn unspawned_local_data_does_not_cross_dimension_reset() {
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
        store.reset_dimension(1, 2, 1);
        store.sync_local_player(7, 70, &super::super::local_tests::local_feed(0.0, 0.0));
        assert!(!store.actors[&7].attributes.contains_key(name));
    }

    #[test]
    fn a_dimension_reset_shows_the_name_again_beside_the_flags_it_keeps() {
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
        store.reset_dimension(1, 2, 1);
        store.sync_local_player(7, 70, &super::super::local_tests::local_feed(0.0, 0.0));
        for flag in [ActorFlag::NoAI, ActorFlag::ShowName] {
            assert!(store.actors[&7].flag(flag.wire_value()), "{flag:?}");
        }
        assert!(!store.actors[&7].flag(ActorFlag::HasGravity.wire_value()));
    }
}
