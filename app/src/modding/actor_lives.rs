//! Publishes every admitted actor's life for `player-state.read-actor-lives`.

use mod_host::module_observations::{ActorLifeObservation, MAX_ACTOR_LIVES};
use std::sync::Arc;

const _: () = assert!(MAX_ACTOR_LIVES == client_world::MAX_ACTOR_LIVES);

/// Life revisions in store order let ordinary movement skip the sort. A revival can change
/// the dead flag without changing its revision.
#[derive(Default)]
pub(super) struct Lives {
    input: Vec<ActorLifeObservation>,
    published: Arc<Vec<ActorLifeObservation>>,
}

impl Lives {
    /// Rebuilds the sorted publication only when the admitted rows differ.
    pub(super) fn publish(
        &mut self,
        authority: Option<&client_world::WorldAuthority>,
        head_available: impl Fn(u64) -> bool,
    ) -> Arc<Vec<ActorLifeObservation>> {
        let rows = || {
            authority
                .into_iter()
                .flat_map(|authority| authority.actor_lives())
                .take(MAX_ACTOR_LIVES)
                .map(|(actor, life)| ActorLifeObservation {
                    runtime_id: actor.runtime_id,
                    head_available: matches!(actor.kind, protocol::ActorKind::Player { .. })
                        && head_available(actor.runtime_id),
                    player: matches!(actor.kind, protocol::ActorKind::Player { .. }),
                    life: mod_host::ActorLife {
                        life: life.life,
                        dead: life.dead,
                    },
                })
        };
        if !rows().eq(self.input.iter().copied()) {
            self.input.clear();
            self.input.extend(rows());
            if Arc::get_mut(&mut self.published).is_none() {
                self.published = Arc::default();
            }
            let lives = Arc::get_mut(&mut self.published).expect("unshared publication");
            lives.clone_from(&self.input);
            lives.sort_unstable_by_key(|observed| observed.runtime_id);
        }
        Arc::clone(&self.published)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Admits one remote actor of `kind` at `position` through the ordered world stream.
    fn spawn(
        stream: &mut chunk_pipeline::WorldStream,
        sequence: u64,
        runtime_id: u64,
        kind: protocol::ActorKind,
        position: [f32; 3],
    ) {
        spawn_with_item(
            stream,
            sequence,
            runtime_id,
            kind,
            position,
            Default::default(),
        );
    }

    fn spawn_with_item(
        stream: &mut chunk_pipeline::WorldStream,
        sequence: u64,
        runtime_id: u64,
        kind: protocol::ActorKind,
        position: [f32; 3],
        held_item: protocol::NetworkItemStack,
    ) {
        stream
            .submit(
                sequence,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(
                    protocol::ActorSpawnEvent {
                        dimension: 0,
                        unique_id: runtime_id as i64,
                        runtime_id,
                        kind,
                        position,
                        velocity: [0.; 3],
                        pitch: 0.,
                        yaw: 0.,
                        head_yaw: 0.,
                        body_yaw: 0.,
                        held_item,
                        metadata: [].into(),
                        attributes: [].into(),
                        properties: [].into(),
                        links: [].into(),
                    },
                )),
            )
            .unwrap();
    }

