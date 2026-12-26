//! Maps authenticated API identities onto nearby actors in the current world lifetime.
use bevy::prelude::Time;
use bevy::time::Real;
use bridge::contract::{CinnabarPlayerState, CinnabarRemoteLoadout};
use chunk_pipeline::WorldStream;
use client_presentation::actor_publication::{RemoteEmote, RemoteHat, RemoteHats};
use client_ui::ui_runtime::UiRuntime;
use cosmetics::emotes::Item;
use launcher_host::launcher_account::LauncherAccount;
use std::{collections::HashMap, time::Duration};

const _: () =
    assert!(render_model::MAX_RENDERED_PLAYERS <= bridge::contract::CINNABAR_API_MAX_LOOKUP_XUIDS);

#[derive(PartialEq, Eq)]
struct Peer {
    identity: String,
    runtime_id: u64,
    spawn_revision: u64,
}

#[derive(Default)]
pub(crate) struct State {
    session: Option<u64>,
    refreshed: Option<Duration>,
    reported: Option<Duration>,
    playback: Option<(Item, u64)>,
    cosmetics: Vec<cosmetics::Item>,
    peers: Vec<Peer>,
    by_identity: HashMap<String, usize>,
    resolved: Option<Resolved>,
}

struct Resolved {
    generation: u64,
    catalog: u64,
    hats: RemoteHats,
}

/// Presentation observations resolved to the current world actor lifetimes.
#[derive(Default)]
pub(super) struct Updates {
    pub emotes: Vec<RemoteEmote>,
    pub hats: RemoteHats,
}

impl State {
    /// Changing nearby identities or spawn lifetimes invalidates their slot bindings.
    fn set_peers(&mut self, peers: Vec<Peer>) {
        if self.peers != peers {
            self.by_identity.clear();
            for (index, peer) in peers.iter().enumerate() {
                self.by_identity
                    .entry(peer.identity.clone())
                    .or_insert(index);
            }
            self.peers = peers;
            self.resolved = None;
        }
    }

    /// The nearest matching XUID or UUID wins, including duplicate identities.
    fn peer(&self, xuid: &str, uuid: &str) -> Option<&Peer> {
        let index = self
            .by_identity
            .get(xuid)
            .into_iter()
            .chain(self.by_identity.get(uuid))
            .min()?;
        self.peers.get(*index)
    }

    /// Each consumer rechecks the spawn revision against the live world at draw time.
    fn hats(
        &mut self,
        (generation, loadouts): (u64, &[CinnabarRemoteLoadout]),
        catalog: u64,
    ) -> RemoteHats {
        if let Some(cached) = &self.resolved
            && cached.generation == generation
            && cached.catalog == catalog
        {
            return cached.hats.clone();
        }
        let hats = loadouts
            .iter()
            .filter_map(|value| {
                self.peer(&value.xuid, &value.uuid)
                    .map(|peer| (peer, value))
            })
            .flat_map(|(peer, value)| {
                let slots = value
                    .slots
                    .iter()
                    .map(|slot| (slot.slot.clone(), Some(slot.item_id.clone())))
                    .collect();
                // The authenticated API has already checked the sender's entitlements.
                cosmetics::resolve(&slots, |_| true)
                    .into_iter()
                    .map(move |hat| RemoteHat {
                        runtime_id: peer.runtime_id,
                        spawn_revision: peer.spawn_revision,
                        hat,
                    })
            })
            .collect::<RemoteHats>();
        self.resolved = Some(Resolved {
            generation,
            catalog,
            hats: hats.clone(),
        });
        hats
    }
}

