//! A roster removal does not replace a spawned player's skin or model.

use super::*;

impl ActorStore {
    /// The entity ID the player with `uuid` spawned with, if one is present.
    ///
    /// Bedrock links a roster appearance to its player by UUID. Some servers list a different
    /// entity ID (such as the XUID) than the player spawns with, so the spawned ID wins. The local
    /// player is present from login, but gives way to a remote player spawned under its UUID.
    pub(super) fn spawned_player_unique_id(&self, uuid: &[u8; 16]) -> Option<i64> {
        self.actors.values().find_map(|actor| {
            (self.remote_state_excluded_runtime_id != Some(actor.runtime_id)
                && matches!(&actor.kind, ActorKind::Player { uuid: actor_uuid, .. } if actor_uuid == uuid))
            .then_some(actor.unique_id)
        })
        .or_else(|| self.local_unique_id.filter(|_| self.local_uuid == Some(*uuid)))
    }

    /// [`Self::spawned_player_unique_id`] for every spawned UUID from one pass over the actors.
    /// Each UUID keeps the first actor that pass visits, the actor the per-UUID search returns
    /// while the actor set is unchanged.
    pub(super) fn spawned_player_unique_ids(&self) -> HashMap<[u8; 16], i64> {
        let mut ids = HashMap::new();
        for actor in self.actors.values() {
            if self.remote_state_excluded_runtime_id != Some(actor.runtime_id)
                && let ActorKind::Player { uuid, .. } = &actor.kind
            {
                ids.entry(*uuid).or_insert(actor.unique_id);
            }
        }
        if let (Some(uuid), Some(unique_id)) = (self.local_uuid, self.local_unique_id) {
            ids.entry(uuid).or_insert(unique_id);
        }
        ids
    }

    /// The roster identity whose appearance the local player wears: the entry under its login
    /// UUID, else one listed with its entity ID. The synthetic profile never counts.
    pub(super) fn listed_local_identity(
        &self,
        unique_id: i64,
    ) -> Option<([u8; 16], std::sync::Arc<str>)> {
        let PlayerRoster {
            players,
            unlisted_players,
            ..
        } = &self.roster;
        self.local_uuid
            .and_then(|uuid| {
                players
                    .get_key_value(&uuid)
                    .or_else(|| unlisted_players.get_key_value(&uuid))
            })
            .into_iter()
            .chain(players.iter())
            .chain(unlisted_players.iter())
            .find(|(uuid, profile)| {
                Some(**uuid) != self.synthetic.synthetic_local_uuid
                    && profile.unique_id == unique_id
            })
            .map(|(uuid, profile)| (*uuid, std::sync::Arc::clone(&profile.username)))
    }

    /// Relinks the listed appearance of the remote player at `runtime_id` to its spawned ID.
    pub(super) fn adopt_spawned_unique_id(&mut self, runtime_id: u64) {
        if self.remote_state_excluded_runtime_id == Some(runtime_id) {
            return;
        }
        let Some(actor) = self.actors.get(&runtime_id) else {
            return;
        };
        let ActorKind::Player { uuid, .. } = &actor.kind else {
            return;
        };
        let (uuid, unique_id) = (*uuid, actor.unique_id);
        if let Some(profile) = self.roster.players.get_mut(&uuid) {
            profile.unique_id = unique_id;
        } else if let Some(profile) = self.roster.unlisted_players.get_mut(&uuid) {
            profile.unique_id = unique_id;
        }
    }

    /// Removes the roster entry, keeping its appearance while the matching actor exists.
    pub(super) fn unlist_player(&mut self, uuid: &[u8; 16]) {
        let Some(profile) = self.roster.players.remove(uuid) else {
            return;
        };
        self.roster.portraits.remove(uuid);
        if appearance_in_use(
            &self.actors,
            &self.unique_to_runtime,
            self.remote_state_excluded_runtime_id,
            self.synthetic.synthetic_local_uuid,
            uuid,
            profile.unique_id,
        ) {
            self.roster.unlisted_players.insert(*uuid, profile);
        } else {
            self.roster.ready_appearances.retired(*uuid);
            self.roster.retained_player_skin_bytes = self
                .roster
                .retained_player_skin_bytes
                .saturating_sub(retained_skin_bytes(&profile.skin));
        }
    }

