//! Immutable skin models shared across actors with identical admitted appearance sources.
use hashbrown::HashMap;
use std::{
    collections::VecDeque,
    hash::{BuildHasher, Hash, Hasher},
    sync::{Arc, Mutex, PoisonError},
};

use assets::{RuntimeEntityAssets, SkinGeometry, parse_skin_geometry};
use render_api::SkinGeometrySource;

use super::{
    super::{BoneTransform, RuntimeBone, compose_pose, skeleton, skin_layers},
    clips::SkinAliases,
};

/// A source's model, whether the source was rejected, and the animations it replaces.
pub(crate) type Outcome = (Option<Arc<PreparedSkin>>, bool, SkinAliases);

#[derive(Debug)]
pub(crate) struct PreparedSkin {
    pub(crate) geometry: Arc<SkinGeometry>,
    pub(crate) mesh: Option<render_model::ActorRigGeometry>,
    pub(crate) bones: Vec<RuntimeBone>,
    pub(crate) composition: Option<super::super::pose::Composition>,
    pub(crate) names: Vec<Box<str>>,
    pub(crate) attachments: Arc<render_model::ActorAttachmentBindings>,
    pub(crate) layers: Vec<skin_layers::SkinLayerSkeleton>,
    pub(crate) rest: Option<Arc<[BoneTransform]>>,
}

impl PreparedSkin {
    /// Counts retained immutable vertex and polygon allocations against the existing actor
    /// catalog ceiling. Polygons count even when their mesh is too large to tessellate.
    pub(crate) fn mesh_bytes(&self) -> usize {
        self.mesh
            .as_ref()
            .map_or(0, |mesh| std::mem::size_of_val(mesh.vertices.as_ref()))
            + self.geometry.poly_mesh_bytes()
            + self
                .layers
                .iter()
                .map(skin_layers::SkinLayerSkeleton::retained_bytes)
                .sum::<usize>()
    }
}

#[derive(Clone, Debug)]
struct SourceKey {
    source: Arc<SkinGeometrySource>,
    hash: u64,
}

impl PartialEq for SourceKey {
    /// The hash narrows lookup; exact source equality keeps collisions from exchanging appearances.
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.source == other.source
    }
}
impl Eq for SourceKey {}

impl Hash for SourceKey {
    /// Hashes admitted bytes once per changed source, then reuses that hash during cache operations.
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

/// Session-local immutable preparation; each actor retains its own driver map and pose history.
#[derive(Debug, Default)]
pub(crate) struct SkinPreparationCache {
    entries: HashMap<SourceKey, Outcome>,
    order: VecDeque<SourceKey>,
    source_bytes: usize,
    mesh_bytes: usize,
}

impl SkinPreparationCache {
    /// Empty owners need no asynchronous retirement task.
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Shares preparation across overlapping batches; hashing and model construction run unlocked.
    pub(super) fn prepare_shared(
        cache: &Mutex<Self>,
        source: &Arc<SkinGeometrySource>,
        assets: &RuntimeEntityAssets,
    ) -> Outcome {
        let lock = || cache.lock().unwrap_or_else(PoisonError::into_inner);
        let hasher = lock().entries.hasher().clone();
        let mut hash = hasher.build_hasher();
        source.resource_patch.hash(&mut hash);
        source.geometry_data.hash(&mut hash);
        source.animations.len().hash(&mut hash);
        for image in source.animations.iter() {
            (
                image.kind.slot(),
                image.width,
                image.height,
                image.frames,
                image.blinking,
            )
                .hash(&mut hash);
            image.rgba8.hash(&mut hash);
        }
        let key = SourceKey {
            source: Arc::clone(source),
            hash: hash.finish(),
        };
        if let Some(prepared) = lock().entries.get(&key) {
            return prepared.clone();
        }
        let prepared = prepare(source, assets);
        lock().insert(key, prepared)
    }

    /// Shares successful and rejected preparation without retaining more source bytes than actor admission.
    fn insert(&mut self, key: SourceKey, prepared: Outcome) -> Outcome {
        // An overlapping batch may have prepared equal content first; keep sharing its result.
        if let Some(existing) = self.entries.get(&key) {
            return existing.clone();
        }
        let bytes = key.source.byte_len();
        let mesh_bytes = prepared
            .0
            .as_ref()
            .map_or(0, |prepared| prepared.mesh_bytes());
        if bytes > protocol::MAX_PLAYER_LIST_SKIN_BYTES
            || mesh_bytes > render_model::MAX_ACTOR_CATALOG_VERTEX_BYTES
        {
            return prepared;
        }
        while self.entries.len() >= super::super::MAX_ANIMATED_ACTORS
            || self.source_bytes + bytes > protocol::MAX_PLAYER_LIST_SKIN_BYTES
            || self.mesh_bytes + mesh_bytes > render_model::MAX_ACTOR_CATALOG_VERTEX_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.source_bytes -= oldest.source.byte_len();
            if let Some((Some(prepared), ..)) = self.entries.remove(&oldest) {
                self.mesh_bytes -= prepared.mesh_bytes();
            }
        }
        self.source_bytes += bytes;
        self.mesh_bytes += mesh_bytes;
        self.order.push_back(key.clone());
        self.entries.insert(key, prepared.clone());
        prepared
    }
}

/// Sources without model data or animated layers resolve only against the vanilla catalog.
pub(super) fn uses_catalog_model(source: &SkinGeometrySource) -> bool {
    source.animations.is_empty() && matches!(source.geometry_data.trim(), "" | "null")
}

/// Reads everything a source's skin changes about its wearer.
fn prepare(source: &SkinGeometrySource, assets: &RuntimeEntityAssets) -> Outcome {
    let (model, rejected) = prepare_model(source, assets);
    let aliases = assets::skin_animations(&source.resource_patch);
    (model, rejected, aliases.into())
}

/// Resolves a source against the store's immutable vanilla catalog and composes its rest pose once.
fn prepare_model(
    source: &SkinGeometrySource,
    assets: &RuntimeEntityAssets,
) -> (Option<Arc<PreparedSkin>>, bool) {
    #[cfg(any(test, feature = "test-support"))]
    PREPARED_ON_THREAD.with(|count| count.set(count.get() + 1));
    let parsed =
        parse_skin_geometry(&source.resource_patch, &source.geometry_data).map(|geometry| {
            geometry.or_else(|| {
                let name = assets::skin_geometry_name(&source.resource_patch)?;
                let geometry = assets
                    .geometries()
                    .iter()
                    .find(|geometry| geometry.identifier.eq_ignore_ascii_case(&name))?;
                SkinGeometry::from_catalog(geometry)
            })
        });
    match parsed {
        Ok(Some(geometry)) => {
            let Some((bones, names)) = skeleton(&geometry.bones) else {
                return (None, true);
            };
            let rest = compose_pose(&bones, &[]).map(Arc::from);
            let geometry = Arc::new(geometry);
            (
                Some(Arc::new(PreparedSkin {
                    mesh: render_model::skin_geometry(&geometry, render_model::DIAGNOSTIC_RIG_ID)
                        .ok(),
                    geometry: Arc::clone(&geometry),
                    composition: super::super::pose::Composition::new(&bones),
                    bones,
                    layers: skin_layers::parse(source, &geometry, &names),
                    attachments: Arc::new(render_model::ActorAttachmentBindings::new(
                        assets, &names,
                    )),
                    names,
                    rest,
                })),
                false,
            )
        }
        Ok(None) => (None, false),
        Err(_) => (None, true),
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Preparations run on the calling thread, so tests can prove the frame thread does none.
    pub(super) static PREPARED_ON_THREAD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
