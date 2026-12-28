//! Publishes an actor's pixels, cape and model together after immutable worker preparation.
use super::{
    ActorKind, ActorStore, PlayerProfile, PlayerSkin,
    skin_unpacking::{Claim, SkinUnpacker, Unpacked},
};
use hashbrown::{HashMap, HashSet};
use protocol::{PackedSkinId, PlayerSkinUnavailable};
use std::sync::Arc;

/// Maximum appearances published per frame to smooth bursts; the local player publishes first.
pub(crate) const MAX_APPEARANCES_PUBLISHED_PER_FRAME: usize = 8;

#[derive(Debug, Default)]
pub(super) struct ReadyAppearances {
    pub(super) profiles: HashMap<[u8; 16], PlayerProfile>,
    /// The packed skin each published profile was unpacked from; absent for a stand-in.
    sources: HashMap<[u8; 16], PackedSkinId>,
    pub(super) unpacker: SkinUnpacker,
    dirty: HashSet<[u8; 16]>,
    #[cfg(test)]
    pub(super) visits: usize,
}

impl ReadyAppearances {
    /// Forgets every appearance, still counting work a worker has begun.
    pub(super) fn clear(&mut self) {
        self.profiles.clear();
        self.sources.clear();
        self.dirty.clear();
        self.unpacker.retain(|_| false);
    }

    /// Rechecks only the final profile and actor for a UUID after a burst of changes.
    pub(super) fn changed(&mut self, uuid: [u8; 16]) {
        self.dirty.insert(uuid);
    }

    /// A vanished unpublished identity has no retained appearance to release.
    pub(super) fn retired(&mut self, uuid: [u8; 16]) {
        if self.profiles.contains_key(&uuid) {
            self.changed(uuid);
        } else {
            self.dirty.remove(&uuid);
        }
    }

    /// Admits a prepared first appearance, a retained replacement, or an unlisted default.
    pub(super) fn admits(
        &self,
        actor: &super::ActorSnapshot,
        prepared: bool,
        players: &HashMap<[u8; 16], PlayerProfile>,
        unlisted: &HashMap<[u8; 16], PlayerProfile>,
    ) -> bool {
        let ActorKind::Player { uuid, .. } = &actor.kind else {
            return true;
        };
        !prepared
            || self
                .profiles
                .get(uuid)
                .is_some_and(|profile| profile.unique_id == actor.unique_id)
            || players.get(uuid).or_else(|| unlisted.get(uuid)).is_none()
    }
}

impl ActorStore {
    /// Publishes bounded ready profiles, retaining old replacements until a tick.
    /// First appearances may publish without a tick. A player whose skin has no room to unpack
    /// wears the default skin and is retried until it does.
    pub(crate) fn prepare_appearances(&mut self, tick: bool) {
        let ready = &mut self.roster.ready_appearances;
        if !self.animation.has_skin_preparation()
            || (!tick && ready.dirty.is_empty() && !self.animation.skin_preparation_pending())
        {
            return;
        }
        self.animation.begin_skin_preparation();
        let profile_for = |uuid: &[u8; 16]| {
            self.roster
                .players
                .get(uuid)
                .or_else(|| self.roster.unlisted_players.get(uuid))
        };
        let runtime_for = |uuid: &[u8; 16], unique_id: i64| {
            let runtime = *self.unique_to_runtime.get(&unique_id)?;
            let actor = self.actors.get(&runtime)?;
            matches!(&actor.kind, ActorKind::Player { uuid: current, .. } if current == uuid)
                .then_some(runtime)
        };
        // Release stale appearances before their memory is offered to others.
        for uuid in &ready.dirty {
            if let Some(previous) = ready.profiles.get(uuid)
                && (profile_for(uuid).is_none_or(|profile| profile.unique_id != previous.unique_id)
                    || runtime_for(uuid, previous.unique_id).is_none())
            {
                ready.profiles.remove(uuid);
                ready.sources.remove(uuid);
            }
        }
        ready
            .unpacker
            .begin_pass(ready.profiles.values().map(|profile| &profile.skin));
        // Every pass through the worker cache must keep published custom sources pinned.
        for profile in ready.profiles.values() {
            if let Some(source) = geometry_source(&profile.skin) {
                self.animation.request_skin_preparation(source);
            }
        }
        let local = self
            .remote_state_excluded_runtime_id
            .and_then(|runtime| self.actors.get(&runtime))
            .and_then(|actor| match &actor.kind {
                ActorKind::Player { uuid, .. } => Some(*uuid),
                _ => None,
            });
        let local_uuid = local;
        let mut published = 0;
        let mut pending = |uuid: &[u8; 16]| {
            #[cfg(test)]
            {
                ready.visits += 1;
            }
            let Some(profile) = profile_for(uuid) else {
                return false;
            };
            let Some(runtime) = runtime_for(uuid, profile.unique_id) else {
                return false;
            };
            let previous = ready.profiles.get(uuid);
            let previous_source = previous.and_then(|previous| geometry_source(&previous.skin));
            let shown = previous.filter(|previous| match &profile.skin {
                PlayerSkin::Packed(packed) => {
                    (ready.sources.get(uuid)).is_some_and(|source| source.names(packed))
                }
                skin => same_skin_allocation(&previous.skin, skin),
            });
            let unpacked = match (&profile.skin, shown) {
                (_, Some(shown)) => Unpacked::Ready(shown.skin.clone()),
                (PlayerSkin::Packed(packed), None) => {
                    let claim = if local_uuid == Some(*uuid) {
                        Claim::Local
                    } else if ready.sources.contains_key(uuid) {
                        Claim::Replacement
                    } else {
                        Claim::First
                    };
                    ready.unpacker.poll(*uuid, packed, claim)
                }
                (skin, None) => Unpacked::Ready(skin.clone()),
            };
            let (skin, stand_in) = match unpacked {
                Unpacked::Ready(skin) => (Some(skin), false),
                Unpacked::NoRoom if previous.is_none() => {
                    let reason = PlayerSkinUnavailable::ResidentBudgetExceeded;
                    (Some(PlayerSkin::Unavailable(reason)), true)
                }
                Unpacked::Running | Unpacked::NoRoom => (None, false),
            };
            let prepared = skin.filter(|skin| {
                geometry_source(skin).is_none_or(|source| {
                    self.animation
                        .request_replacing_skin_preparation(source, previous_source)
                })
            });
            let unchanged = shown.is_some_and(|shown| same_identity(shown, profile));
            let held = unchanged
                || published >= MAX_APPEARANCES_PUBLISHED_PER_FRAME
                || (previous.is_some() && !tick);
            let ready_to_publish = prepared.is_some();
            let Some(skin) = prepared.filter(|_| !held) else {
                if previous.is_some() {
                    self.animation.sync_skin_model(runtime, previous_source);
                }
                return !ready_to_publish || !unchanged;
            };
            self.animation
                .sync_skin_model(runtime, geometry_source(&skin));
            match &profile.skin {
                PlayerSkin::Packed(packed) if !stand_in => {
                    ready.sources.insert(*uuid, packed.id());
                }
                _ => {
                    ready.sources.remove(uuid);
                }
            }
            ready.profiles.insert(
                *uuid,
                PlayerProfile {
                    skin,
                    ..profile.clone()
                },
            );
            published += 1;
            stand_in
        };
        let local = local.filter(|uuid| ready.dirty.remove(uuid) && pending(uuid));
        ready.dirty.retain(pending);
        if let Some(uuid) = local {
            ready.dirty.insert(uuid);
        }
        let ReadyAppearances {
            unpacker, dirty, ..
        } = ready;
        unpacker.retain(|uuid| dirty.contains(uuid));
        self.animation.submit_skin_preparation();
    }

