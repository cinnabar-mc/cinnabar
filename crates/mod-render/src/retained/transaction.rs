//! Invocation deltas borrow one committed owner; they never fork allocation or retirement state.

use super::*;
use std::{
    collections::BTreeSet,
    sync::{Mutex, Weak},
};

/// The single owner of token allocation and resources awaiting renderer release.
pub(super) struct Owner {
    pub id: u64,
    pub generation: u64,
    pub next_slot: u64,
    /// The allocation address stays unique while the queue holds its Arc.
    pub retired: BTreeMap<usize, (Handle, Arc<Geometry>)>,
    pub retired_storage: validation::Storage,
    pub mesh_revision: Arc<std::sync::atomic::AtomicU64>,
    pub retired_materials: Vec<Arc<crate::material::Material>>,
    pub observing: Weak<Mutex<Observations>>,
}

impl Owner {
    /// A suspended callback can still refer to a generation already in the queue.
    fn retire(&mut self, id: Handle, geometry: &Arc<Geometry>) {
        let address = Arc::as_ptr(geometry).addr();
        if let std::collections::btree_map::Entry::Vacant(entry) = self.retired.entry(address) {
            self.retired_storage.adjust(geometry, true);
            entry.insert((id, Arc::clone(geometry)));
        }
    }
}

/// Only references visible to the in-flight invocation need confirmed-removal history.
#[derive(Default)]
pub(super) struct Observations {
    pub keys: BTreeSet<EntityKey>,
    pub removed: BTreeSet<EntityKey>,
}

/// Touched keys until publication, then only changes relative to the frozen snapshot.
#[derive(Default)]
pub(super) struct Changes {
    pub geometry: BTreeSet<Handle>,
    pub materials: BTreeSet<Handle>,
    pub instances: BTreeSet<Handle>,
    pub entities: BTreeSet<Handle>,
    pub clips: BTreeSet<Handle>,
    pub groups: BTreeSet<String>,
}

/// Elides edits reverted within the callback without visiting untouched entries.
fn difference<K: Ord, V>(
    keys: &mut BTreeSet<K>,
    base: &BTreeMap<K, V>,
    next: &BTreeMap<K, V>,
    same: impl Fn(&V, &V) -> bool,
) {
    keys.retain(|key| match (base.get(key), next.get(key)) {
        (Some(base), Some(next)) => !same(base, next),
        (base, next) => base.is_some() != next.is_some(),
    });
}

/// Moves only the guest's writes when the native owner advanced during a callback.
fn apply<K: Ord + Clone, V>(
    keys: &BTreeSet<K>,
    next: &mut BTreeMap<K, V>,
    target: &mut BTreeMap<K, V>,
) {
    for key in keys {
        if let Some(value) = next.remove(key) {
            target.insert(key.clone(), value);
        } else {
            target.remove(key);
        }
    }
}

impl Changes {
    /// Immutable resources compare by allocation, never by mesh or shader content.
    fn finish(&mut self, base: &Resources, next: &Resources) {
        let Resources {
            #[cfg(test)]
                comparison: _,
            connection: _,
            dimension: _,
            geometry,
            materials,
            instances,
            entities,
            clips,
            groups,
            geometry_revision: _,
            material_revision: _,
            instance_revision: _,
        } = next;
        difference(&mut self.geometry, &base.geometry, geometry, Arc::ptr_eq);
        difference(&mut self.materials, &base.materials, materials, Arc::ptr_eq);
        difference(
            &mut self.instances,
            &base.instances,
            instances,
            PartialEq::eq,
        );
        difference(&mut self.entities, &base.entities, entities, PartialEq::eq);
        difference(&mut self.clips, &base.clips, clips, PartialEq::eq);
        difference(&mut self.groups, &base.groups, groups, PartialEq::eq);
    }

    /// Each changed resource family advances once per callback.
    fn advance(&self, target: &mut Resources) {
        target.geometry_revision += u64::from(!self.geometry.is_empty());
        target.material_revision += u64::from(!self.materials.is_empty());
        target.instance_revision += u64::from(
            !self.instances.is_empty()
                || !self.entities.is_empty()
                || !self.clips.is_empty()
                || !self.groups.is_empty(),
        );
    }

