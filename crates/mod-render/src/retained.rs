//! Owner-scoped immutable geometry and transactional drawing instances.

use mod_api::drawing::{DrawingHandle as Handle, DrawingPermissions};
use std::{collections::BTreeMap, sync::Arc};

pub mod blocks;
mod clips;
mod entities;
pub use clips::{Clip, ClipStatus};
mod materials;
pub mod mesh;
pub use entities::EntityKey;
mod staging;
#[cfg(test)]
mod tests;
mod transaction;
pub mod transfer;
mod validation;
use staging::{Staged, Write};
use std::sync::Mutex;
use transaction::{Observations, Owner};

/// Linear vertex inputs for shared unlit drawing materials.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Vertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
    pub uv: [f32; 2],
    pub data: [f32; 4],
}

/// Immutable topology; polyline distances are computed by the host on admission.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum GeometrySpec {
    Blocks(blocks::BlockGrid),
    Triangles {
        vertices: Vec<Vertex>,
        indices: Vec<u32>,
    },
    Polyline {
        vertices: Vec<Vertex>,
        closed: bool,
    },
}

/// Validated geometry and its cached facts stay immutable across instances and snapshots.
#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    blocks: Option<Arc<blocks::BlockGeometry>>,
    vertices: Arc<[Vertex]>,
    bounds: [[f32; 3]; 2],
    indices: Arc<[u32]>,
    distances: Arc<[f32]>,
    closed: bool,
    polyline: bool,
    radius: f32,
    bytes: usize,
    expanded_vertices: usize,
    mesh_vertices: usize,
}

impl Geometry {
    /// Returns worker-owned block geometry, when this handle describes a grid.
    pub fn blocks(&self) -> Option<&Arc<blocks::BlockGeometry>> {
        self.blocks.as_ref()
    }
    /// Returns the local position bounds computed during admission.
    pub fn bounds(&self) -> [[f32; 3]; 2] {
        self.bounds
    }

    /// Counts completed triangles, including line joins; pending block meshes contribute zero.
    pub fn triangles(&self) -> usize {
        if let Some(blocks) = self.blocks() {
            return blocks
                .result()
                .and_then(|result| result.as_ref().ok())
                .map_or(0, |mesh| mesh.triangles);
        }
        self.expanded_vertices / 3
    }

    /// Returns the exact expanded GPU vertex count cached during topology admission.
    pub fn mesh_vertices(&self) -> usize {
        self.mesh_vertices
    }

    /// Reports whether line expansion and width handling apply to this geometry.
    pub fn is_polyline(&self) -> bool {
        self.polyline
    }
}

/// An actor reference includes both the drawing owner and the actor's spawn generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EntityAnchor {
    pub entity: Handle,
    pub body_rotation: bool,
}

/// Placement never grants observations of the anchored world or block.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Anchor {
    World { dimension: i32, origin: [f64; 3] },
    Block { dimension: i32, position: [i32; 3] },
    Camera,
    Entity(EntityAnchor),
}

