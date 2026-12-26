//! A callback borrows its published snapshot until the first edit, then owns one working copy.

use super::*;
use transaction::Changes;
use validation::Storage;

/// A proposed map entry. Swapping it with the working copy leaves the undo record.
pub(super) enum Write {
    Geometry(Handle, Option<Arc<Geometry>>),
    Material(Handle, Option<Arc<crate::material::Material>>),
    Instance(Handle, Option<Instance>),
    Entity(Handle, Option<EntityKey>),
    Clip(Handle, Option<Clip>),
    Group(String, Option<Vec<Handle>>),
}

/// Swaps an insertion, replacement or removal with the entry it supersedes.
fn swap<K: Ord + Clone, V>(map: &mut BTreeMap<K, V>, key: &K, value: &mut Option<V>) {
    *value = match value.take() {
        Some(new) => map.insert(key.clone(), new),
        None => map.remove(key),
    };
}

impl Write {
    /// The committed generation stays charged even when the edit retires it.
    fn swap(&mut self, base: &Resources, current: &mut Resources, work: &mut Work) {
        match self {
            Self::Geometry(id, value) => {
                swap(&mut current.geometry, id, value);
                if work.blocks.contains_key(id) {
                    work.refresh_grid(current, *id);
                }
                let committed = base.geometry.get(id);
                for (geometry, add) in [(value.as_ref(), false), (current.geometry.get(id), true)] {
                    if let Some(geometry) = geometry
                        && committed.is_none_or(|old| !Arc::ptr_eq(old, geometry))
                    {
                        work.storage.adjust(geometry, add);
                    }
                }
            }
            Self::Material(id, value) => {
                swap(&mut current.materials, id, value);
                if !base.materials.contains_key(id) {
                    work.materials -= usize::from(value.is_some());
                    work.materials += usize::from(current.materials.contains_key(id));
                }
            }
            Self::Instance(id, value) => {
                swap(&mut current.instances, id, value);
                if let Some(old) = value {
                    work.placement(current, old, false);
                }
                if let Some(new) = current.instances.get(id) {
                    work.placement(current, new, true);
                }
            }
            Self::Entity(id, value) => swap(&mut current.entities, id, value),
            Self::Clip(id, value) => swap(&mut current.clips, id, value),
            Self::Group(name, value) => swap(&mut current.groups, name, value),
        }
    }

    /// Keeps only the key after admission, so later edits can cancel an earlier write.
    fn record(self, touched: &mut Changes) {
        match self {
            Self::Geometry(id, _) => touched.geometry.insert(id),
            Self::Material(id, _) => touched.materials.insert(id),
            Self::Instance(id, _) => touched.instances.insert(id),
            Self::Entity(id, _) => touched.entities.insert(id),
            Self::Clip(id, _) => touched.clips.insert(id),
            Self::Group(name, _) => touched.groups.insert(name),
        };
    }
}

pub(super) struct Staged {
    pub resources: Resources,
    pub touched: Changes,
    pub writes: Vec<Write>,
    work: Work,
}

impl Staged {
    /// Immediate groups expire before admission, even on a callback with no imports.
    pub fn new(base: &Resources) -> Self {
        let mut resources = base.clone();
        let mut touched = Changes::default();
        for (name, handles) in std::mem::take(&mut resources.groups) {
            touched.groups.insert(name);
            for id in handles {
                resources.instances.remove(&id);
                touched.instances.insert(id);
            }
        }
        Self::from_snapshot(base, resources, touched)
    }

    /// Rebuilds costs at the callback boundary, including any local writes over a newer snapshot.
    pub fn from_snapshot(base: &Resources, resources: Resources, touched: Changes) -> Self {
        let mut work = Work {
            materials: base.materials.len(),
            ..Default::default()
        };
        for geometry in base.geometry.values() {
            work.storage.adjust(geometry, true);
        }
        for id in &touched.geometry {
            if let Some(geometry) = resources.geometry.get(id)
                && base
                    .geometry
                    .get(id)
                    .is_none_or(|old| !Arc::ptr_eq(old, geometry))
            {
                work.storage.adjust(geometry, true);
            }
        }
        for id in &touched.materials {
            if !base.materials.contains_key(id) && resources.materials.contains_key(id) {
                work.materials += 1;
            }
        }
        for instance in resources.instances.values() {
            work.placement(&resources, instance, true);
        }
        Self {
            resources,
            touched,
            writes: Vec::new(),
            work,
        }
    }

    /// Only instance references are indexed. Clip chains have a separate bounded depth and count.
    pub fn referenced(&self, handle: Handle) -> bool {
        self.work.references.contains_key(&handle)
    }