    /// Preserves native changes that were absent from the frozen read snapshot.
    fn merge(&self, mut next: Resources, target: &mut Resources) {
        apply(&self.geometry, &mut next.geometry, &mut target.geometry);
        apply(&self.materials, &mut next.materials, &mut target.materials);
        apply(&self.instances, &mut next.instances, &mut target.instances);
        apply(&self.entities, &mut next.entities, &mut target.entities);
        apply(&self.clips, &mut next.clips, &mut target.clips);
        apply(&self.groups, &mut next.groups, &mut target.groups);
    }
}

impl Store {
    /// Borrows staged data for validation and status reads.
    pub(super) fn current(&self) -> &Resources {
        self.staged
            .as_ref()
            .map_or(self.committed.as_ref(), |stage| &stage.resources)
    }

    /// Returns the working snapshot and its net writes, expiring one-frame groups even on idle callbacks.
    pub(super) fn finish(&mut self) -> Option<(Resources, Changes)> {
        let mut stage = match self.staged.take() {
            Some(stage) => *stage,
            None if self.committed.groups.is_empty() => return None,
            None => Staged::new(&self.committed),
        };
        stage.touched.finish(&self.committed, &stage.resources);
        stage.touched.advance(&mut stage.resources);
        Some((stage.resources, stage.touched))
    }

    /// Freezes reads while sharing the single allocation and retirement owner by reference.
    pub fn transaction(&self) -> Self {
        self.reclaim();
        let observations = Arc::new(Mutex::new(Observations {
            keys: self
                .entity_candidates
                .iter()
                .chain(self.committed.entities.values())
                .copied()
                .collect(),
            removed: BTreeSet::new(),
        }));
        self.owner.lock().expect("drawing owner").observing = Arc::downgrade(&observations);
        Self {
            owner: Arc::clone(&self.owner),
            committed: Arc::clone(&self.committed),
            staged: None,
            mutation_bytes: 0,
            block_mutation_bytes: 0,
            material_compiles: 0,
            entity_candidates: self.entity_candidates.clone(),
            instance_limit: self.instance_limit,
            observations: Some(observations),
        }
    }

    /// Applies a completed invocation's writes to current committed resources, never its owners.
    pub fn accept(&mut self, mut transaction: Self) {
        assert!(Arc::ptr_eq(&self.owner, &transaction.owner));
        let Some((next, changes)) = transaction.finish() else {
            drop(transaction);
            self.reclaim();
            return;
        };
        let mut reconcile = !Arc::ptr_eq(&self.committed, &transaction.committed);
        let mut resources = if !reconcile {
            next
        } else {
            let mut resources = (*self.committed).clone();
            changes.merge(next, &mut resources);
            changes.advance(&mut resources);
            resources
        };
        if let Some(observations) = &transaction.observations {
            let observations = observations.lock().expect("drawing observations");
            if !observations.removed.is_empty() {
                resources
                    .entities
                    .retain(|_, key| !observations.removed.contains(key));
                reconcile = true;
            }
        }
        if reconcile {
            reconcile_anchors(&mut resources);
        }
        // Release frozen reads before checking retirement reference counts.
        drop(transaction);
        if let Some(local) = self.staged.take() {
            let mut local = *local;
            local.touched.finish(&self.committed, &local.resources);
            let mut rebased = resources.clone();
            local.touched.merge(local.resources, &mut rebased);
            self.staged = Some(Box::new(Staged::from_snapshot(
                &resources,
                rebased,
                local.touched,
            )));
        }
        self.install(resources, &changes);
    }

    /// Releases renderer-retired allocations once only this committed owner retains them.
    pub fn reclaim(&self) {
        let mut owner = self.owner.lock().expect("drawing owner");
        let Owner {
            retired,
            retired_storage,
            ..
        } = &mut *owner;
        retired.retain(|_, (_, resource)| {
            let held = Arc::strong_count(resource) > 1;
            if !held {
                retired_storage.adjust(resource, false);
            }
            held
        });
        owner
            .retired_materials
            .retain(|resource| Arc::strong_count(resource) > 1);
    }

