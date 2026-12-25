use render_api::PoseGeneration;
use std::{collections::BTreeMap, sync::Arc};

use assets::RuntimeEntityAssets;
use bytemuck::{Pod, Zeroable};
use glam::{Vec3, Vec4};

#[path = "frame/admission.rs"]
mod admission;
#[path = "frame/bone_arena.rs"]
mod bone_arena;
#[path = "frame/eligibility.rs"]
mod eligibility;
use bone_arena::PoseMatrixCache;
#[path = "frame/catalog.rs"]
mod catalog;
#[path = "frame/pack.rs"]
mod pack;
use crate::{
    ActorRigGeometry, ActorRigGeometryError, ActorRigVertex, DIAGNOSTIC_RIG_ID, EntityRigId,
    MAX_PLAYER_SKIN_SLOTS, MAX_RENDER_BONES_PER_ACTOR, RenderBoneTransform, diagnostic_geometry,
    equipment_rig_id, geometry_from_geometry_index, geometry_from_runtime_assets,
    is_pack_equipment_rig_id, is_pack_rig_id, layer_geometries,
};
use catalog::GeometryCatalog;
pub use catalog::{ActorRigVertexSegments, share_identical_vertices};

use super::{ActorArtworkLocation, ActorArtworkPageId, ActorCullView};

pub const ACTOR_BONE_MATRIX_BYTES: usize = 48;
/// One fully dressed player: body, two held items, four armour pieces, a cape, flames, every
/// animated skin layer and every cosmetic slot.
const INSTANCES_PER_PLAYER: usize =
    9 + render_api::MAX_SKIN_ANIMATION_LAYERS + cosmetics::SLOT_COUNT;
/// Every distinct-skin player fully dressed; other actors share the same arena.
pub const MAX_ACTOR_RENDER_INSTANCES: usize = MAX_PLAYER_SKIN_SLOTS * INSTANCES_PER_PLAYER;
/// Shared previous/current pose storage, independent of one model's bone limit.
pub const MAX_ACTOR_BONE_ARENA_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ACTOR_POSE_BONES: usize = MAX_ACTOR_BONE_ARENA_BYTES / (2 * ACTOR_BONE_MATRIX_BYTES);

/// The body layer of an actor; equipment instances of the same actor use layers above it.
pub const ACTOR_LAYER_BODY: u8 = 0;
/// First player skin-animation layer, following the equipment range.
pub const ACTOR_LAYER_SKIN_BASE: u8 = 26;
/// World flames follow every supported animated skin layer.
pub const ACTOR_LAYER_FLAME: u8 =
    ACTOR_LAYER_SKIN_BASE + render_api::MAX_SKIN_ANIMATION_LAYERS as u8;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ActorRenderIdentity {
    pub session_id: u64,
    pub dimension: i32,
    pub runtime_id: u64,
    /// Render lifetime allocated independently of authority arrival revisions.
    pub spawn_revision: std::num::NonZeroU64,
    pub ingress_sequence: u64,
    pub source_tick: Option<u64>,
    pub movement_revision: u64,
    pub pose_generation: PoseGeneration,
    /// `ACTOR_LAYER_BODY` for the body; equipment layers share the body's other fields.
    pub layer: u8,
}