    /// Releases unlisted appearances when their actor lifetime ends, including replacements.
    pub(super) fn prune_unlisted_players(&mut self) {
        self.roster.unlisted_players.retain(|uuid, profile| {
            let live = appearance_in_use(
                &self.actors,
                &self.unique_to_runtime,
                self.remote_state_excluded_runtime_id,
                self.synthetic.synthetic_local_uuid,
                uuid,
                profile.unique_id,
            );
            if !live {
                self.roster.ready_appearances.retired(*uuid);
                self.roster.retained_player_skin_bytes = self
                    .roster
                    .retained_player_skin_bytes
                    .saturating_sub(retained_skin_bytes(&profile.skin));
            }
            live
        });
    }
}

/// Whether a live actor still shows the appearance listed under `uuid` for `unique_id`: a player
/// actor with that unique ID carrying `uuid`, or the local actor carrying its synthetic profile.
/// The actor indexed under `unique_id` answers without a scan; only a miss scans every actor,
/// which also covers actors the index does not name.
fn appearance_in_use(
    actors: &HashMap<u64, ActorSnapshot>,
    unique_to_runtime: &HashMap<i64, u64>,
    excluded_runtime_id: Option<u64>,
    synthetic_local_uuid: Option<[u8; 16]>,
    uuid: &[u8; 16],
    unique_id: i64,
) -> bool {
    let shows = |actor: &ActorSnapshot| {
        actor.unique_id == unique_id
            && matches!(&actor.kind, ActorKind::Player { uuid: actor_uuid, .. }
                if actor_uuid == uuid || (excluded_runtime_id == Some(actor.runtime_id)
                    && synthetic_local_uuid == Some(*actor_uuid)))
    };
    unique_to_runtime
        .get(&unique_id)
        .and_then(|runtime_id| actors.get(runtime_id))
        .is_some_and(shows)
        || actors.values().any(shows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{ActorRemoveEvent, PlayerListUpdateEvent};
    use render_api::{CLASSIC_SKIN_SIDE, StandardSkin};
    use std::sync::Arc;

    const ROSTER_XUID: &str = "11";

    /// Lists a player with an identifiable skin and a retained custom-model source.
    fn add(byte: u8) -> ActorEvent {
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Add {
                uuid: [1; 16],
                unique_id: 1,
                username: "player".into(),
                verified: true,
                xuid: ROSTER_XUID.into(),
                skin: PlayerSkin::Standard(StandardSkin {
                    width: CLASSIC_SKIN_SIDE as u32,
                    height: CLASSIC_SKIN_SIDE as u32,
                    rgba8: vec![byte; CLASSIC_SKIN_SIDE * CLASSIC_SKIN_SIDE * 4].into(),
                    cape: None,
                    geometry: Some(Arc::new(render_api::SkinGeometrySource {
                        resource_patch: "patch".into(),
                        geometry_data: "model".into(),
                        animations: Arc::from([]),
                    })),
                }),
            }]),
        })
    }

    /// Lists the player under `unique_id` instead of the ID it spawns with.
    fn add_listed_as(unique_id: i64) -> ActorEvent {
        let ActorEvent::PlayerList(update) = add(9) else {
            unreachable!()
        };
        let entries = update
            .entries
            .iter()
            .cloned()
            .map(|entry| match entry {
                PlayerListEntry::Add {
                    uuid,
                    username,
                    verified,
                    xuid,
                    skin,
                    ..
                } => PlayerListEntry::Add {
                    uuid,
                    unique_id,
                    username,
                    verified,
                    xuid,
                    skin,
                },
                other => other,
            })
            .collect();
        ActorEvent::PlayerList(PlayerListUpdateEvent { entries })
    }

    /// Spawns the listed player under its current actor lifetime.
    fn spawn() -> ActorEvent {
        ActorEvent::Spawn(protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id: 1,
            runtime_id: 2,
            kind: ActorKind::Player {
                uuid: [1; 16],
                username: "player".into(),
            },
            position: [0.0, 64.0, 0.0],
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: Default::default(),
            metadata: Arc::from([]),
            attributes: Arc::from([]),
            properties: Arc::from([]),
            links: Arc::from([]),
        })
    }

    /// Removes the player's roster entry without removing the actor.
    fn unlist() -> ActorEvent {
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Remove { uuid: [1; 16] }]),
        })
    }

    #[test]
    fn roster_removal_keeps_spawned_skin_and_model_until_actor_despawn() {
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, add(9));
        store.apply(1, 2, spawn());
        let skin = store.player_profile(2).unwrap().skin.clone();
        let retained = store.roster.retained_player_skin_bytes;
        store.apply(1, 3, unlist());
        assert_eq!(store.player_count(), 0);
        assert_eq!(store.player_profile(2).unwrap().skin, skin);
        assert_eq!(store.roster.retained_player_skin_bytes, retained);
        store.apply(1, 4, unlist());
        assert_eq!(store.roster.retained_player_skin_bytes, retained);
        store.apply(
            1,
            5,
            ActorEvent::Remove(ActorRemoveEvent {
                dimension: 0,
                unique_id: 1,
            }),
        );
        assert!(store.roster.unlisted_players.is_empty());
        assert_eq!(store.roster.retained_player_skin_bytes, 0);
    }

    #[test]
    fn relisting_and_skin_updates_replace_one_retained_appearance_without_double_accounting() {
        let mut store = ActorStore::with_limits(1, 0, 4, 1, 100_000);
        store.apply(1, 1, add(1));
        store.apply(1, 2, spawn());
        let retained = store.roster.retained_player_skin_bytes;
        store.apply(1, 3, unlist());
        let ActorEvent::PlayerList(update) = add(2) else {
            unreachable!()
        };
        let PlayerListEntry::Add { skin, .. } = &update.entries[0] else {
            unreachable!()
        };
        assert_eq!(
            store.apply(
                1,
                4,
                ActorEvent::Skin {
                    uuid: [1; 16],
                    skin: skin.clone()
                }
            ),
            ActorApplyResult::Updated
        );
        assert_eq!(store.player_profile(2).unwrap().skin, *skin);
        assert_eq!(store.roster.retained_player_skin_bytes, retained);
        store.apply(1, 5, add(3));
        assert_eq!(store.player_count(), 1);
        assert!(store.roster.unlisted_players.is_empty());
        assert_eq!(store.roster.retained_player_skin_bytes, retained);
        store.apply(1, 6, unlist());
        store.reset_dimension(1, 7, 1);
        assert!(store.roster.unlisted_players.is_empty());
        assert_eq!(store.roster.retained_player_skin_bytes, 0);
    }

    #[test]
    fn a_player_listed_under_another_entity_id_keeps_its_appearance() {
        // Some servers list players by XUID rather than by the entity ID they spawn with.
        const XUID: i64 = 2_535_468_296_790_551;
        for spawn_first in [false, true] {
            let mut store = ActorStore::new(1, 0);
            let (first, second) = if spawn_first {
                (spawn(), add_listed_as(XUID))
            } else {
                (add_listed_as(XUID), spawn())
            };
            store.apply(1, 1, first);
            store.apply(1, 2, second);
            let profile = store
                .player_profile(2)
                .unwrap_or_else(|| panic!("no appearance when spawn_first={spawn_first}"));
            assert_eq!(&*profile.username, "player");
        }
    }

    #[test]
    fn a_multi_entry_roster_adopts_spawned_ids_only_for_spawned_players() {
        const XUID: i64 = 2_535_468_296_790_551;
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, spawn());
        let ActorEvent::PlayerList(listed) = add_listed_as(XUID) else {
            unreachable!()
        };
        let PlayerListEntry::Add {
            username,
            verified,
            xuid,
            skin,
            ..
        } = listed.entries[0].clone()
        else {
            unreachable!()
        };
        let unspawned = PlayerListEntry::Add {
            uuid: [4; 16],
            unique_id: XUID + 1,
            username,
            verified,
            xuid,
            skin,
        };
        let entries = [listed.entries[0].clone(), unspawned];
        store.apply(
            1,
            2,
            ActorEvent::PlayerList(PlayerListUpdateEvent {
                entries: Arc::from(entries),
            }),
        );
        assert_eq!(store.roster.players[&[1; 16]].unique_id, 1);
        assert_eq!(store.roster.players[&[4; 16]].unique_id, XUID + 1);
        for uuid in [[1; 16], [4; 16]] {
            assert_eq!(&*store.roster.players[&uuid].xuid, ROSTER_XUID);
        }
    }

    /// A store whose local player is runtime 2, entity ID 1 and login UUID `[1; 16]`.
    fn local_store() -> ActorStore {
        let mut store = ActorStore::new(1, 0);
        store.exclude_remote_state_for(2);
        store.set_local_unique_id(1);
        store.set_local_uuid(Some([1; 16]));
        store
    }

    /// The skin `event` lists for its first player.
    fn listed_skin(event: ActorEvent) -> PlayerSkin {
        let ActorEvent::PlayerList(update) = event else {
            unreachable!()
        };
        let PlayerListEntry::Add { skin, .. } = &update.entries[0] else {
            unreachable!()
        };
        skin.clone()
    }

    /// A costume reached the tab list but not the local body when the server listed the player
    /// under an entity ID other than the one it joined with.
    #[test]
    fn the_local_player_wears_costumes_listed_under_another_entity_id() {
        const XUID: i64 = 2_535_468_296_790_551;
        let feed = super::super::local_tests::local_feed(0.0, 0.0);
        for listed_first in [false, true] {
            let mut store = local_store();
            if !listed_first {
                store.sync_local_player(2, 1, &feed);
                assert_eq!(store.player_profile(2).unwrap().skin, feed.skin);
            }
            store.apply(1, 1, add_listed_as(XUID));
            store.sync_local_player(2, 1, &feed);
            assert_eq!(
                store.player_profile(2).unwrap().skin,
                listed_skin(add_listed_as(XUID))
            );

            let costume = listed_skin(add(7));
            store.apply(
                1,
                2,
                ActorEvent::Skin {
                    uuid: [1; 16],
                    skin: costume.clone(),
                },
            );
            store.sync_local_player(2, 1, &feed);
            assert_eq!(store.player_profile(2).unwrap().skin, costume);
            assert_eq!(store.player_list_skin(&[1; 16]), Some(&costume));
            assert_eq!(
                store.roster.retained_player_skin_bytes,
                retained_skin_bytes(&costume)
            );

            // A relisting keeps the link before the next pose feed, in either roster path.
            for (sequence, entries) in [(3, 1), (4, 2)] {
                let ActorEvent::PlayerList(update) = add_listed_as(XUID) else {
                    unreachable!()
                };
                let entries = vec![update.entries[0].clone(); entries].into();
                store.apply(
                    1,
                    sequence,
                    ActorEvent::PlayerList(PlayerListUpdateEvent { entries }),
                );
                assert_eq!(
                    store.player_profile(2).unwrap().skin,
                    listed_skin(add_listed_as(XUID))
                );
            }
        }
    }

    /// Another listed player may carry the local entity ID; the login UUID decides.
    #[test]
    fn the_local_player_never_wears_another_players_entry_over_its_own() {
        let mut store = local_store();
        let own = listed_skin(add(9));
        let entry = |uuid, unique_id, skin| PlayerListEntry::Add {
            uuid,
            unique_id,
            username: "player".into(),
            verified: true,
            xuid: "".into(),
            skin,
        };
        let mut entries = vec![entry([1; 16], 40, own.clone())];
        entries.extend((3..11).map(|byte| entry([byte; 16], 1, listed_skin(add(byte)))));
        store.apply(
            1,
            1,
            ActorEvent::PlayerList(PlayerListUpdateEvent {
                entries: entries.into(),
            }),
        );
        let feed = super::super::local_tests::local_feed(0.0, 0.0);
        store.sync_local_player(2, 1, &feed);
        assert_eq!(store.player_profile(2).unwrap().skin, own);
    }

    /// Linking the local player must not hide a remote player spawned under the same UUID.
    #[test]
    fn a_remote_player_spawned_under_the_login_uuid_keeps_its_appearance() {
        let mut store = ActorStore::new(1, 0);
        store.exclude_remote_state_for(3);
        store.set_local_unique_id(5);
        store.set_local_uuid(Some([1; 16]));
        store.apply(1, 1, spawn());
        store.apply(1, 2, add_listed_as(40));
        let feed = super::super::local_tests::local_feed(0.0, 0.0);
        store.sync_local_player(3, 5, &feed);
        assert_eq!(store.player_profile(2).unwrap().skin, listed_skin(add(9)));
        assert_eq!(store.player_profile(3).unwrap().skin, feed.skin);
    }

    #[test]
    fn unspawned_roster_removal_releases_appearance_immediately() {
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, add(9));
        store.apply(1, 2, unlist());
        assert!(store.roster.unlisted_players.is_empty());
        assert_eq!(store.roster.retained_player_skin_bytes, 0);
    }
    #[test]
    fn replacing_an_actor_releases_its_unlisted_appearance() {
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, add(9));
        store.apply(1, 2, spawn());
        store.apply(1, 3, unlist());
        let ActorEvent::Spawn(mut replacement) = spawn() else {
            unreachable!()
        };
        replacement.unique_id = 3;
        replacement.kind = ActorKind::Player {
            uuid: [3; 16],
            username: "replacement".into(),
        };
        store.apply(1, 4, ActorEvent::Spawn(replacement));
        assert!(store.roster.unlisted_players.is_empty());
        assert_eq!(store.roster.retained_player_skin_bytes, 0);
    }
}
