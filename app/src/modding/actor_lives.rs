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
    ) -> Arc<Vec<ActorLifeObservation>> {
        let rows = || {
            authority
                .into_iter()
                .flat_map(|authority| authority.actor_lives())
                .take(MAX_ACTOR_LIVES)
                .map(|(actor, life)| ActorLifeObservation {
                    runtime_id: actor.runtime_id,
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
                        held_item: Default::default(),
                        metadata: [].into(),
                        attributes: [].into(),
                        properties: [].into(),
                        links: [].into(),
                    },
                )),
            )
            .unwrap();
    }

    /// The same world supplies lives and lazy details, including unknown and known-empty cells.
    #[test]
    fn actor_details_use_current_world_evidence_only() {
        use crate::modding::actor_details::{during_frame, effects, equipment, scope};
        use protocol::{
            ActorEvent, ActorMetadata, ActorMetadataUpdateEvent, ActorMetadataValue, WorldEvent,
        };
        let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        spawn(
            &mut stream,
            1,
            2,
            protocol::ActorKind::Entity {
                identifier: "minecraft:bee".into(),
            },
            [0.; 3],
        );
        spawn(
            &mut stream,
            2,
            3,
            protocol::ActorKind::Player {
                uuid: [3; 16],
                username: "fixture".into(),
            },
            [0.; 3],
        );
        let initial = scope(stream.authority());
        during_frame(Some(stream.authority()), || {
            assert!(!equipment(initial, 2).unwrap().main_hand.known);
            let player = equipment(initial, 3).unwrap();
            assert!(player.main_hand.known && player.main_hand.item.is_none());
            assert!(!player.offhand.known && !player.body.known);
            assert!(effects(initial, 2).is_none());
        });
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
        for (sequence, packed) in [(5, (19 << 8) | 3), (6, 0)] {
            stream
                .submit(
                    sequence,
                    WorldEvent::Actor(ActorEvent::Metadata(ActorMetadataUpdateEvent {
                        dimension: 0,
                        runtime_id: 2,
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
            let current = scope(stream.authority());
            during_frame(Some(stream.authority()), || {
                assert!(equipment(initial, 2).is_none());
                let gear = equipment(current, 2).unwrap();
                assert_eq!(gear.offhand.item.unwrap().count, 3);
                assert_eq!(gear.body.item.unwrap().network_id, 42);
                assert!(gear.helmet.known && gear.helmet.item.is_none());
                let rows = effects(current, 2).unwrap();
                if packed == 0 {
                    assert!(rows.is_empty());
                } else {
                    assert_eq!(
                        rows.iter()
                            .map(|r| (r.effect_id, r.ambient))
                            .collect::<Vec<_>>(),
                        [(1, true), (19, false)]
                    );
                }
            });
        }
        assert!(equipment(initial, 2).is_none() && effects(initial, 2).is_none());
    }

    /// Every admitted actor is published, however far away and however many, sorted with its
    /// kind and current life; the publication's allocation is reused once released.
    #[test]
    fn lives_cover_every_admitted_actor_beyond_the_actor_reads() {
        let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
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
        let lives = published.publish(Some(stream.authority()));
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
            &published.publish(Some(stream.authority()))
        ));
        drop(lives);
        let reused = Arc::as_ptr(&published.published);
        published.publish(Some(stream.authority()));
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
        let lives = published.publish(Some(stream.authority()));
        assert!(!Arc::ptr_eq(&old, &lives));
        assert_eq!(old[0].life, first);
        assert_eq!(lives[0].runtime_id, 2);
        assert!(lives[0].life.dead);
        assert_ne!(lives[0].life.life, first.life, "a death starts a new life");
        drop(lives);
        assert!(published.publish(None).is_empty());
    }
}