impl ActorRenderIdentity {
    #[must_use]
    pub const fn is_exact(self) -> bool {
        self.session_id != 0
            && self.runtime_id != 0
            && self.ingress_sequence != 0
            && self.pose_generation.get() != 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActorRigRenderInput {
    pub identity: ActorRenderIdentity,
    pub rig: EntityRigId,
    pub previous_bones: Arc<[RenderBoneTransform]>,
    pub current_bones: Arc<[RenderBoneTransform]>,
    pub completed_tick: u64,
    pub reset_generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActorRigRoute {
    Compiled,
    StaticFallback,
    Diagnostic,
    NoDraw,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActorRigSubmission {
    pub material: ActorMaterial,
    /// Model-space visibility box shared with animation and cave admission.
    pub culling_bounds: assets::SkinGeometryBounds,
    pub input: ActorRigRenderInput,
    pub world_from_actor: [[f32; 4]; 3],
    pub texture_layer: u32,
    pub route: ActorRigRoute,
    /// Packed `0xAABBGGRR` tint; authored blended materials multiply RGBA, while other
    /// materials retain their dye contract. `0` leaves the texture untouched.
    pub tint: u32,
    /// Packed RGBA8 overlay blended over the lit skin (see [`pack_overlay_rgba8`]); 0 disables it.
    pub overlay_rgba8: u32,
    /// Render-controller `uv_anim` `[offset u, offset v, scale u, scale v]`.
    pub uv_anim: [f32; 4],
    /// World light or white illumination with face shading; 0 draws without shading.
    pub light: u32,
}

impl ActorRigSubmission {
    /// The largest model axis scale used to grow this submission's culling box.
    #[must_use]
    pub fn culling_scale(&self) -> f32 {
        (0..3)
            .map(|axis| {
                Vec3::new(
                    self.world_from_actor[0][axis],
                    self.world_from_actor[1][axis],
                    self.world_from_actor[2][axis],
                )
                .length()
            })
            .fold(1.0_f32, f32::max)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorMaterial {
    /// Alpha weights leather dye independently of the page's other materials. Authored
    /// `USE_COLOR_MASK` states mask through their own state bit, outside worn leather rules.
    pub color_mask: bool,
    /// Animated glint factors. Item glint overlays preserve the base material's coverage.
    pub glint: super::ActorGlint,
    pub kind: assets::EntityRenderMaterial,
    /// Shading features of the authored material; `None` when the layer names none.
    pub state: Option<assets::EntityRenderMaterialState>,
    /// Raster state of the authored material; `None` draws as a layer without one.
    pub render_state: Option<render_api::render_state::RenderState>,
    /// Suppresses overlays without changing whether raster state was authored.
    pub suppress_overlay: bool,
    /// Alpha-test multiplier remains a float because authored dissolve values exceed one.
    pub dissolve_multiplier: f32,
    /// RGB illumination multiplier; applies to lit and unlit draws without clamping.
    pub light_color_multiplier: f32,
    /// Cinnabar material masks on the draw's artwork page.
    pub masks: super::ActorMaterialMasks,
}

impl ActorMaterial {
    /// Whether color overlays may affect this material's fragment color and vertex lighting.
    /// Dissolve alpha belongs only to its coverage parameter; authored suppression also wins.
    #[must_use]
    pub fn allows_overlay(self) -> bool {
        if self.suppress_overlay {
            return false;
        }
        match self.kind {
            assets::EntityRenderMaterial::Default
            | assets::EntityRenderMaterial::Dragon
            | assets::EntityRenderMaterial::Glint => {
                self.state.is_none_or(|state| !state.disable_overlay)
            }
            assets::EntityRenderMaterial::DissolveDepth
            | assets::EntityRenderMaterial::DissolveColor => false,
        }
    }
}

impl Default for ActorMaterial {
    fn default() -> Self {
        Self {
            color_mask: false,
            glint: Default::default(),
            kind: Default::default(),
            state: None,
            render_state: None,
            suppress_overlay: false,
            dissolve_multiplier: 1.0,
            light_color_multiplier: 1.0,
            masks: super::ActorMaterialMasks::NONE,
        }
    }
}

/// Packs independent block/sky nibbles and the lit-material bit; time belongs to the shared table.
#[must_use]
pub fn pack_actor_light(block: u8, sky: u8) -> u32 {
    render_api::ACTOR_LIGHT_WORLD | (u32::from(sky.min(15)) << 4) | u32::from(block.min(15))
}

/// Keeps directional face shading while a controller ignores environment lighting.
#[must_use]
pub fn pack_actor_light_without_lightmap() -> u32 {
    render_api::ACTOR_LIGHT_DIRECTIONAL
}

/// The `uv_anim` of a draw without one.
pub const IDENTITY_UV_ANIM: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

fn sanitized_uv_anim(uv_anim: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|axis| {
        if uv_anim[axis].is_finite() {
            uv_anim[axis]
        } else {
            IDENTITY_UV_ANIM[axis]
        }
    })
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ActorGpuInstance {
    pub world_from_actor: [[f32; 4]; 3],
    pub previous_bone_base: u32,
    pub current_bone_base: u32,
    pub geometry_id: u32,
    pub texture_layer: u32,
    pub partial_tick: f32,
    pub reset_generation: u32,
    pub tint: u32,
    pub overlay_rgba8: u32,
    pub uv_anim: [f32; 4],
    pub light: u32,
    /// Two more samplers of a native multitexture material; MAX names no additional sampler.
    pub multitexture_layers: [u32; 2],
    pub material: u32,
    pub dissolve_multiplier: f32,
    pub light_color_multiplier: f32,
    pub glint: [f32; 6],
    /// Index into [`ActorRigRenderFrame::rasters`].
    pub raster: u32,
    /// Glow and emissive mask layers on the instance's page; MAX names no mask.
    pub mask_layers: [u32; 2],
    pub mask_strength: f32,
}

impl Default for ActorGpuInstance {
    fn default() -> Self {
        Self {
            light_color_multiplier: 1.0,
            mask_layers: [u32::MAX; 2],
            ..Self::zeroed()
        }
    }
}

pub const ACTOR_GPU_INSTANCE_WORDS: usize = std::mem::size_of::<ActorGpuInstance>() / 4;
const _: () = assert!(std::mem::size_of::<ActorGpuInstance>() == ACTOR_GPU_INSTANCE_WORDS * 4);

/// Packs a non-premultiplied RGBA overlay (components clamped to 0..=1) into little-endian RGBA8.
#[must_use]
pub fn pack_overlay_rgba8(rgba: [f32; 4]) -> u32 {
    let byte = |value: f32| {
        if value.is_finite() {
            (value.clamp(0.0, 1.0) * 255.0).round() as u32
        } else {
            0
        }
    };
    byte(rgba[0]) | (byte(rgba[1]) << 8) | (byte(rgba[2]) << 16) | (byte(rgba[3]) << 24)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Pod, Zeroable)]
pub struct ActorRigGeometrySpan {
    pub first_vertex: u32,
    pub vertex_count: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ActorRigRejects {
    pub invalid_identity: u64,
    pub invalid_world_transform: u64,
    pub non_finite_pose: u64,
    pub pose_length_mismatch: u64,
    pub bone_capacity: u64,
    pub actor_capacity: u64,
    pub missing_geometry: u64,
    pub invalid_geometry: u64,
    pub no_draw: u64,
    pub generation_exhaustion: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActorDrawManifestEntry {
    pub identity: ActorRenderIdentity,
    pub rig: EntityRigId,
    pub completed_tick: u64,
    pub reset_generation: u64,
    pub route: ActorRigRoute,
    pub instance_index: u32,
    pub previous_bone_base: u32,
    pub current_bone_base: u32,
    pub bone_count: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActorRigRenderFrame {
    pub frame_generation: u64,
    pub geometry_revision: u64,
    pub instances: Arc<[ActorGpuInstance]>,
    pub previous_bones: Arc<[[[f32; 4]; 3]]>,
    pub current_bones: Arc<[[[f32; 4]; 3]]>,
    pub geometry_vertices: ActorRigVertexSegments,
    pub geometry_spans: Arc<[ActorRigGeometrySpan]>,
    pub manifest: Arc<[ActorDrawManifestEntry]>,
    /// Distinct raster states this frame draws, indexed by [`ActorGpuInstance::raster`].
    pub rasters: Arc<[render_api::render_state::RenderState]>,
    pub maximum_vertex_count: u32,
    pub rejects: ActorRigRejects,
}

impl Default for ActorRigRenderFrame {
    fn default() -> Self {
        Self {
            frame_generation: 0,
            geometry_revision: 0,
            instances: Arc::from([]),
            previous_bones: Arc::from([]),
            current_bones: Arc::from([]),
            geometry_vertices: ActorRigVertexSegments::default(),
            geometry_spans: Arc::from([]),
            manifest: Arc::from([]),
            rasters: Arc::from([]),
            maximum_vertex_count: 0,
            rejects: ActorRigRejects::default(),
        }
    }
}

#[derive(Debug)]
pub struct ActorRigFrameBuilder {
    catalog: GeometryCatalog,
    staged: pack::StagedPack,
    frame_generation: u64,
    matrices: PoseMatrixCache,
    scratch: BuildScratch,
}

/// An actor layer: session, dimension, runtime id and layer.
type LayerKey = (u64, i32, u64, u8);

/// Buffers a build fills, kept so steady frames reuse their capacity.
#[derive(Debug, Default)]
struct BuildScratch {
    submissions: Vec<ActorRigSubmission>,
    /// Artwork location of each submission.
    locations: Vec<Option<ActorArtworkLocation>>,
    /// Each submission's actor layer and index, copied out so sorting rarely reaches into it.
    layer_keys: Vec<(LayerKey, u32)>,
    /// Submission indices in identity order, then without superseded identities.
    order: Vec<u32>,
    /// Whether each submission in `order` is valid and in view.
    drawable: Vec<bool>,
    draw_order: Vec<DrawKey>,
    /// Artwork location of each instance the last build drew.
    instance_locations: Vec<Option<ActorArtworkLocation>>,
    instances: Vec<ActorGpuInstance>,
    previous_bones: Vec<[[f32; 4]; 3]>,
    current_bones: Vec<[[f32; 4]; 3]>,
    manifest: Vec<ActorDrawManifestEntry>,
    rasters: Vec<render_api::render_state::RenderState>,
}

/// Where one admitted submission draws: untested materials first, then by layer, texture page and
/// geometry, then in identity order (`rank`) among equals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DrawKey {
    after_untested: bool,
    layer: u8,
    page: ActorArtworkPageId,
    rig: EntityRigId,
    rank: u32,
    index: u32,
}

impl ActorRigFrameBuilder {
    pub fn from_runtime_assets(
        assets: &RuntimeEntityAssets,
    ) -> Result<Self, ActorRigGeometryError> {
        let mut geometries = Vec::new();
        for binding in 0..assets.rig_geometries().len() {
            match geometry_from_runtime_assets(assets, binding) {
                Ok(geometry) => geometries.push(geometry),
                Err(ActorRigGeometryError::CatalogCapacity) => {
                    return Err(ActorRigGeometryError::CatalogCapacity);
                }
                Err(_) => {
                    // Runtime publication retains the binding ID. An omitted
                    // geometry therefore reaches the explicit missing-rig
                    // fallback/no-draw route instead of poisoning all rigs.
                }
            }
        }
        geometries.extend(layer_geometries(assets, EntityRigId(0)));
        Self::new(geometries)
    }

    /// Like [`Self::from_runtime_assets`], also registering the listed entity-catalog geometries
    /// (by geometry index) as equipment geometry under [`equipment_rig_id`].
    pub fn from_runtime_assets_with_equipment(
        assets: &RuntimeEntityAssets,
        equipment_geometries: &[u32],
    ) -> Result<Self, ActorRigGeometryError> {
        let mut builder = Self::from_runtime_assets(assets)?;
        for &geometry_index in equipment_geometries {
            let id = equipment_rig_id(geometry_index);
            if builder.catalog.geometries.contains_key(&id) {
                continue;
            }
            // Like entity rigs, an unbuildable equipment geometry is omitted, not fatal.
            if let Ok(geometry) = geometry_from_geometry_index(assets, geometry_index as usize, id)
                && let Err(ActorRigGeometryError::CatalogCapacity) =
                    builder.insert_geometry(geometry)
            {
                return Err(ActorRigGeometryError::CatalogCapacity);
            }
        }
        Ok(builder)
    }

    pub fn new(
        geometries: impl IntoIterator<Item = ActorRigGeometry>,
    ) -> Result<Self, ActorRigGeometryError> {
        let mut by_id = BTreeMap::new();
        for geometry in geometries {
            if by_id.insert(geometry.id, geometry).is_some() {
                return Err(ActorRigGeometryError::DuplicateRig);
            }
        }
        by_id.insert(DIAGNOSTIC_RIG_ID, diagnostic_geometry());
        Ok(Self {
            catalog: GeometryCatalog::layout(by_id)?,
            staged: pack::StagedPack::default(),
            frame_generation: 0,
            matrices: PoseMatrixCache::default(),
            scratch: BuildScratch::default(),
        })
    }

    /// Adds or replaces one geometry and republishes the catalog; existing rig ids keep their
    /// vertices, and the new revision makes the GPU re-upload.
    pub fn insert_geometry(
        &mut self,
        geometry: ActorRigGeometry,
    ) -> Result<(), ActorRigGeometryError> {
        self.insert_geometries(vec![geometry])
    }

    /// [`Self::insert_geometry`] for several geometries under one catalog rebuild; on error the
    /// catalog is unchanged.
    pub fn insert_geometries(
        &mut self,
        geometries: Vec<ActorRigGeometry>,
    ) -> Result<(), ActorRigGeometryError> {
        if geometries.is_empty() {
            return Ok(());
        }
        if geometries
            .iter()
            .any(|geometry| geometry.id == DIAGNOSTIC_RIG_ID)
        {
            return Err(ActorRigGeometryError::DuplicateRig);
        }
        let revision = self.appended_revision(&geometries);
        self.insert_reclaiming_staged(geometries, revision)?;
        self.matrices = PoseMatrixCache::default();
        Ok(())
    }

    /// Catalog revision after appending `geometries`.
    fn appended_revision(&self, geometries: &[ActorRigGeometry]) -> u64 {
        let mut revision = self.catalog.revision;
        for geometry in geometries {
            revision = revision
                .rotate_left(5)
                .wrapping_add((u64::from(geometry.id.0) << 24) | geometry.vertices.len() as u64);
        }
        revision.max(1)
    }

    /// Replaces every pack-range geometry with `geometries` (empty removes them) and
    /// republishes the catalog; a range that does not fit is staged for on-demand admission.
    /// On error the catalog is unchanged.
    pub fn replace_pack_geometries(
        &mut self,
        geometries: Vec<ActorRigGeometry>,
    ) -> Result<(), ActorRigGeometryError> {
        self.replace_range_geometries(is_pack_rig_id, geometries)
    }

    /// Like [`Self::replace_pack_geometries`] for the pack equipment id range.
    pub fn replace_pack_equipment_geometries(
        &mut self,
        geometries: Vec<ActorRigGeometry>,
    ) -> Result<(), ActorRigGeometryError> {
        self.replace_range_geometries(is_pack_equipment_rig_id, geometries)
    }

    #[must_use]
    pub fn contains_geometry(&self, id: EntityRigId) -> bool {
        self.catalog.geometries.contains_key(&id)
    }

    /// Borrows the currently registered, validated geometry for contact and attachment queries.
    pub fn geometry(&self, id: EntityRigId) -> Option<&ActorRigGeometry> {
        self.catalog.geometries.get(&id)
    }

    #[must_use]
    pub const fn geometry_vertices(&self) -> &ActorRigVertexSegments {
        &self.catalog.vertices
    }

    /// Checks one camera-space draw without advancing frame generations or rebuilding buffers.
    pub fn can_draw_submission(&self, submission: &ActorRigSubmission) -> bool {
        if self.frame_generation == u64::MAX || eligibility::validate_input(submission).is_err() {
            return false;
        }
        let Ok((id, geometry)) =
            eligibility::geometry(&self.catalog.geometries, &self.matrices, submission)
        else {
            return false;
        };
        let Some(&index) = self.catalog.indices.get(&id) else {
            return false;
        };
        u32::try_from(submission.input.reset_generation).is_ok()
            && self.catalog.published_spans[index as usize].vertex_count > 0
            && self.matrices.pose_is_valid(
                &submission.input.previous_bones,
                id,
                &geometry.bone_pivots,
            )
            && self.matrices.pose_is_valid(
                &submission.input.current_bones,
                id,
                &geometry.bone_pivots,
            )
    }

    #[must_use]
    pub fn build(
        &mut self,
        partial_tick: f32,
        view: Option<ActorCullView>,
        submissions: impl IntoIterator<Item = ActorRigSubmission>,
    ) -> ActorRigRenderFrame {
        self.build_paged(partial_tick, view, submissions, |_| 0)
    }

    /// [`Self::build`] with instances grouped by layer, then `page_of` texture page, then
    /// geometry, so each group draws once with its geometry's own vertex count.
    #[must_use]
    pub fn build_paged(
        &mut self,
        partial_tick: f32,
        view: Option<ActorCullView>,
        submissions: impl IntoIterator<Item = ActorRigSubmission>,
        page_of: impl Fn(&ActorRenderIdentity) -> ActorArtworkPageId,
    ) -> ActorRigRenderFrame {
        self.build_located(
            partial_tick,
            view,
            submissions.into_iter().map(|submission| (submission, None)),
            |identity, _| page_of(identity),
        )
    }

    /// Builds paged draws with carried artwork and multitexture locations. Actors must arrive in
    /// draw priority order: past either arena's capacity the later ones are dropped whole.
    /// Calls page_of once per deduplicated submission and publishes per-instance locations.
    #[must_use]
    pub fn build_located(
        &mut self,
        partial_tick: f32,
        view: Option<ActorCullView>,
        submissions: impl IntoIterator<Item = (ActorRigSubmission, Option<ActorArtworkLocation>)>,
        page_of: impl Fn(&ActorRenderIdentity, Option<ActorArtworkLocation>) -> ActorArtworkPageId,
    ) -> ActorRigRenderFrame {
        self.scratch.instance_locations.clear();
        let Some(frame_generation) = self.frame_generation.checked_add(1) else {
            return ActorRigRenderFrame {
                rejects: ActorRigRejects {
                    generation_exhaustion: 1,
                    ..ActorRigRejects::default()
                },
                geometry_vertices: self.catalog.vertices.clone(),
                geometry_spans: Arc::clone(&self.catalog.published_spans),
                geometry_revision: self.catalog.revision,
                ..ActorRigRenderFrame::default()
            };
        };
        self.frame_generation = frame_generation;
        let partial_tick = if partial_tick.is_finite() {
            partial_tick.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.matrices.begin_frame();
        let mut scratch = std::mem::take(&mut self.scratch);
        let mut ordered = std::mem::take(&mut scratch.submissions);
        let mut locations = std::mem::take(&mut scratch.locations);
        let mut layer_keys = std::mem::take(&mut scratch.layer_keys);
        layer_keys.clear();
        for (index, (submission, location)) in submissions.into_iter().enumerate() {
            let id = submission.input.identity;
            let layer = (id.session_id, id.dimension, id.runtime_id, id.layer);
            layer_keys.push((layer, index as u32));
            ordered.push(submission);
            locations.push(location);
        }
        // The newest identity of each actor layer wins; equal identities keep the first. Position
        // as the last tie-break gives exactly the order a stable sort of the submissions would.
        let identity = |index: u32| ordered[index as usize].input.identity;
        layer_keys.sort_unstable_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| identity(b.1).cmp(&identity(a.1)))
                .then(a.1.cmp(&b.1))
        });
        layer_keys.dedup_by_key(|key| key.0);
        let mut order = std::mem::take(&mut scratch.order);
        order.clear();
        order.extend(layer_keys.iter().map(|key| key.1));
        let mut rejects = ActorRigRejects::default();
        admission::admit_whole_actors(&mut order, &ordered, view, &mut rejects);
        // Each survivor is validated and culled once, for staged admission and drawing alike.
        let mut drawable = std::mem::take(&mut scratch.drawable);
        drawable.clear();
        drawable.extend(order.iter().map(|&index| {
            let submission = &ordered[index as usize];
            eligibility::validate_input(submission)
                .map_err(|error| error.count(&mut rejects))
                .is_ok_and(|()| actor_rig_submission_is_visible(submission, view))
        }));
        self.admit_staged(
            order
                .iter()
                .zip(&drawable)
                .filter(|(_, drawable)| **drawable)
                .map(|(&index, _)| &ordered[index as usize]),
            frame_generation,
        );
        let mut instances = std::mem::take(&mut scratch.instances);
        let mut previous_bones = std::mem::take(&mut scratch.previous_bones);
        let mut current_bones = std::mem::take(&mut scratch.current_bones);
        let mut manifest = std::mem::take(&mut scratch.manifest);
        let mut rasters = std::mem::take(&mut scratch.rasters);
        let mut instance_locations = std::mem::take(&mut scratch.instance_locations);
        instances.clear();
        previous_bones.clear();
        current_bones.clear();
        manifest.clear();
        rasters.clear();
        let mut maximum_vertex_count = 0;
        // Layers in ascending order: of two coplanar ones, the depth test decides which stays.
        let mut draw_order = std::mem::take(&mut scratch.draw_order);
        draw_order.clear();
        draw_order.extend(order.iter().zip(&drawable).enumerate().filter_map(
            |(rank, (&index, &drawable))| {
                let submission = &ordered[index as usize];
                let identity = submission.input.identity;
                drawable.then_some(DrawKey {
                    after_untested: !submission.material.draws_untested(),
                    layer: identity.layer,
                    page: page_of(&identity, locations[index as usize]),
                    rig: submission.input.rig,
                    rank: rank as u32,
                    index,
                })
            },
        ));
        draw_order.sort_unstable();
        for draw in &draw_order {
            let submission = &ordered[draw.index as usize];
            let location = locations[draw.index as usize];
            let previous = &submission.input.previous_bones;
            let current = &submission.input.current_bones;
            let (geometry_id, geometry) =
                match eligibility::geometry(&self.catalog.geometries, &self.matrices, submission) {
                    Ok(geometry) => geometry,
                    Err(error) => {
                        error.count(&mut rejects);
                        continue;
                    }
                };
            let previous_bone_base = previous_bones.len() as u32;
            let current_bone_base = current_bones.len() as u32;
            let previous_valid = self.matrices.append(
                &mut previous_bones,
                previous,
                geometry_id,
                &geometry.bone_pivots,
            );
            // One allocation posing both endpoints has the matrices just appended.
            let current_valid = if previous_valid && Arc::ptr_eq(previous, current) {
                current_bones.extend_from_slice(&previous_bones[previous_bone_base as usize..]);
                true
            } else {
                self.matrices.append(
                    &mut current_bones,
                    current,
                    geometry_id,
                    &geometry.bone_pivots,
                )
            };
            if !previous_valid || !current_valid {
                previous_bones.truncate(previous_bone_base as usize);
                current_bones.truncate(current_bone_base as usize);
                rejects.non_finite_pose = rejects.non_finite_pose.saturating_add(1);
                continue;
            }
            let Some(&geometry_index) = self.catalog.indices.get(&geometry_id) else {
                previous_bones.truncate(previous_bone_base as usize);
                current_bones.truncate(current_bone_base as usize);
                rejects.invalid_geometry = rejects.invalid_geometry.saturating_add(1);
                continue;
            };
            let span = self.catalog.published_spans[geometry_index as usize];
            maximum_vertex_count = maximum_vertex_count.max(span.vertex_count);
            let Ok(reset_generation) = u32::try_from(submission.input.reset_generation) else {
                previous_bones.truncate(previous_bone_base as usize);
                current_bones.truncate(current_bone_base as usize);
                rejects.invalid_identity = rejects.invalid_identity.saturating_add(1);
                continue;
            };
            let instance_index = instances.len() as u32;
            let raster = submission.material.raster();
            // A frame draws few distinct states, so a linear search beats hashing.
            let raster = match rasters.iter().position(|existing| *existing == raster) {
                Some(index) => index as u32,
                None => {
                    rasters.push(raster);
                    rasters.len() as u32 - 1
                }
            };
            instances.push(ActorGpuInstance {
                world_from_actor: submission.world_from_actor,
                previous_bone_base,
                current_bone_base,
                geometry_id: geometry_index,
                texture_layer: submission.texture_layer,
                partial_tick,
                reset_generation,
                tint: submission.tint,
                uv_anim: sanitized_uv_anim(submission.uv_anim),
                light: submission.light,
                overlay_rgba8: submission.overlay_rgba8,
                multitexture_layers: location
                    .and_then(|location| location.multitexture)
                    .unwrap_or([u32::MAX; 2]),
                material: submission.material.gpu_word(),
                glint: submission.material.glint.parameters(),
                dissolve_multiplier: if submission.material.dissolve_multiplier.is_finite() {
                    submission.material.dissolve_multiplier.max(0.0)
                } else {
                    1.0
                },
                light_color_multiplier: if submission.material.light_color_multiplier.is_finite() {
                    submission.material.light_color_multiplier
                } else {
                    1.0
                },
                raster,
                mask_layers: [
                    submission.material.masks.glow_layer,
                    submission.material.masks.emissive_layer,
                ],
                mask_strength: if submission.material.masks.strength.is_finite() {
                    submission.material.masks.strength
                } else {
                    0.0
                },
            });
            manifest.push(ActorDrawManifestEntry {
                identity: submission.input.identity,
                rig: submission.input.rig,
                completed_tick: submission.input.completed_tick,
                reset_generation: submission.input.reset_generation,
                route: submission.route,
                instance_index,
                previous_bone_base,
                current_bone_base,
                bone_count: previous.len() as u32,
            });
            instance_locations.push(location);
        }
        ordered.clear();
        locations.clear();
        debug_assert!(instances.len() <= MAX_ACTOR_RENDER_INSTANCES);
        debug_assert!(
            previous_bones.len() * ACTOR_BONE_MATRIX_BYTES * 2 <= MAX_ACTOR_BONE_ARENA_BYTES
        );
        let frame = ActorRigRenderFrame {
            frame_generation,
            geometry_revision: self.catalog.revision,
            instances: Arc::from(instances.as_slice()),
            previous_bones: Arc::from(previous_bones.as_slice()),
            current_bones: Arc::from(current_bones.as_slice()),
            geometry_vertices: self.catalog.vertices.clone(),
            geometry_spans: Arc::clone(&self.catalog.published_spans),
            manifest: Arc::from(manifest.as_slice()),
            rasters: Arc::from(rasters.as_slice()),
            maximum_vertex_count,
            rejects,
        };
        self.scratch = BuildScratch {
            submissions: ordered,
            locations,
            layer_keys,
            order,
            drawable,
            draw_order,
            instance_locations,
            instances,
            previous_bones,
            current_bones,
            manifest,
            rasters,
        };
        frame
    }

    /// The artwork location of each instance the last build drew, in instance order.
    pub fn instance_locations(&self) -> &[Option<ActorArtworkLocation>] {
        &self.scratch.instance_locations
    }
}

#[must_use]
pub fn actor_rig_submission_is_visible(
    submission: &ActorRigSubmission,
    view: Option<ActorCullView>,
) -> bool {
    // The culling box grows with the instance's scale so scaled models are not cut early.
    let scale = submission.culling_scale();
    let feet = submission.world_from_actor.map(|row| row[3]);
    actor_bounds_are_visible(feet, scale, submission.culling_bounds, view)
}

/// Tests an authored model visibility box against the same distance and frustum as default actors.
#[must_use]
pub fn actor_bounds_are_visible(
    feet: [f32; 3],
    scale: f32,
    bounds: assets::SkinGeometryBounds,
    view: Option<ActorCullView>,
) -> bool {
    let Some(view) = view.filter(ActorCullView::is_valid) else {
        return true;
    };
    let feet = Vec3::from_array(feet);
    if !view.contains_distance(feet.to_array()) {
        return false;
    }
    let (low, high) = bounds.at(feet.to_array(), scale);
    // A box containing the eye must survive even when its forward face is before the near plane.
    if (0..3).all(|axis| {
        low[axis] <= view.camera_position[axis] && view.camera_position[axis] <= high[axis]
    }) {
        return true;
    }
    let corners: [Vec4; 8] = std::array::from_fn(|index| {
        let point = Vec3::from_array(std::array::from_fn(|axis| {
            if index & (1 << axis) == 0 {
                low[axis]
            } else {
                high[axis]
            }
        }));
        view.clip_from_world * point.extend(1.0)
    });
    !outside_clip_plane(&corners, |clip| clip.x < -clip.w)
        && !outside_clip_plane(&corners, |clip| clip.x > clip.w)
        && !outside_clip_plane(&corners, |clip| clip.y < -clip.w)
        && !outside_clip_plane(&corners, |clip| clip.y > clip.w)
        && !outside_clip_plane(&corners, |clip| clip.z < 0.0)
        && !outside_clip_plane(&corners, |clip| clip.z > clip.w)
        && !outside_clip_plane(&corners, |clip| clip.w <= 0.0)
}

fn outside_clip_plane(corners: &[Vec4; 8], outside: impl Fn(&Vec4) -> bool) -> bool {
    corners.iter().all(outside)
}

/// Builds finite affine rows, rejecting invalid inputs and overflow during composition.
fn affine_matrix(transform: RenderBoneTransform, bind_pivot: [f32; 3]) -> Option<[[f32; 4]; 3]> {
    if !transform.is_finite() || bind_pivot.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let [x, y, z, w] = transform.rotation;
    let norm = x * x + y * y + z * z + w * w;
    if !norm.is_finite() || norm <= f32::EPSILON {
        return None;
    }
    let inverse_norm = norm.sqrt().recip();
    let (x, y, z, w) = (
        x * inverse_norm,
        y * inverse_norm,
        z * inverse_norm,
        w * inverse_norm,
    );
    // Column c of the linear part carries the bone-frame scale on axis c.
    let [sx, sy, sz] =
        std::array::from_fn(|axis| transform.axis_scale[axis] * transform.translation_scale[3]);
    let rows = [
        [
            (1.0 - 2.0 * (y * y + z * z)) * sx,
            2.0 * (x * y - z * w) * sy,
            2.0 * (x * z + y * w) * sz,
        ],
        [
            2.0 * (x * y + z * w) * sx,
            (1.0 - 2.0 * (x * x + z * z)) * sy,
            2.0 * (y * z - x * w) * sz,
        ],
        [
            2.0 * (x * z - y * w) * sx,
            2.0 * (y * z + x * w) * sy,
            (1.0 - 2.0 * (x * x + y * y)) * sz,
        ],
    ];
    let rotated_pivot =
        rows.map(|row| row[0] * bind_pivot[0] + row[1] * bind_pivot[1] + row[2] * bind_pivot[2]);
    let translation: [f32; 3] =
        std::array::from_fn(|axis| transform.translation_scale[axis] - rotated_pivot[axis]);
    let matrix = std::array::from_fn(|axis| {
        [
            rows[axis][0],
            rows[axis][1],
            rows[axis][2],
            translation[axis],
        ]
    });
    matrix
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some(matrix)
}

#[cfg(test)]
#[path = "frame/build_tests.rs"]
mod build_tests;

#[cfg(test)]
#[path = "frame/material_tests.rs"]
mod material_tests;

#[cfg(test)]
#[path = "frame/culling_tests.rs"]
mod culling_tests;

impl ActorMaterial {
    /// The raster state this material draws with.
    #[must_use]
    pub fn raster(self) -> render_api::render_state::RenderState {
        self.render_state
            .unwrap_or(assets::entity::material::UNAUTHORED_RENDER_STATE)
    }

    /// Shader kind and shading flags in the shared instance word. An authored material's cull
    /// and blend bits, which the shader reads, follow its raster state.
    pub fn gpu_word(self) -> u32 {
        let raster = self.raster();
        let flag = |enabled: bool, flag: u32| {
            if enabled && self.state.is_some() {
                flag
            } else {
                0
            }
        };
        self.kind.word(self.state)
            | flag(
                raster.cull == render_api::render_state::CullMode::Back,
                assets::EntityRenderMaterialState::CULL,
            )
            | flag(
                raster.blend.is_some(),
                assets::EntityRenderMaterialState::BLEND,
            )
            | if self.suppress_overlay {
                assets::EntityRenderMaterialState::DISABLE_OVERLAY
            } else {
                0
            }
            | if self.color_mask {
                super::glint::ACTOR_COLOR_MASK_MATERIAL_FLAG
            } else {
                0
            }
            | if self.glint.profile == render_api::CombatVisuals::Legacy112 {
                super::glint::LEGACY_COMBAT_MATERIAL_FLAG
            } else {
                0
            }
    }
}
