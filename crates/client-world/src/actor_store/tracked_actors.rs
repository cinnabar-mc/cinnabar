//! Live actors, stamping an actor's presentation revision whenever it may change.
use super::{ActorSnapshot, HashMap};

/// Actors by runtime id. Reads go through `Deref`; every mutable access gives the actor a new
/// presentation revision, so a reader holding an older revision knows the actor may differ.
/// Setters that run every frame use [`Self::update`] and stamp only real changes.
pub(super) struct TrackedActors {
    actors: HashMap<u64, ActorSnapshot>,
    revisions: HashMap<u64, u64>,
    /// A whole-store mutation supersedes every older per-actor stamp in one write.
    bulk_revision: u64,
    /// Process-unique aggregate revision stamped on every mutation to `actors`.
    store_revision: u64,
}

impl Default for TrackedActors {
    fn default() -> Self {
        Self {
            actors: HashMap::default(),
            revisions: HashMap::default(),
            bulk_revision: 0,
            store_revision: next_revision(),
        }
    }
}

/// A process-wide stamp for when the camera frame samples read last changed. Debug output omits
/// its value, so equal stores print alike.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct ViewStamp(pub(super) u64);

impl std::fmt::Debug for ViewStamp {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ViewStamp")
    }
}

/// A revision no actor or view in any store has held before, so revisions from different
/// stores never compare equal.
pub(super) fn next_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Revisions identify when an actor last changed, not what it holds, so debug output omits them.
impl std::fmt::Debug for TrackedActors {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.actors.fmt(formatter)
    }
}

impl std::ops::Deref for TrackedActors {
    type Target = HashMap<u64, ActorSnapshot>;

    fn deref(&self) -> &Self::Target {
        &self.actors
    }
}

impl actor_animation::AnimatedActors for TrackedActors {
    fn animated_actor(&self, runtime_id: u64) -> Option<&dyn actor_animation::AnimatedActor> {
        self.actors.animated_actor(runtime_id)
    }

    fn snapshot_revision(&self, runtime_id: u64) -> Option<u64> {
        self.revision(runtime_id)
    }
}

impl TrackedActors {
    /// Process-unique aggregate revision; equal values guarantee no actor was added, removed,
    /// reordered, or mutated in this store since the previous observation.
    pub(super) fn store_revision(&self) -> u64 {
        self.store_revision
    }

    /// The actor's current presentation revision: equal values mean the snapshot is unchanged.
    pub(super) fn revision(&self, runtime_id: u64) -> Option<u64> {
        self.revisions
            .get(&runtime_id)
            .map(|&stamp| stamp.max(self.bulk_revision))
    }

    /// Borrows one actor for mutation, assuming it changes.
    pub(super) fn get_mut(&mut self, runtime_id: &u64) -> Option<&mut ActorSnapshot> {
        let actor = self.actors.get_mut(runtime_id)?;
        let revision = next_revision();
        self.revisions.insert(*runtime_id, revision);
        self.store_revision = revision;
        Some(actor)
    }

    /// Runs `update`, stamping the actor only when it reports a change. `update` must not
    /// change any snapshot field when it returns `false`.
    pub(super) fn update<R>(
        &mut self,
        runtime_id: u64,
        update: impl FnOnce(&mut ActorSnapshot) -> (bool, R),
    ) -> Option<R> {
        let actor = self.actors.get_mut(&runtime_id)?;
        let (changed, result) = update(actor);
        if changed {
            let revision = next_revision();
            self.revisions.insert(runtime_id, revision);
            self.store_revision = revision;
        }
        Some(result)
    }

    /// Stamp only actors selected for a type-specific update.
    pub(super) fn matching_mut(
        &mut self,
        matches: impl Fn(&ActorSnapshot) -> bool,
    ) -> impl Iterator<Item = &mut ActorSnapshot> {
        let revisions = &mut self.revisions;
        let store_revision = &mut self.store_revision;
        self.actors.iter_mut().filter_map(move |(id, actor)| {
            if !matches(actor) {
                return None;
            }
            let revision = next_revision();
            revisions.insert(*id, revision);
            *store_revision = revision;
            Some(actor)
        })
    }

    /// Borrows every actor for mutation, assuming each changes.
    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut ActorSnapshot> {
        self.iter_mut().map(|(_, actor)| actor)
    }

    /// Borrows every actor for mutation, assuming each changes.
    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = (&u64, &mut ActorSnapshot)> {
        let revision = next_revision();
        self.bulk_revision = revision;
        self.store_revision = revision;
        self.actors.iter_mut()
    }

    pub(super) fn insert(
        &mut self,
        runtime_id: u64,
        actor: ActorSnapshot,
    ) -> Option<ActorSnapshot> {
        let revision = next_revision();
        self.revisions.insert(runtime_id, revision);
        self.store_revision = revision;
        self.actors.insert(runtime_id, actor)
    }

    pub(super) fn remove(&mut self, runtime_id: &u64) -> Option<ActorSnapshot> {
        self.revisions.remove(runtime_id);
        let removed = self.actors.remove(runtime_id);
        if removed.is_some() {
            self.store_revision = next_revision();
        }
        removed
    }

    pub(super) fn clear(&mut self) {
        self.revisions.clear();
        self.actors.clear();
        self.store_revision = next_revision();
    }
}