    /// Tests explicitly await their own immutable job without assuming any wall-clock duration.
    #[cfg(test)]
    pub(crate) fn finish_appearance_fixture_batch(&mut self) {
        self.roster.ready_appearances.unpacker.finish_fixture_jobs();
        self.animation.finish_skin_fixture_batch();
    }

    pub(crate) fn appearance_preparation_pending(&self) -> bool {
        self.animation.skin_preparation_pending()
            || self.roster.ready_appearances.unpacker.is_pending()
    }

    /// Newly pending appearances have no drawable body or hand until the matching model is ready.
    pub(super) fn appearance_ready(&self, actor: &super::ActorSnapshot) -> bool {
        self.roster.ready_appearances.admits(
            actor,
            self.animation.has_skin_preparation(),
            &self.roster.players,
            &self.roster.unlisted_players,
        )
    }
}

/// Standard and animated skin bytes keep the source allocation alive until publication.
fn geometry_source(skin: &PlayerSkin) -> Option<&Arc<render_api::SkinGeometrySource>> {
    match skin {
        PlayerSkin::Standard(skin) => skin.geometry.as_ref(),
        PlayerSkin::Packed(_) | PlayerSkin::Unavailable(_) => None,
    }
}

/// Whether two profiles differ only in facts no drawn appearance shows.
fn same_identity(a: &PlayerProfile, b: &PlayerProfile) -> bool {
    let PlayerProfile {
        unique_id,
        listed_unique_id: _,
        username,
        verified,
        xuid: _,
        skin: _,
    } = a;
    *unique_id == b.unique_id && *verified == b.verified && *username == b.username
}

/// Pointer identity avoids comparing large unchanged appearance payloads on every frame.
fn same_skin_allocation(a: &PlayerSkin, b: &PlayerSkin) -> bool {
    match (a, b) {
        (PlayerSkin::Unavailable(a), PlayerSkin::Unavailable(b)) => a == b,
        (PlayerSkin::Standard(a), PlayerSkin::Standard(b)) => {
            let render_api::StandardSkin {
                width: a_width,
                height: a_height,
                rgba8: a_pixels,
                cape: a_cape,
                geometry: a_geometry,
            } = a;
            let render_api::StandardSkin {
                width: b_width,
                height: b_height,
                rgba8: b_pixels,
                cape: b_cape,
                geometry: b_geometry,
            } = b;
            a_width == b_width
                && a_height == b_height
                && Arc::ptr_eq(a_pixels.pixels(), b_pixels.pixels())
                && match (a_geometry, b_geometry) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                }
                && match (a_cape, b_cape) {
                    (Some(a), Some(b)) => {
                        let render_api::CapeImage {
                            width: a_width,
                            height: a_height,
                            rgba8: a_pixels,
                        } = a;
                        let render_api::CapeImage {
                            width: b_width,
                            height: b_height,
                            rgba8: b_pixels,
                        } = b;
                        a_width == b_width
                            && a_height == b_height
                            && Arc::ptr_eq(a_pixels, b_pixels)
                    }
                    (None, None) => true,
                    _ => false,
                }
        }
        _ => false,
    }
}