    /// Validation reads the last accepted state. A budget refusal undoes only this import.
    pub fn edit(
        &mut self,
        base: &Resources,
        owner: &Mutex<Owner>,
        limit: usize,
        change: impl FnOnce(&mut Self) -> Result<(), DrawError>,
    ) -> Result<(), DrawError> {
        if let Err(error) = change(self) {
            self.writes.clear();
            return Err(error);
        }
        for write in &mut self.writes {
            write.swap(base, &mut self.resources, &mut self.work);
        }
        if let Err(error) = self.work.check(base, &self.resources, owner, limit) {
            for mut write in self.writes.drain(..).rev() {
                write.swap(base, &mut self.resources, &mut self.work);
            }
            return Err(error);
        }
        for write in self.writes.drain(..) {
            write.record(&mut self.touched);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Work {
    storage: Storage,
    materials: usize,
    triangles: usize,
    missing_geometry: usize,
    references: BTreeMap<Handle, usize>,
    blocks: BTreeMap<Handle, u128>,
    block_triangles: u128,
    mesh_revision: u64,
}

/// Removes zero counts so a released handle can be freed immediately.
fn count(map: &mut BTreeMap<Handle, usize>, id: Handle, add: bool) {
    let count = map.entry(id).or_default();
    if add {
        *count += 1;
    } else {
        *count -= 1;
        if *count == 0 {
            map.remove(&id);
        }
    }
}

impl Work {
    /// Tracks static work by placement and asynchronous work by grid multiplicity.
    fn placement(&mut self, resources: &Resources, instance: &Instance, add: bool) {
        count(&mut self.references, instance.geometry, add);
        if let Some(id) = instance.material {
            count(&mut self.references, id, add);
        }
        if let Some(id) = instance.clip {
            count(&mut self.references, id, add);
        }
        if let Anchor::Entity(anchor) = instance.anchor {
            count(&mut self.references, anchor.entity, add);
        }
        let Some(geometry) = resources.geometry.get(&instance.geometry) else {
            // A concurrent removal can leave an older placement without its mesh.
            if add {
                self.missing_geometry += 1;
            } else {
                self.missing_geometry -= 1;
            }
            return;
        };
        if geometry.blocks().is_some() {
            self.refresh_grid(resources, instance.geometry);
        } else if add {
            self.triangles += geometry.triangles();
        } else {
            self.triangles -= geometry.triangles();
        }
    }

    /// A replacement or changed multiplicity affects only this grid's contribution.
    fn refresh_grid(&mut self, resources: &Resources, id: Handle) {
        if let Some(&count) = self.references.get(&id) {
            let triangles = resources.geometry[&id].triangles() as u128 * count as u128;
            let old = self.blocks.insert(id, triangles).unwrap_or_default();
            self.block_triangles = self.block_triangles - old + triangles;
        } else if let Some(old) = self.blocks.remove(&id) {
            self.block_triangles -= old;
        }
    }

    /// Worker completion and renderer release may change during a suspended callback.
    fn check(
        &mut self,
        base: &Resources,
        current: &Resources,
        owner: &Mutex<Owner>,
        limit: usize,
    ) -> Result<(), DrawError> {
        let instances = current.instances.len();
        if instances > limit {
            return Err(error(ErrorCode::BudgetExceeded, "instances"));
        }
        let triangles = if self.missing_geometry == 0 {
            self.triangles
                .saturating_add(current.clip_work(|_| true).unwrap_or(usize::MAX))
        } else {
            usize::MAX
        };
        let owner = owner.lock().expect("drawing owner");
        let revision = owner
            .mesh_revision
            .load(std::sync::atomic::Ordering::Acquire);
        if self.mesh_revision != revision {
            self.mesh_revision = revision;
            self.block_triangles = 0;
            for (id, work) in &mut self.blocks {
                *work = current.geometry[id].triangles() as u128 * self.references[id] as u128;
                self.block_triangles += *work;
            }
        }
        let blocks = usize::try_from(self.block_triangles).unwrap_or(usize::MAX);
        let check = |retired: &Storage| self.storage.check(retired, instances, blocks, triangles);
        // The queue is an upper bound until the renderer releases its last snapshot.
        if let Err(error) = check(&owner.retired_storage) {
            if owner.retired.is_empty() {
                return Err(error);
            }
            let mut retired = Storage::default();
            for (id, geometry) in owner.retired.values() {
                if Arc::strong_count(geometry) > 1
                    && base
                        .geometry
                        .get(id)
                        .is_none_or(|old| !Arc::ptr_eq(old, geometry))
                {
                    retired.adjust(geometry, true);
                }
            }
            check(&retired)?;
        }
        let retired = owner
            .retired_materials
            .iter()
            .filter(|value| {
                Arc::strong_count(value) > 1
                    && !base.materials.values().any(|live| Arc::ptr_eq(live, value))
            })
            .count();
        if self.materials + retired > mod_api::MAX_DRAW_MATERIALS {
            return Err(error(ErrorCode::BudgetExceeded, "materials"));
        }
        Ok(())
    }
}