/// Local translation, normalized XYZW rotation and scale, applied after the anchor.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Transform {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}
impl Default for Transform {
    /// Identity placement preserves geometry coordinates.
    fn default() -> Self {
        Self {
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
            scale: [1.; 3],
        }
    }
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum Depth {
    #[default]
    Test,
    Always,
}
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum Blend {
    #[default]
    Premultiplied,
    Additive,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WidthMode {
    #[default]
    World,
    Pixels,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Join {
    #[default]
    Bevel,
    Miter,
    Round,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Cap {
    #[default]
    Butt,
    Round,
}

/// Instances select the shared unlit material or an owner-scoped procedural fragment.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Instance {
    pub geometry: Handle,
    pub material: Option<Handle>,
    pub clip: Option<Handle>,
    pub params: [f32; mod_api::materials::PARAMS],
    pub anchor: Anchor,
    pub transform: Transform,
    pub tint: [f32; 4],
    pub depth: Depth,
    pub blend: Blend,
    pub width: f32,
    pub width_mode: WidthMode,
    pub join: Join,
    pub cap: Cap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ErrorCode {
    Denied,
    Invalid,
    BudgetExceeded,
    StaleHandle,
    Unsupported,
    InUse,
}
/// Stable error categories with a bounded diagnostic identifying the rejected resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawError {
    pub code: ErrorCode,
    pub detail: &'static str,
}

/// A successful callback's immutable snapshot tracks geometry, materials and instances separately.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resources {
    #[cfg(test)]
    comparison: transaction::tests::ContentComparison,
    pub connection: u64,
    pub dimension: i32,
    pub entities: BTreeMap<Handle, EntityKey>,
    pub geometry: BTreeMap<Handle, Arc<Geometry>>,
    pub instances: BTreeMap<Handle, Instance>,
    pub materials: BTreeMap<Handle, Arc<crate::material::Material>>,
    pub clips: BTreeMap<Handle, Clip>,
    groups: BTreeMap<String, Vec<Handle>>,
    pub geometry_revision: u64,
    pub material_revision: u64,
    /// Changes when placements or their entity references change.
    pub instance_revision: u64,
}

impl Resources {
    /// Identifies published changes without reading immutable resource contents.
    pub fn revision(&self) -> (u64, i32, u64, u64, u64) {
        (
            self.connection,
            self.dimension,
            self.geometry_revision,
            self.material_revision,
            self.instance_revision,
        )
    }

    /// Counts synchronous placements and mask chains before any block meshing completes.
    pub fn static_triangle_work(&self) -> usize {
        self.triangle_work(None, false).unwrap_or(usize::MAX)
    }

    /// Counts completed placements and mask chains belonging to the selected allocation owners.
    pub fn triangle_work_for(&self, owners: &[u64]) -> usize {
        self.triangle_work(Some(owners), true).unwrap_or(usize::MAX)
    }

    /// Shares exact placement multiplicity and bounded parent-mask work across admission paths.
    fn triangle_work(&self, owners: Option<&[u64]>, include_blocks: bool) -> Option<usize> {
        let selected = |id: &Handle| owners.is_none_or(|owners| owners.contains(&id.owner));
        let triangles = self
            .instances
            .iter()
            .filter(|(id, _)| selected(id))
            .try_fold(0usize, |sum, (_, instance)| {
                let geometry = self.geometry.get(&instance.geometry)?;
                sum.checked_add(if !include_blocks && geometry.blocks().is_some() {
                    0
                } else {
                    geometry.triangles()
                })
            })?;
        triangles.checked_add(self.clip_work(selected)?)
    }

    /// Charges every clip and its bounded chain of parent masks.
    fn clip_work(&self, selected: impl Fn(&Handle) -> bool) -> Option<usize> {
        let mut triangles = 0usize;
        for (_, clip) in self.clips.iter().filter(|(id, _)| selected(id)) {
            let mut current = Some(clip);
            for _ in 0..mod_api::drawing::MAX_DRAW_CLIP_DEPTH {
                let Some(clip) = current else { break };
                triangles =
                    triangles.checked_add(self.geometry.get(&clip.geometry)?.triangles())?;
                current = match clip.parent {
                    Some(id) => Some(self.clips.get(&id)?),
                    None => None,
                };
            }
        }
        Some(triangles)
    }
}

/// A store owns a single guest incarnation. Tokens are never reused after rollback.
pub struct Store {
    owner: Arc<Mutex<Owner>>,
    committed: Arc<Resources>,
    staged: Option<Box<Staged>>,
    mutation_bytes: usize,
    block_mutation_bytes: usize,
    material_compiles: u32,
    entity_candidates: Vec<EntityKey>,
    instance_limit: usize,
    observations: Option<Arc<Mutex<Observations>>>,
}

impl Default for Store {
    /// Assigns a process-unique owner even to a replacement guest.
    fn default() -> Self {
        Self {
            owner: Arc::new(Mutex::new(Owner {
                id: crate::identity::next_owner(),
                generation: 1,
                next_slot: 0,
                retired: BTreeMap::new(),
                retired_storage: Default::default(),
                mesh_revision: Arc::default(),
                retired_materials: Vec::new(),
                observing: Default::default(),
            })),
            committed: Arc::default(),
            staged: None,
            mutation_bytes: 0,
            block_mutation_bytes: 0,
            material_compiles: 0,
            entity_candidates: Vec::new(),
            instance_limit: mod_api::MAX_DRAW_INSTANCES,
            observations: None,
        }
    }
}

impl Store {
    /// Narrows instance admission to the caller's remaining presentation allowance.
    pub fn limit_instances(&mut self, limit: usize) {
        self.instance_limit = limit.min(mod_api::MAX_DRAW_INSTANCES);
    }

    /// Counts this callback's placements, excluding groups that expire on its next mutation.
    pub fn instance_count(&self) -> usize {
        let resources = self.current();
        let expiring = if self.staged.is_none() {
            resources
                .groups
                .values()
                .flatten()
                .filter(|id| resources.instances.contains_key(*id))
                .count()
        } else {
            0
        };
        resources.instances.len() - expiring
    }

    /// Binds snapshots to the trusted connection before the guest initializes resources.
    pub fn bind_session(&mut self, connection: u64, dimension: i32) {
        self.revoke();
        self.committed = Arc::new(Resources {
            connection,
            dimension,
            ..Default::default()
        });
    }

    /// Returns the last successful callback without copying its resources.
    pub fn snapshot(&self) -> &Arc<Resources> {
        &self.committed
    }

    /// Begins a callback; immediate groups expire only if this callback commits.
    pub fn begin(&mut self) {
        self.reclaim();
        self.staged = None;
        self.mutation_bytes = 0;
        self.block_mutation_bytes = 0;
        self.material_compiles = 0;
    }

    /// Publishes all staged changes together and preserves identity on unchanged callbacks.
    pub fn commit(&mut self) {
        if let Some((resources, changes)) = self.finish() {
            self.install(resources, &changes);
        } else {
            self.reclaim();
        }
    }

    /// Discards mutations without recycling any tokens returned by the failed callback.
    pub fn rollback(&mut self) {
        self.staged = None;
        self.mutation_bytes = 0;
        self.block_mutation_bytes = 0;
    }

    /// Invalidates all resource handles and clears output on trap, reload or session changes.
    pub fn revoke(&mut self) {
        let mut owner = self.owner.lock().expect("drawing owner");
        owner.generation = owner
            .generation
            .checked_add(1)
            .expect("drawing generation exhausted");
        owner.retired.clear();
        owner.retired_storage = Default::default();
        owner.retired_materials.clear();
        owner.observing = Default::default();
        self.observations = None;
        self.committed = Arc::default();
        self.staged = None;
        self.material_compiles = 0;
        self.entity_candidates.clear();
    }

    /// Invalidates guest resources while keeping the current native session and candidates.
    pub fn restart_guest(&mut self) {
        let Self {
            owner: _,
            committed,
            staged: _,
            mutation_bytes: _,
            block_mutation_bytes: _,
            material_compiles: _,
            entity_candidates,
            instance_limit: _,
            observations: _,
        } = self;
        let candidates = std::mem::take(entity_candidates);
        let connection = committed.connection;
        let dimension = committed.dimension;
        self.bind_session(connection, dimension);
        self.entity_candidates = candidates;
    }

    /// Charges copied asset bytes against this callback's shared mutation allowance.
    pub fn charge_bytes(&mut self, bytes: usize) -> Result<(), DrawError> {
        let total = self
            .mutation_bytes
            .checked_add(bytes)
            .ok_or(error(ErrorCode::BudgetExceeded, "mutation bytes"))?;
        if total > mod_api::MAX_DRAW_MUTATION_BYTES {
            return Err(error(ErrorCode::BudgetExceeded, "mutation bytes"));
        }
        self.mutation_bytes = total;
        Ok(())
    }

    /// Validates and retains an immutable mesh, charging live and retiring resources.
    pub fn create_geometry(&mut self, spec: GeometrySpec) -> Result<Handle, DrawError> {
        let geometry = validation::geometry(spec)?;
        let handle = self.token()?;
        if geometry.blocks.is_some() {
            self.edit_blocks(handle, geometry)?;
        } else {
            self.edit(geometry.bytes, |stage| {
                stage
                    .writes
                    .push(Write::Geometry(handle, Some(Arc::new(geometry))));
                Ok(())
            })?;
        }
        Ok(handle)
    }

    /// Creates one independently movable instance after validating references and authority.
    pub fn create(
        &mut self,
        instance: Instance,
        permissions: DrawingPermissions,
    ) -> Result<Handle, DrawError> {
        let handle = self.token()?;
        self.edit(std::mem::size_of::<Instance>(), |stage| {
            validation::instance(&instance, &stage.resources, permissions)?;
            stage.writes.push(Write::Instance(handle, Some(instance)));
            Ok(())
        })?;
        Ok(handle)
    }

    /// Replaces only instance data; the immutable geometry allocation stays shared.
    pub fn update(
        &mut self,
        handle: Handle,
        instance: Instance,
        permissions: DrawingPermissions,
    ) -> Result<(), DrawError> {
        self.check(handle)?;
        // Expire immediate groups once even when all persistent placements are unchanged.
        if self.staged.is_none() && !self.committed.groups.is_empty() {
            self.staged = Some(Box::new(Staged::new(&self.committed)));
        }
        let current = self.current();
        if current.instances.get(&handle) == Some(&instance) {
            return validation::instance(&instance, current, permissions);
        }
        self.edit(std::mem::size_of::<Instance>(), |stage| {
            if !stage.resources.instances.contains_key(&handle) {
                return Err(error(ErrorCode::StaleHandle, "drawing"));
            }
            validation::instance(&instance, &stage.resources, permissions)?;
            stage.writes.push(Write::Instance(handle, Some(instance)));
            Ok(())
        })
    }

    /// Replaces a named callback-only group using the same admission and instance storage.
    pub fn replace_group(
        &mut self,
        name: String,
        instances: Vec<Instance>,
        permissions: DrawingPermissions,
    ) -> Result<(), DrawError> {
        if name.is_empty() || name.len() > mod_api::MAX_DRAW_GROUP_NAME_BYTES {
            return Err(error(ErrorCode::Invalid, "group name"));
        }
        if instances.len() > self.instance_limit {
            return Err(error(ErrorCode::BudgetExceeded, "instances"));
        }
        let handles = (0..instances.len())
            .map(|_| self.token())
            .collect::<Result<Vec<_>, _>>()?;
        self.edit(
            instances.len() * std::mem::size_of::<Instance>() + name.len(),
            |stage| {
                for instance in &instances {
                    validation::instance(instance, &stage.resources, permissions)?;
                }
                if let Some(previous) = stage.resources.groups.get(&name) {
                    for handle in previous {
                        stage.writes.push(Write::Instance(*handle, None));
                    }
                }
                for (handle, instance) in handles.iter().zip(instances) {
                    stage.writes.push(Write::Instance(*handle, Some(instance)));
                }
                stage
                    .writes
                    .push(Write::Group(name, (!handles.is_empty()).then_some(handles)));
                Ok(())
            },
        )
    }

    /// Releases an instance or unused geometry; referenced geometry returns an explicit error.
    pub fn remove(&mut self, handle: Handle) -> Result<(), DrawError> {
        self.check(handle)?;
        self.edit(0, |stage| {
            let resources = &stage.resources;
            let used = stage.referenced(handle);
            let change = if resources.instances.contains_key(&handle) {
                Write::Instance(handle, None)
            } else if resources.entities.contains_key(&handle) {
                if used {
                    return Err(error(ErrorCode::InUse, "entity"));
                }
                if resources.clips.values().any(
                    |clip| matches!(clip.anchor, Anchor::Entity(anchor) if anchor.entity == handle),
                ) {
                    return Err(error(ErrorCode::InUse, "clip entity"));
                }
                Write::Entity(handle, None)
            } else if resources.clips.contains_key(&handle) {
                if used
                    || resources
                        .clips
                        .values()
                        .any(|clip| clip.parent == Some(handle))
                {
                    return Err(error(ErrorCode::InUse, "clip"));
                }
                Write::Clip(handle, None)
            } else if resources.materials.contains_key(&handle) {
                if used {
                    return Err(error(ErrorCode::InUse, "material"));
                }
                Write::Material(handle, None)
            } else if resources.geometry.contains_key(&handle) {
                if resources.clips.values().any(|clip| clip.geometry == handle) {
                    return Err(error(ErrorCode::InUse, "clip geometry"));
                }
                if used {
                    return Err(error(ErrorCode::InUse, "geometry"));
                }
                Write::Geometry(handle, None)
            } else {
                return Err(error(ErrorCode::StaleHandle, "resource"));
            };
            stage.writes.push(change);
            Ok(())
        })
    }

    /// Checks one import against the callback's working snapshot before charging its bytes.
    fn edit(
        &mut self,
        bytes: usize,
        change: impl FnOnce(&mut Staged) -> Result<(), DrawError>,
    ) -> Result<(), DrawError> {
        let total = self
            .mutation_bytes
            .checked_add(bytes)
            .filter(|total| *total <= mod_api::MAX_DRAW_MUTATION_BYTES)
            .ok_or(error(ErrorCode::BudgetExceeded, "mutation bytes"))?;
        let stage = self
            .staged
            .get_or_insert_with(|| Box::new(Staged::new(&self.committed)));
        stage.edit(&self.committed, &self.owner, self.instance_limit, change)?;
        self.mutation_bytes = total;
        Ok(())
    }

    /// Gives block inputs their own allowance without increasing other imports' byte budget.
    fn edit_blocks(&mut self, handle: Handle, mut geometry: Geometry) -> Result<(), DrawError> {
        let bytes = geometry.bytes;
        let total = self
            .block_mutation_bytes
            .checked_add(bytes)
            .filter(|total| *total <= mod_api::drawing::MAX_BLOCK_MUTATION_BYTES)
            .ok_or(error(ErrorCode::BudgetExceeded, "block mutation bytes"))?;
        let block = Arc::get_mut(geometry.blocks.as_mut().expect("grid")).expect("new grid");
        block.mesh_revision = Some(Arc::clone(
            &self.owner.lock().expect("drawing owner").mesh_revision,
        ));
        self.edit(0, |stage| {
            stage
                .writes
                .push(Write::Geometry(handle, Some(Arc::new(geometry))));
            Ok(())
        })?;
        self.block_mutation_bytes = total;
        Ok(())
    }

    /// Allocates a token even if subsequent admission fails, so rollback cannot recycle it.
    fn token(&mut self) -> Result<Handle, DrawError> {
        let mut owner = self.owner.lock().expect("drawing owner");
        owner.next_slot = owner
            .next_slot
            .checked_add(1)
            .ok_or(error(ErrorCode::BudgetExceeded, "handle slots"))?;
        Ok(Handle {
            owner: owner.id,
            generation: owner.generation,
            slot: owner.next_slot,
        })
    }

    /// Rejects cross-owner and previous-incarnation tokens before reading resource tables.
    fn check(&self, handle: Handle) -> Result<(), DrawError> {
        let owner = self.owner.lock().expect("drawing owner");
        if handle.owner != owner.id || handle.generation != owner.generation {
            Err(error(ErrorCode::StaleHandle, "owner or generation"))
        } else {
            Ok(())
        }
    }
}

/// Constructs a bounded typed failure without echoing guest data into diagnostics.
fn error(code: ErrorCode, detail: &'static str) -> DrawError {
    DrawError { code, detail }
}
