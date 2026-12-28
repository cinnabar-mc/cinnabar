//! Retained collision bounds owned by solid actor membership.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use assets::facts::entity::NativeEntityClass;

use super::{ActorSnapshot, falling_block::fallen_bounds};

/// Feet-anchored minimum and maximum corners, before simulation coordinate conversion.
pub type ActorCollisionBounds = ([f32; 3], [f32; 3]);

/// Deepest overlap, per axis in blocks, that a solid actor lets movers around it be ejected from.
const EJECTION_LIMIT: [f32; 3] = [0.1; 3];
const HAPPY_GHAST_EJECTION_LIMIT: [f32; 3] = [0.1, 2.0, 0.1];

/// One solid actor as movement collides with it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorCollider {
    pub bounds: ActorCollisionBounds,
    /// Blocks players.
    pub collidable: bool,
    /// Blocks boats.
    pub stackable: bool,
    /// Holds up players whose feet are at or above its top, even when not collidable.
    pub falling_block: bool,
    /// Deepest overlap, per axis in blocks, that movers around the actor are ejected from.
    pub ejection_limit: [f32; 3],
}

impl ActorCollider {
    fn of(actor: &ActorSnapshot) -> Option<Self> {
        Some(Self {
            bounds: fallen_bounds(actor)?,
            collidable: actor.is_collidable(),
            stackable: actor.is_stackable(),
            falling_block: actor.entity_fact.native_class == NativeEntityClass::FallingBlock,
            ejection_limit: match actor.entity_fact.native_class {
                NativeEntityClass::HappyGhast => HAPPY_GHAST_EJECTION_LIMIT,
                NativeEntityClass::Shulker => actor.shulker_ejection_limit(),
                _ => EJECTION_LIMIT,
            },
        })
    }

    /// Exact coordinates, including retained non-finite values and signed zeroes.
    fn bits(self) -> ([[u32; 3]; 3], [bool; 3]) {
        let (min, max) = self.bounds;
        (
            [min, max, self.ejection_limit].map(|corner| corner.map(f32::to_bits)),
            [self.collidable, self.stackable, self.falling_block],
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct Member {
    unique_id: i64,
    collider: Option<ActorCollider>,
}

impl PartialEq for Member {
    fn eq(&self, other: &Self) -> bool {
        self.unique_id == other.unique_id
            && self.collider.map(ActorCollider::bits) == other.collider.map(ActorCollider::bits)
    }
}

#[derive(Debug)]
struct Snapshot {
    mover: u64,
    /// Actors the mover never collides with, in the order they were supplied.
    skipped: Vec<i64>,
    colliders: Arc<[ActorCollider]>,
}

/// Solid membership and bounds; only the latest filtered snapshot is retained here.
#[derive(Debug, Default)]
pub(super) struct ActorColliders {
    members: BTreeMap<u64, Member>,
    snapshot: Mutex<Option<Snapshot>>,
    #[cfg(test)]
    snapshot_visits: std::sync::atomic::AtomicUsize,
}

impl ActorColliders {
    /// Refreshes one actor after its pose, collision metadata or constructor changes.
    pub(super) fn update(&mut self, actor: &ActorSnapshot) {
        // A falling block holds up players whatever its flags say.
        let falling = actor.entity_fact.native_class == NativeEntityClass::FallingBlock;
        let member = (actor.is_collidable() || actor.is_stackable() || falling).then(|| Member {
            unique_id: actor.unique_id,
            collider: ActorCollider::of(actor),
        });
        let previous = self.members.get(&actor.runtime_id).copied();
        if previous == member {
            return;
        }
        match member {
            Some(member) => {
                self.members.insert(actor.runtime_id, member);
            }
            None => {
                self.members.remove(&actor.runtime_id);
            }
        }
        self.invalidate(actor.runtime_id, previous, member);
    }

    /// Ends one solid actor lifetime without changing snapshots held by readers.
    pub(super) fn remove(&mut self, runtime: u64) {
        if let Some(previous) = self.members.remove(&runtime) {
            self.invalidate(runtime, Some(previous), None);
        }
    }

    /// Discards the current snapshot only if this member changes its filtered bounds.
    fn invalidate(&mut self, runtime: u64, previous: Option<Member>, next: Option<Member>) {
        let cached = self.snapshot.get_mut().expect("collider snapshot lock");
        if let Some(snapshot) = cached.as_ref() {
            let visible = |member: Option<Member>| {
                member
                    .filter(|member| {
                        runtime != snapshot.mover && !snapshot.skipped.contains(&member.unique_id)
                    })
                    .and_then(|member| member.collider)
                    .map(ActorCollider::bits)
            };
            if visible(previous) != visible(next) {
                *cached = None;
            }
        }
    }

    /// Shares stable runtime-ordered bounds, refreshing the mover and the `skipped` actors it
    /// never collides with on demand. Supplying the same actors in another order only rebuilds.
    pub(super) fn snapshot(
        &self,
        mover: u64,
        skipped: impl Iterator<Item = i64> + Clone,
    ) -> Arc<[ActorCollider]> {
        let mut cached = self.snapshot.lock().expect("collider snapshot lock");
        if let Some(snapshot) = cached.as_ref()
            && snapshot.mover == mover
            && snapshot.skipped.iter().copied().eq(skipped.clone())
        {
            return Arc::clone(&snapshot.colliders);
        }
        let skipped: Vec<i64> = skipped.collect();
        let colliders = self
            .members
            .iter()
            .inspect(|_| {
                #[cfg(test)]
                self.snapshot_visits
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            })
            .filter(|(runtime, member)| **runtime != mover && !skipped.contains(&member.unique_id))
            .filter_map(|(_, member)| member.collider)
            .collect();
        *cached = Some(Snapshot {
            mover,
            skipped,
            colliders,
        });
        Arc::clone(
            &cached
                .as_ref()
                .expect("installed collider snapshot")
                .colliders,
        )
    }

    /// Reports candidate membership independently of whether its size metadata is valid.
    #[cfg(test)]
    pub(super) fn contains(&self, runtime: &u64) -> bool {
        self.members.contains_key(runtime)
    }
}

#[cfg(test)]
mod tests;