    /// A world with a local player and no remote actors.
    fn stream() -> chunk_pipeline::WorldStream {
        chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        })
    }

    /// Readers for both imports on both kinds.
    fn all_reads() -> crate::modding::actor_details::Readers {
        let both = mod_host::module_observations::ActorImports {
            equipment: true,
            effects: true,
        };
        crate::modding::actor_details::Readers {
            players: both,
            entities: both,
        }
    }

    /// Changes the visible effect word through actor metadata.
    fn effects(
        stream: &mut chunk_pipeline::WorldStream,
        sequence: u64,
        runtime_id: u64,
        packed: i64,
    ) {
        use protocol::{
            ActorEvent, ActorMetadata, ActorMetadataUpdateEvent, ActorMetadataValue, WorldEvent,
        };
        stream
            .submit(
                sequence,
                WorldEvent::Actor(ActorEvent::Metadata(ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id,
                    metadata: [ActorMetadata {
                        key: protocol_ids::ActorDataKey::VisibleMobEffects.wire_value(),
                        value: ActorMetadataValue::Long(packed),
                    }]
                    .into(),
                    properties: [].into(),
                    tick: 0,
                })),
            )
            .unwrap();
    }

    #[test]
    fn malformed_effect_entries_are_unknown_but_zero_metadata_is_empty() {
        use crate::modding::actor_details::Snapshot;
        let mut stream = stream();
        let mut cache = Snapshot::default();
        let kind = protocol::ActorKind::Entity {
            identifier: "minecraft:bee".into(),
        };
        spawn(&mut stream, 1, 2, kind, [0.; 3]);
        for (sequence, word) in [(2, 1), (3, 19 << 8), (4, 0)] {
            effects(&mut stream, sequence, 2, word);
            let rows = cache.capture(stream.authority(), all_reads()).unwrap();
            assert_eq!(
                rows[&2].effects.as_ref().map(Vec::len),
                (word == 0).then_some(0)
            );
        }
    }

    #[test]
    fn actor_details_track_dropped_stacks_without_changing_frozen_rows() {
        use crate::modding::actor_details::Snapshot;
        use protocol::{ActorEvent, ActorKind, ActorStatusEvent, ActorStatusKind, WorldEvent};

        let mut stream = stream();
        let mut cache = Snapshot::default();
        let network_id = protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.identifier.as_ref() == "minecraft:apple")
            .unwrap()
            .network_id;
        spawn_with_item(
            &mut stream,
            1,
            2,
            ActorKind::Entity {
                identifier: "minecraft:item".into(),
            },
            [0.; 3],
            protocol::NetworkItemStack {
                network_id,
                count: 3,
                ..Default::default()
            },
        );
        let first = cache.capture(stream.authority(), all_reads()).unwrap();
        let original = &first[&2].equipment.as_ref().unwrap().main_hand;
        assert!(original.known);
        assert_eq!(original.item.as_ref().unwrap().network_id, network_id);
        for (sequence, data) in [(2, 5), (3, 0)] {
            stream
                .submit(
                    sequence,
                    WorldEvent::Actor(ActorEvent::Status(ActorStatusEvent {
                        runtime_id: 2,
                        kind: ActorStatusKind::UpdateStackSize,
                        data,
                    })),
                )
                .unwrap();
            let rows = cache.capture(stream.authority(), all_reads()).unwrap();
            let hand = &rows[&2].equipment.as_ref().unwrap().main_hand;
            assert_eq!(hand.known, data != 0);
            assert_eq!(
                hand.item.as_ref().map(|item| item.count),
                (data != 0).then_some(5)
            );
            assert_eq!(original.item.as_ref().unwrap().count, 3);
        }
    }

    /// Frozen rows survive hand, armor, registry and metadata updates and ID reuse.
    #[test]
    fn actor_details_reuse_only_unchanged_rows() {
        use crate::modding::actor_details::Snapshot;
        use protocol::{ActorKind, WorldEvent};
        let mut stream = stream();
        let mut cache = Snapshot::default();
        let kind = || ActorKind::Entity {
            identifier: "minecraft:bee".into(),
        };
        spawn(&mut stream, 1, 2, kind(), [0.; 3]);
        spawn(
            &mut stream,
            2,
            3,
            ActorKind::Player {
                uuid: [3; 16],
                username: "fixture".into(),
            },
            [0.; 3],
        );
        assert!(
            cache
                .capture(stream.authority(), Default::default())
                .is_none()
        );
        let capture = |cache: &mut Snapshot, stream: &chunk_pipeline::WorldStream| {
            cache.capture(stream.authority(), all_reads()).unwrap()
        };
        let first = capture(&mut cache, &stream);
        assert!(Arc::ptr_eq(&first, &capture(&mut cache, &stream)));
        assert!(!first[&2].equipment.as_ref().unwrap().main_hand.known);
        let player = first[&3].equipment.as_ref().unwrap();
        assert!(player.main_hand.known && player.main_hand.item.is_none());
        assert!(!player.offhand.known && !player.body.known);
        assert!(first[&2].effects.is_none());
        let item = protocol::NetworkItemStack {
            network_id: 42,
            count: 3,
            ..Default::default()
        };
        stream
            .submit(
                3,
                WorldEvent::Equipment(protocol::EquipmentEvent {
                    actor_runtime_id: 2,
                    stack: item.clone(),
                    inventory_slot: 0,
                    selected_slot: 0,
                    window_id: 119,
                    handedness: Some(protocol::ActorHandedness::Left),
                }),
            )
            .unwrap();
        let hand = capture(&mut cache, &stream);
        assert!(!Arc::ptr_eq(&first[&2], &hand[&2]));
        assert!(Arc::ptr_eq(&first[&3], &hand[&3]));
        assert_eq!(
            hand[&2]
                .equipment
                .as_ref()
                .unwrap()
                .offhand
                .item
                .as_ref()
                .unwrap()
                .count,
            3
        );
        stream
            .submit(
                4,
                WorldEvent::ArmorEquipment(Box::new(protocol::ArmorEquipmentEvent {
                    actor_runtime_id: 2,
                    helmet: Default::default(),
                    chestplate: Default::default(),
                    leggings: Default::default(),
                    boots: Default::default(),
                    body: item,
                })),
            )
            .unwrap();
        let armor = capture(&mut cache, &stream);
        assert!(!Arc::ptr_eq(&hand[&2], &armor[&2]));
        let gear = armor[&2].equipment.as_ref().unwrap();
        assert_eq!(gear.body.item.as_ref().unwrap().network_id, 42);
        assert!(gear.helmet.known && gear.helmet.item.is_none());
        assert!(stream.seed_item_registry(
            protocol::test_support::items::named_empty_item_registry("test:gear", 42, false)
        ));
        let registry = capture(&mut cache, &stream);
        assert!(!Arc::ptr_eq(&armor[&2], &registry[&2]));
        let changed = registry[&2].equipment.as_ref().unwrap();
        for cell in [&changed.offhand, &changed.body] {
            assert_eq!(
                cell.item.as_ref().unwrap().identifier.as_deref(),
                Some("test:gear")
            );
        }
        assert_ne!(
            gear.body.item.as_ref().unwrap().identifier.as_deref(),
            Some("test:gear")
        );
        effects(&mut stream, 5, 2, (19 << 8) | 3);
        let active = capture(&mut cache, &stream);
        effects(&mut stream, 6, 2, 0);
        let cleared = capture(&mut cache, &stream);
        assert!(cleared[&2].effects.as_ref().unwrap().is_empty());
        assert_eq!(
            active[&2]
                .effects
                .as_ref()
                .unwrap()
                .iter()
                .map(|r| (r.effect_id, r.ambient))
                .collect::<Vec<_>>(),
            [(1, true), (19, false)]
        );
        spawn(&mut stream, 7, 2, kind(), [0.; 3]);
        let spawned = capture(&mut cache, &stream);
        assert!(spawned[&2].effects.is_none());
        assert!(!spawned[&2].equipment.as_ref().unwrap().body.known);
        spawn(&mut stream, 8, 2, kind(), [0.; 3]);
        assert!(!Arc::ptr_eq(
            &spawned[&2],
            &capture(&mut cache, &stream)[&2]
        ));
        stream
            .submit(
                9,
                WorldEvent::Actor(protocol::ActorEvent::Remove(protocol::ActorRemoveEvent {
                    dimension: 0,
                    unique_id: 2,
                })),
            )
            .unwrap();
        assert!(!capture(&mut cache, &stream).contains_key(&2));
        stream
            .submit(
                10,
                WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
                    dimension: 1,
                    position: [0.; 3],
                    ..Default::default()
                }),
            )
            .unwrap();
        assert!(capture(&mut cache, &stream).is_empty());
        assert!(
            cache
                .capture(stream.authority(), Default::default())
                .is_none()
        );
    }

    /// Every admitted actor is published, however far away and however many, sorted with its
    /// kind and current life; the publication's allocation is reused once released.
    #[test]
    fn lives_cover_every_admitted_actor_beyond_the_actor_reads() {
        let mut stream = stream();
        let count = 2 * mod_api::MAX_OBSERVED_ACTORS as u64;
        for index in 0..count {
            let runtime_id = count + 1 - index;
            let kind = if runtime_id.is_multiple_of(2) {
                protocol::ActorKind::Player {
                    uuid: [runtime_id as u8; 16],
                    username: "lives-fixture".into(),
                }
            } else {
                protocol::ActorKind::Entity {
                    identifier: "minecraft:zombie".into(),
                }
            };
            spawn(
                &mut stream,
                index + 1,
                runtime_id,
                kind,
                [1_000. * runtime_id as f32, 64., 0.],
            );
        }
        let mut published = Lives::default();
        let lives = published.publish(Some(stream.authority()), |_| false);
        assert_eq!(
            lives
                .iter()
                .map(|observed| observed.runtime_id)
                .collect::<Vec<_>>(),
            (2..=count + 1).collect::<Vec<_>>()
        );
        assert!(lives.iter().all(|observed| observed.player
            == (observed.runtime_id.is_multiple_of(2))
            && !observed.life.dead));
        let first = lives[0].life;
        assert!(Arc::ptr_eq(
            &lives,
            &published.publish(Some(stream.authority()), |_| false)
        ));
        drop(lives);
        let reused = Arc::as_ptr(&published.published);
        published.publish(Some(stream.authority()), |_| false);
        assert_eq!(
            Arc::as_ptr(&published.published),
            reused,
            "released lives are reused"
        );

        stream
            .submit(
                count + 1,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Status(
                    protocol::ActorStatusEvent {
                        runtime_id: 2,
                        kind: protocol::ActorStatusKind::Death,
                        data: 0,
                    },
                )),
            )
            .unwrap();
        let old = Arc::clone(&published.published);
        let lives = published.publish(Some(stream.authority()), |_| false);
        assert!(!Arc::ptr_eq(&old, &lives));
        assert_eq!(old[0].life, first);
        assert_eq!(lives[0].runtime_id, 2);
        assert!(lives[0].life.dead);
        assert_ne!(lives[0].life.life, first.life, "a death starts a new life");
        drop(lives);
        assert!(published.publish(None, |_| false).is_empty());
    }
}
