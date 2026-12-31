//! Maps authenticated API identities onto nearby actors in the current world lifetime.
use bevy::prelude::Time;
use bevy::time::Real;
use bridge::contract::{CinnabarPlayerState, CinnabarRemoteLoadout};
use chunk_pipeline::WorldStream;
use client_presentation::actor_publication::{RemoteEmote, RemoteHat, RemoteHats};
use client_ui::ui_runtime::UiRuntime;
use cosmetics::emotes::Item;
use launcher_host::launcher_account::LauncherAccount;
use std::{collections::HashMap, sync::Arc, time::Duration};

const _: () =
    assert!(render_model::MAX_RENDERED_PLAYERS <= bridge::contract::CINNABAR_API_MAX_LOOKUP_XUIDS);

#[derive(Clone, PartialEq, Eq)]
enum Identity {
    Xuid(Arc<str>),
    Uuid([u8; 16]),
}

#[derive(Clone, PartialEq, Eq)]
struct Peer {
    identity: Identity,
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
    nearby: Vec<(f32, Peer)>,
    xuids: Vec<String>,
    uuids: Vec<String>,
    by_identity: HashMap<String, usize>,
    resolved: Option<Resolved>,
    last_updates: Updates,
}

struct Resolved {
    generation: u64,
    catalog: u64,
    hats: RemoteHats,
}

/// Presentation observations resolved to the current world actor lifetimes.
#[derive(Clone, Default)]
pub(super) struct Updates {
    pub emotes: Vec<RemoteEmote>,
    pub hats: RemoteHats,
}

impl State {
    /// Orders only the subscribed prefix. The runtime ID makes distance ties deterministic.
    fn publish_nearby(&mut self) {
        let order = |(a, pa): &(f32, Peer), (b, pb): &(f32, Peer)| {
            a.total_cmp(b).then(pa.runtime_id.cmp(&pb.runtime_id))
        };
        if self.nearby.len() > render_model::MAX_RENDERED_PLAYERS {
            self.nearby
                .select_nth_unstable_by(render_model::MAX_RENDERED_PLAYERS, order);
            self.nearby.truncate(render_model::MAX_RENDERED_PLAYERS);
        }
        self.nearby.sort_unstable_by(order);
        let peers = self.nearby.iter().map(|(_, peer)| peer);
        if !peers.clone().eq(&self.peers) {
            self.set_peers(peers.cloned().collect());
        }
        self.nearby.clear();
    }

    /// Changing nearby identities or spawn lifetimes invalidates their slot bindings.
    fn set_peers(&mut self, peers: Vec<Peer>) {
        if self.peers != peers {
            self.by_identity.clear();
            self.xuids.clear();
            self.uuids.clear();
            for (index, peer) in peers.iter().enumerate() {
                let (id, list) = match &peer.identity {
                    Identity::Xuid(xuid) => (xuid.to_string(), &mut self.xuids),
                    Identity::Uuid(uuid) => {
                        (uuid::Uuid::from_bytes(*uuid).to_string(), &mut self.uuids)
                    }
                };
                if let std::collections::hash_map::Entry::Vacant(slot) = self.by_identity.entry(id)
                {
                    list.push(slot.key().clone());
                    slot.insert(index);
                }
            }
            self.xuids.sort_unstable();
            self.uuids.sort_unstable();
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
    reuse: bool,
) -> Updates {
    if reuse
        && state.session == stream.map(|stream| stream.authority().actor_session_id())
        && cosmetics == state.cosmetics
        && state.playback
            == ui
                .and_then(|ui| ui.emotes().playback())
                .map(|clip| (clip.emote, clip.revision))
        && account.is_some()
    {
        return state.last_updates.clone();
    }
    let updates = refresh(stream, ui, cosmetics, account, time, state);
    state.last_updates.clone_from(&updates);
    updates
}

/// Resolves the latest remote loadouts and emotes against live spawn revisions.
fn refresh(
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
        state
            .nearby
            .extend(stream.authority().remote_actors().filter_map(|actor| {
                let protocol::ActorKind::Player { uuid, .. } = &actor.kind else {
                    return None;
                };
                let profile = stream.authority().actor_player_profile(actor.runtime_id)?;
                let identity = if bridge::valid_cinnabar_xuid(&profile.xuid) {
                    Identity::Xuid(Arc::clone(&profile.xuid))
                } else {
                    Identity::Uuid(*uuid)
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
            }));
        state.publish_nearby();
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
                xuids: state.xuids.clone(),
                uuids: state.uuids.clone(),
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
            identity: Identity::Xuid(identity.into()),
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
    fn nearby_prefix_matches_full_distance_order_and_reuses_unchanged_subscriptions() {
        let mut state = State::default();
        let input = (1..=render_model::MAX_RENDERED_PLAYERS as u64 + 4)
            .rev()
            .map(|id| {
                (
                    (id % 3) as f32,
                    Peer {
                        identity: if id % 2 == 0 {
                            Identity::Xuid("42".into())
                        } else {
                            Identity::Uuid([7; 16])
                        },
                        runtime_id: id,
                        spawn_revision: 1,
                    },
                )
            })
            .collect::<Vec<_>>();
        let mut reference = input
            .iter()
            .map(|(distance, peer)| (*distance as u64, peer.runtime_id))
            .collect::<Vec<_>>();
        reference.sort_unstable();
        reference.truncate(render_model::MAX_RENDERED_PLAYERS);
        state.nearby.extend(input.iter().cloned());
        state.publish_nearby();
        assert!(
            state
                .peers
                .iter()
                .map(|p| p.runtime_id)
                .eq(reference.iter().map(|p| p.1))
        );
        assert_eq!(state.xuids, ["42"]);
        assert_eq!(state.uuids, [uuid::Uuid::from_bytes([7; 16]).to_string()]);
        let (_, work) = test_alloc::measure(|| {
            state.nearby.extend(input.iter().rev().cloned());
            state.publish_nearby();
        });
        assert_eq!(work.calls, 0);
    }

    #[test]
    fn unchanged_loadouts_skip_slot_resolution_until_a_peer_or_catalog_changes() {
        let mut state = State::default();
        let peers = |spawn_revision| {
            vec![Peer {
                identity: Identity::Xuid("42".into()),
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