    /// Keeps immutable allocations removed or replaced by a successful publication alive.
    pub(super) fn install(&mut self, resources: Resources, changes: &Changes) {
        if resources.revision() == self.committed.revision() {
            self.reclaim();
            return;
        }
        {
            let mut owner = self.owner.lock().expect("drawing owner");
            for id in &changes.geometry {
                if let Some(geometry) = self.committed.geometry.get(id)
                    && resources
                        .geometry
                        .get(id)
                        .is_none_or(|new| !Arc::ptr_eq(new, geometry))
                {
                    owner.retire(*id, geometry);
                }
            }
            for id in &changes.materials {
                if let Some(material) = self.committed.materials.get(id)
                    && resources
                        .materials
                        .get(id)
                        .is_none_or(|new| !Arc::ptr_eq(new, material))
                    && !owner
                        .retired_materials
                        .iter()
                        .any(|old| Arc::ptr_eq(old, material))
                {
                    owner.retired_materials.push(Arc::clone(material));
                }
            }
        }
        self.committed = Arc::new(resources);
        self.reclaim();
    }
}

/// Removes drawings and clips only when their actual entity reference has been removed.
fn reconcile_anchors(resources: &mut Resources) {
    clips::reconcile(resources);
    resources.instances.retain(|_, instance| {
        !matches!(instance.anchor, Anchor::Entity(anchor) if !resources.entities.contains_key(&anchor.entity))
    });
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Makes resource content comparisons fail only in publication regression fixtures.
    #[derive(Clone, Debug, Default)]
    pub(crate) struct ContentComparison(pub bool);

    impl PartialEq for ContentComparison {
        /// Rejects any whole-resource comparison while a fixture is armed.
        fn eq(&self, other: &Self) -> bool {
            assert!(
                !self.0 && !other.0,
                "publication compared resource contents"
            );
            true
        }
    }

    /// Content equality that must never run while building a delta.
    struct Untouchable;
    impl PartialEq for Untouchable {
        fn eq(&self, _: &Self) -> bool {
            panic!("delta compared resource contents")
        }
    }

    #[test]
    fn shared_allocations_are_unchanged_without_comparing_contents() {
        let shared = Arc::new(Untouchable);
        let replaced = Arc::new(Untouchable);
        let base = BTreeMap::from([(1, Arc::clone(&shared)), (2, Arc::clone(&shared))]);
        let next = BTreeMap::from([(1, Arc::clone(&shared)), (2, replaced), (3, shared)]);
        let mut changes = BTreeSet::from([1, 2, 3, 4]);
        difference(&mut changes, &base, &next, Arc::ptr_eq);
        assert_eq!(changes, BTreeSet::from([2, 3]));
    }

    #[test]
    fn unchanged_publication_never_compares_resource_contents() {
        let mut native = Store::default();
        let actor = EntityKey {
            session: 1,
            dimension: 0,
            runtime_id: 7,
            spawn_revision: 1,
        };
        native.bind_session(actor.session, actor.dimension);
        native.reconcile_entities(vec![actor], &[]).unwrap();
        native.observe_entities().unwrap();
        let geometry = native.create_geometry(super::super::tests::mesh()).unwrap();
        native
            .create_material(crate::material::BUILTIN, DrawingPermissions::ALL)
            .unwrap();
        native.commit();
        Arc::make_mut(&mut native.committed).comparison.0 = true;
        let committed = Arc::clone(native.snapshot());
        native.accept(native.transaction());
        assert!(Arc::ptr_eq(&committed, native.snapshot()));
        native
            .reconcile_entities(
                Vec::new(),
                &[EntityKey {
                    runtime_id: 8,
                    ..actor
                }],
            )
            .unwrap();
        assert!(Arc::ptr_eq(&committed, native.snapshot()));
        native.reconcile_entities(Vec::new(), &[actor]).unwrap();
        assert!(native.snapshot().entities.is_empty());
        assert!(Arc::ptr_eq(
            &committed.geometry[&geometry],
            &native.snapshot().geometry[&geometry]
        ));
    }
}