/// Exchanges only nearby player identities, clearing subscriptions and playback on leaving a world.
pub(super) fn exchange(
    stream: Option<&WorldStream>,
    ui: Option<&UiRuntime>,
    cosmetics: &[cosmetics::Item],
    account: Option<&LauncherAccount>,
    time: &Time<Real>,
    state: &mut State,
) -> Updates {
    let Some(account) = account else {
        cosmetics::set_ownership("", &[]);
        return Updates::default();
    };
    let session = stream.map(|stream| stream.authority().actor_session_id());
    let now = time.elapsed();
    let changed = session != state.session;
    if changed {
        state.set_peers(Vec::new());
        state.resolved = None;
        state.refreshed = None;
        state.reported = None;
        state.session = session;
    }
    if let Some(stream) = stream
        && state
            .refreshed
            .is_none_or(|last| now.saturating_sub(last) >= Duration::from_millis(500))
    {
        let local = stream
            .authority()
            .actor(stream.local_player_runtime_id())
            .map_or([0.0; 3], |actor| actor.position);
        let mut nearby: Vec<_> = stream
            .authority()
            .remote_actors()
            .filter_map(|actor| {
                let protocol::ActorKind::Player { uuid, .. } = &actor.kind else {
                    return None;
                };
                let profile = stream.authority().actor_player_profile(actor.runtime_id)?;
                let identity = if bridge::valid_cinnabar_xuid(&profile.xuid) {
                    profile.xuid.to_string()
                } else {
                    uuid::Uuid::from_bytes(*uuid).to_string()
                };
                let distance: f32 = actor
                    .position
                    .iter()
                    .zip(local)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum();
                Some((
                    distance,
                    Peer {
                        identity,
                        runtime_id: actor.runtime_id,
                        spawn_revision: actor.spawn_revision,
                    },
                ))
            })
            .collect();
        nearby.sort_by(|(a, pa), (b, pb)| a.total_cmp(b).then(pa.runtime_id.cmp(&pb.runtime_id)));
        state.set_peers(
            nearby
                .into_iter()
                .take(render_model::MAX_RENDERED_PLAYERS)
                .map(|(_, peer)| peer)
                .collect(),
        );
        state.refreshed = Some(now);
    }
    let playback = stream.and(ui).and_then(|ui| ui.emotes().playback());
    let key = playback.map(|clip| (clip.emote, clip.revision));
    if changed
        || cosmetics != state.cosmetics
        || key != state.playback
        || state
            .reported
            .is_none_or(|last| now.saturating_sub(last) >= Duration::from_millis(100))
    {
        let (mut xuids, mut uuids): (Vec<String>, Vec<String>) = state
            .peers
            .iter()
            .map(|peer| peer.identity.clone())
            .partition(|id| bridge::valid_cinnabar_xuid(id));
        xuids.sort_unstable();
        xuids.dedup();
        uuids.sort_unstable();
        uuids.dedup();
        account.set_shared_players(
            session.unwrap_or(0),
            CinnabarPlayerState {
                slots: cosmetics
                    .iter()
                    .map(|item| bridge::contract::CinnabarCosmeticSlot {
                        slot: item.descriptor().slot.clone(),
                        item_id: item.id().to_owned(),
                    })
                    .collect(),
                xuids,
                uuids,
                emote_id: playback.map_or_else(String::new, |clip| clip.emote.id().to_owned()),
                elapsed_ms: playback.map_or(0, |clip| {
                    u32::try_from(
                        u64::try_from(now.as_millis())
                            .unwrap_or(u64::MAX)
                            .saturating_sub(clip.start_millis),
                    )
                    .unwrap_or(u32::MAX)
                }),
                playback_id: playback.map_or(0, |clip| clip.revision),
            },
        );
        state.playback = key;
        state.cosmetics = cosmetics.to_vec();
        state.reported = Some(now);
    }
    let updates = account.shared_player_updates();
    let (xuid, owned) = updates.ownership();
    cosmetics::set_ownership(xuid, owned);
    let Some(stream) = stream else {
        return Updates::default();
    };
    Updates {
        emotes: updates
            .emotes()
            .filter_map(|(emote, elapsed_ms)| {
                let clip = Item::from_id(&emote.emote_id)?;
                let peer = state.peer(&emote.xuid, &emote.uuid)?;
                let actor = stream.authority().actor(peer.runtime_id)?;
                if actor.spawn_revision != peer.spawn_revision
                    || actor.status.dead
                    || actor.is_sleeping()
                {
                    return None;
                }
                Some(RemoteEmote {
                    runtime_id: peer.runtime_id,
                    spawn_revision: peer.spawn_revision,
                    emote: clip,
                    elapsed: elapsed_ms as f64 / 1_000.0,
                })
            })
            .collect(),
        hats: state.hats(updates.loadouts(), cosmetics::Item::generation()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_aliases_and_duplicates_preserve_distance_order() {
        let mut state = State::default();
        let peer = |identity: &str, runtime_id| Peer {
            identity: identity.into(),
            runtime_id,
            spawn_revision: 1,
        };
        state.set_peers(vec![peer("uuid", 1), peer("42", 2), peer("42", 3)]);
        assert_eq!(state.peer("42", "uuid").unwrap().runtime_id, 1);
        assert_eq!(state.peer("42", "other").unwrap().runtime_id, 2);
        state.set_peers(vec![peer("42", 3)]);
        assert_eq!(state.peer("42", "uuid").unwrap().runtime_id, 3);
        assert!(state.peer("other", "uuid").is_none());
    }

    #[test]
    fn unchanged_loadouts_skip_slot_resolution_until_a_peer_or_catalog_changes() {
        let mut state = State::default();
        let peers = |spawn_revision| {
            vec![Peer {
                identity: "42".into(),
                runtime_id: 7,
                spawn_revision,
            }]
        };
        let loadouts = [CinnabarRemoteLoadout {
            xuid: "42".into(),
            slots: vec![bridge::contract::CinnabarCosmeticSlot {
                slot: "head".into(),
                item_id: "fixture:absent".into(),
            }],
            ..Default::default()
        }];
        state.set_peers(peers(1));
        state.hats((1, &loadouts), 1);
        let work = |state: &mut State, generation, catalog| {
            test_alloc::measure(|| state.hats((generation, &loadouts), catalog))
                .1
                .calls
        };
        state.set_peers(peers(1));
        assert_eq!(work(&mut state, 1, 1), 0);
        assert!(work(&mut state, 2, 1) > 0);
        assert!(work(&mut state, 2, 2) > 0);
        assert_eq!(work(&mut state, 2, 2), 0);
        state.set_peers(peers(2));
        assert!(work(&mut state, 2, 2) > 0);
    }
}
