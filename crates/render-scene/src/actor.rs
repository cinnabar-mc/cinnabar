use render_model::{
    ActorArtworkLocation, ActorArtworkPageId, ActorArtworkPages, ActorCullView,
    ActorRenderIdentity, ActorRigFrameBuilder, ActorRigGeometry, ActorRigGeometryError,
    ActorRigRejects, ActorRigRenderFrame, ActorRigRoute, ActorRigSubmission, ActorSkinResidency,
    EntityRigId, pack_geometries,
};
use std::sync::Arc;

use bevy::{prelude::Resource, render::extract_resource::ExtractResource};
use render_api::SkinRgba8;

pub mod draw_outcome;
pub mod pipeline_readiness;
pub use draw_outcome::ActorDrawOutcome;
pub use pipeline_readiness::ActorPipelineReadiness;

/// Native upload basis for a moving player whose pose is shared across display frames.
#[derive(Clone, Copy, Debug)]
pub struct PlacementBasis {
    pub rows: [[f32; 4]; 3],
    pub remainder: [f32; 3],
    pub motion: [f32; 5],
}

#[derive(Debug, Clone, Resource, ExtractResource)]
#[extract_app(bevy::render::RenderApp)]
pub struct ActorRenderFrame {
    /// Simulation fraction for placement, independent of per-draw bone sampling.
    pub frame_partial_tick: Option<f32>,
    /// A retained publication advances the native shared clock without changing rig generation.
    pub retained_clock: Option<f32>,
    pub placement_bases:
        Option<Arc<std::collections::HashMap<ActorRenderIdentity, PlacementBasis>>>,
    /// Actors prepared for mask coverage without appearing in the scene's main passes.
    pub mask_only_runtime_ids: Arc<[u64]>,
    /// Actors riding an actor with a closing depth-only layer, such as a boat's passengers.
    pub closing_mask_riders: Arc<[u64]>,
    /// Visible prefix after coverage-only layers are partitioned; independent layers stay here.
    pub main_pass_instance_count: Option<u32>,
    pub skins: Arc<ActorSkinResidency>,
    pub skin_revision: u64,
    pub rig: ActorRigRenderFrame,
    pub artwork: Arc<ActorArtworkPages>,
    pub instance_pages: Arc<[ActorArtworkPageId]>,
    /// (instance word, raster state) pairs the session's entity materials can draw with, so the
    /// renderer compiles their pipelines before any actor appears. Replaced only with the pack.
    pub authored_rasters: Arc<[(u32, render_api::render_state::RenderState)]>,
}

impl ActorRenderFrame {
    /// The standard raster a page-0 instance's texture layer samples.
    #[must_use]
    pub fn player_skin(&self, texture_layer: u32) -> Option<&SkinRgba8> {
        self.skins
            .resident(texture_layer)
            .map(|resident| &resident.skin)
    }

    /// The artwork page each rig instance samples; 0 is the player-skin array.
    #[must_use]
    pub fn instance_pages(&self) -> &[ActorArtworkPageId] {
        &self.instance_pages
    }

    /// Artwork sampled by this exact published frame, including transient skin animation pages.
    #[must_use]
    pub fn artwork_pages(&self) -> &ActorArtworkPages {
        &self.artwork
    }

    /// Whether this frame and `other` both draw nothing and are equal in every field but the
    /// rig's frame generation, which the renderer reads only to decide uploads and nothing
    /// uploads for a frame without instances. Republishing such a frame changes nothing drawn.
    /// The shared geometry catalog and session rasters compare by allocation, so the check
    /// never walks vertex data.
    #[must_use]
    pub fn same_empty_frame(&self, other: &Self) -> bool {
        let Self {
            frame_partial_tick: _,
            retained_clock: _,
            placement_bases: _,
            mask_only_runtime_ids,
            closing_mask_riders,
            main_pass_instance_count,
            skins,
            skin_revision,
            rig,
            artwork,
            instance_pages,
            authored_rasters,
        } = self;
        let ActorRigRenderFrame {
            frame_generation: _,
            geometry_revision,
            instances: rig_instances,
            previous_bones,
            current_bones,
            geometry_vertices,
            geometry_spans,
            manifest,
            rasters,
            maximum_vertex_count,
            rejects,
        } = rig;
        let other_rig = &other.rig;
        let empty = |frame: &Self| {
            frame.rig.instances.is_empty()
                && frame.rig.manifest.is_empty()
                && frame.mask_only_runtime_ids.is_empty()
        };
        empty(self)
            && empty(other)
            && *mask_only_runtime_ids == other.mask_only_runtime_ids
            && *closing_mask_riders == other.closing_mask_riders
            && *main_pass_instance_count == other.main_pass_instance_count
            && Arc::ptr_eq(skins, &other.skins)
            && *skin_revision == other.skin_revision
            && Arc::ptr_eq(artwork, &other.artwork)
            && *instance_pages == other.instance_pages
            && Arc::ptr_eq(authored_rasters, &other.authored_rasters)
            && *geometry_revision == other_rig.geometry_revision
            && *rig_instances == other_rig.instances
            && *previous_bones == other_rig.previous_bones
            && *current_bones == other_rig.current_bones
            && geometry_vertices.epoch == other_rig.geometry_vertices.epoch
            && Arc::ptr_eq(
                &geometry_vertices.segments,
                &other_rig.geometry_vertices.segments,
            )
            && Arc::ptr_eq(
                &geometry_vertices.offsets,
                &other_rig.geometry_vertices.offsets,
            )
            && Arc::ptr_eq(geometry_spans, &other_rig.geometry_spans)
            && *manifest == other_rig.manifest
            && *rasters == other_rig.rasters
            && *maximum_vertex_count == other_rig.maximum_vertex_count
            && *rejects == other_rig.rejects
    }
}

impl Default for ActorRenderFrame {
    fn default() -> Self {
        Self {
            frame_partial_tick: None,
            retained_clock: None,
            placement_bases: None,
            mask_only_runtime_ids: Arc::from([]),
            closing_mask_riders: Arc::from([]),
            main_pass_instance_count: None,
            skins: Arc::default(),
            skin_revision: 0,
            rig: ActorRigRenderFrame::default(),
            artwork: Arc::new(ActorArtworkPages::default()),
            instance_pages: Arc::from([]),
            authored_rasters: Arc::from([]),
        }
    }
}

#[derive(Debug, Resource)]
pub struct ActorRenderScene {
    frame: ActorRenderFrame,
    clock_instances: render_model::FrameBuffers<render_model::ActorGpuInstance>,
    rig_builder: ActorRigFrameBuilder,
    skin_slots: render_model::actor::skin_slots::SkinSlots,
}

impl Default for ActorRenderScene {
    fn default() -> Self {
        Self {
            frame: ActorRenderFrame::default(),
            rig_builder: ActorRigFrameBuilder::new([])
                .expect("authored diagnostic actor geometry is valid"),
            skin_slots: Default::default(),
            clock_instances: Default::default(),
        }
    }
}

impl ActorRenderScene {
    pub fn configure_artwork(&mut self, artwork: ActorArtworkPages) {
        self.reset();
        self.frame.artwork = Arc::new(artwork);
    }

    /// Publishes the draw states the session's entity materials can use; see
    /// [`ActorRenderFrame::authored_rasters`].
    pub fn configure_authored_rasters(
        &mut self,
        rasters: Arc<[(u32, render_api::render_state::RenderState)]>,
    ) {
        self.frame.authored_rasters = rasters;
    }
    pub fn with_runtime_entity_assets(
        assets: &assets::RuntimeEntityAssets,
    ) -> Result<Self, ActorRigGeometryError> {
        Ok(Self {
            frame: ActorRenderFrame::default(),
            rig_builder: ActorRigFrameBuilder::from_runtime_assets(assets)?,
            skin_slots: Default::default(),
            clock_instances: Default::default(),
        })
    }

    /// Like [`Self::with_runtime_entity_assets`], also registering equipment geometries by
    /// entity-catalog geometry index under [`equipment_rig_id`].
    pub fn with_runtime_entity_assets_and_equipment(
        assets: &assets::RuntimeEntityAssets,
        equipment_geometries: &[u32],
    ) -> Result<Self, ActorRigGeometryError> {
        Ok(Self {
            frame: ActorRenderFrame::default(),
            rig_builder: ActorRigFrameBuilder::from_runtime_assets_with_equipment(
                assets,
                equipment_geometries,
            )?,
            skin_slots: Default::default(),
            clock_instances: Default::default(),
        })
    }

    /// Applies [`ActorRigFrameBuilder::set_geometry_budget`] to the scene's catalog.
    pub fn set_geometry_budget(&mut self, memory_tier: u32, binding_bytes: u64) {
        self.rig_builder
            .set_geometry_budget(memory_tier, binding_bytes);
    }

    /// Registers or replaces one geometry, such as a generated item mesh.
    pub fn insert_geometry(
        &mut self,
        geometry: ActorRigGeometry,
    ) -> Result<(), ActorRigGeometryError> {
        self.rig_builder.insert_geometry(geometry)
    }

    /// Registers several geometries under one catalog rebuild; on error none is registered.
    pub fn insert_geometries(
        &mut self,
        geometries: Vec<ActorRigGeometry>,
    ) -> Result<(), ActorRigGeometryError> {
        self.rig_builder.insert_geometries(geometries)
    }

    /// Applies [`ActorRigFrameBuilder::replace_geometries`] to the scene's catalog.
    pub fn replace_geometries(&mut self, geometries: Vec<ActorRigGeometry>) {
        self.rig_builder.replace_geometries(geometries);
    }

    #[must_use]
    pub fn contains_geometry(&self, id: EntityRigId) -> bool {
        self.rig_builder.contains_geometry(id)
    }

    /// Associates upright placement rates with validated draws in submission order.
    pub fn set_placement_motion(&mut self, rates: &[[f32; 4]]) {
        let anchor = self.frame.frame_partial_tick;
        let rig = &mut self.frame.rig;
        let order = self.rig_builder.draw_indices();
        rig.instances = self
            .clock_instances
            .publish_with(&rig.instances, |instances| {
                for (instance, index) in instances.iter_mut().zip(order) {
                    let [x, y, z, yaw] = rates[index];
                    instance.placement_motion =
                        [x, y, z, yaw, anchor.unwrap_or(instance.partial_tick)];
                }
            });
    }

    /// Keeps CPU motion history and bone queries on the same fraction as the GPU.
    /// The rig builder owns its previous publication, so its diff baseline stays immutable.
    pub fn advance_clock(&mut self, partial_tick: f32, published: &mut ActorRenderFrame) {
        self.advance_placed_clock(partial_tick, published, &[]);
    }

    /// Keeps the CPU mirror exact for motion history, pack transitions and missed uploads.
    pub fn advance_placed_clock(
        &mut self,
        partial_tick: f32,
        published: &mut ActorRenderFrame,
        draws: &[ActorRigSubmission],
    ) {
        let frame = &mut self.frame;
        let mut order = self.rig_builder.draw_indices();
        frame.rig.instances =
            self.clock_instances
                .publish_with(&frame.rig.instances, |instances| {
                    for instance in instances {
                        instance.partial_tick = partial_tick;
                        if !draws.is_empty()
                            && let Some(draw) = order.next().and_then(|index| draws.get(index))
                        {
                            instance.world_from_actor = draw.world_from_actor;
                            instance.position_remainder = draw.position_remainder;
                            instance.placement_motion[4] = partial_tick;
                        }
                    }
                });
        frame.retained_clock = Some(partial_tick);
        frame.frame_partial_tick = frame.retained_clock;
        published.frame_partial_tick = frame.frame_partial_tick;
        published.rig.instances = frame.rig.instances.clone();
        published.retained_clock = frame.retained_clock;
    }

    /// Borrows the geometry that this scene currently draws, including pack replacements.
    pub fn geometry(&self, id: EntityRigId) -> Option<&ActorRigGeometry> {
        self.rig_builder.geometry(id)
    }

    /// Registers pack equipment geometries under pack equipment rig ids, replacing the
    /// previous session's; an empty list removes them.
    pub fn replace_pack_equipment(
        &mut self,
        geometries: Vec<ActorRigGeometry>,
    ) -> Result<(), ActorRigGeometryError> {
        self.rig_builder
            .replace_pack_equipment_geometries(geometries)
    }

    /// Registers the geometry of a session's server-pack entity catalog under pack rig
    /// ids, replacing the previous session's; `None` removes them.
    pub fn replace_pack_entities(
        &mut self,
        assets: Option<&assets::RuntimeEntityAssets>,
    ) -> Result<(), ActorRigGeometryError> {
        self.replace_pack_entity_geometries(assets.map(pack_geometries).unwrap_or_default())
    }

    /// Publishes meshes prepared by the pack worker without rebuilding their vertices.
    pub fn replace_pack_entity_geometries(
        &mut self,
        geometries: Vec<ActorRigGeometry>,
    ) -> Result<(), ActorRigGeometryError> {
        self.rig_builder.replace_pack_geometries(geometries)?;
        self.frame = ActorRenderFrame {
            mask_only_runtime_ids: Arc::from([]),
            artwork: Arc::clone(&self.frame.artwork),
            ..ActorRenderFrame::default()
        };
        Ok(())
    }

    /// Publishes both session ranges once, keeping each range's existing failure behavior.
    pub fn replace_session_pack_geometries(
        &mut self,
        assets: Option<&assets::RuntimeEntityAssets>,
        equipment: Vec<ActorRigGeometry>,
    ) -> (
        Result<(), ActorRigGeometryError>,
        Result<(), ActorRigGeometryError>,
    ) {
        self.replace_prepared_session_geometries(
            assets.map(pack_geometries).unwrap_or_default(),
            equipment,
        )
    }

    /// Atomically installs prebuilt entity and equipment ranges under the existing admission rules.
    pub fn replace_prepared_session_geometries(
        &mut self,
        geometries: Vec<ActorRigGeometry>,
        equipment: Vec<ActorRigGeometry>,
    ) -> (
        Result<(), ActorRigGeometryError>,
        Result<(), ActorRigGeometryError>,
    ) {
        let results = self
            .rig_builder
            .replace_session_pack_geometries(geometries, equipment);
        if results.0.is_ok() {
            self.frame = ActorRenderFrame::default();
        }
        results
    }

    pub fn reset(&mut self) {
        self.frame.retained_clock = None;
        self.frame.frame_partial_tick = None;
        self.clock_instances = Default::default();
        republish_if_changed(&mut self.frame.instance_pages, std::iter::empty());
        self.frame.rig = self.rig_builder.build(0.0, None, []);
    }

    pub fn update_rigs(
        &mut self,
        partial_tick: f32,
        view: Option<ActorCullView>,
        submissions: impl IntoIterator<Item = ActorRigSubmission>,
        skins: &[SkinRgba8],
    ) -> &ActorRenderFrame {
        self.update_rigs_with_artwork(
            partial_tick,
            view,
            submissions,
            skins,
            &std::collections::HashMap::new(),
        )
    }

    pub fn update_rigs_with_artwork(
        &mut self,
        partial_tick: f32,
        view: Option<ActorCullView>,
        submissions: impl IntoIterator<Item = ActorRigSubmission>,
        skins: &[SkinRgba8],
        assignments: &std::collections::HashMap<ActorRenderIdentity, ActorArtworkLocation>,
    ) -> &ActorRenderFrame {
        self.frame.retained_clock = None;
        self.frame.frame_partial_tick = partial_tick
            .is_finite()
            .then(|| partial_tick.clamp(0.0, 1.0));
        let skins_are_valid =
            render_model::player_skins_fit(skins.len(), skins.iter().map(|skin| skin.len()).sum())
                && skins
                    .iter()
                    .all(|skin| render_model::actor_skin_side(skin).is_some());
        let skin_layer_count = skins.len();
        if skins_are_valid {
            // Frame-local skin indices become stable slots, so a visible-set change uploads nothing.
            self.skin_slots.assign(skins);
            self.publish_skins();
        }
        let artwork = &self.frame.artwork;
        let mut invalid_references = 0u64;
        let slots = self.skin_slots.assigned();
        let submissions = submissions.into_iter().filter_map(|mut submission| {
            let artwork_location = assignments.get(&submission.input.identity).copied();
            let valid = submission.route == ActorRigRoute::NoDraw
                || if let Some(location) = artwork_location {
                    artwork.valid(submission.input.rig, location)
                        && submission.texture_layer == location.layer
                } else {
                    (submission.texture_layer as usize) < skin_layer_count
                };
            if !valid {
                invalid_references = invalid_references.saturating_add(1);
                return None;
            }
            if skins_are_valid
                && submission.route != ActorRigRoute::NoDraw
                && artwork_location.is_none()
            {
                submission.texture_layer = slots[submission.texture_layer as usize];
            }
            Some((submission, artwork_location))
        });
        // Each submission's location is looked up once and travels with it.
        let mut rig =
            self.rig_builder
                .build_located(partial_tick, view, submissions, |_, location| {
                    location.map_or(0, |location| location.page)
                });
        rig.rejects.invalid_geometry = rig
            .rejects
            .invalid_geometry
            .saturating_add(invalid_references);
        if !skins_are_valid {
            let rejects = rig.rejects;
            self.frame.rig = ActorRigRenderFrame {
                geometry_revision: rig.geometry_revision,
                geometry_vertices: rig.geometry_vertices,
                geometry_spans: rig.geometry_spans,
                frame_generation: rig.frame_generation,
                rejects: ActorRigRejects {
                    invalid_geometry: rejects.invalid_geometry.saturating_add(1),
                    ..rejects
                },
                ..ActorRigRenderFrame::default()
            };
            republish_if_changed(&mut self.frame.instance_pages, std::iter::empty());
            return &self.frame;
        }
        let instance_pages = self
            .rig_builder
            .instance_locations()
            .iter()
            .map(|location| location.map_or(0, |location| location.page));
        republish_if_changed(&mut self.frame.instance_pages, instance_pages);
        self.clock_instances.trim_for_len(rig.instances.len());
        self.frame.rig = rig;
        &self.frame
    }

    #[must_use]
    pub fn frame(&self) -> &ActorRenderFrame {
        &self.frame
    }

    fn publish_skins(&mut self) {
        let residency = self.skin_slots.residency();
        if !Arc::ptr_eq(&self.frame.skins, residency) {
            self.frame.skins = Arc::clone(residency);
            self.frame.skin_revision = self.frame.skin_revision.wrapping_add(1);
        }
    }
}

/// Replaces `published` with `items` only when they differ element-wise, so an unchanged list
/// keeps its allocation and a changed one is collected straight into its new `Arc`.
fn republish_if_changed<T: PartialEq + Clone>(
    published: &mut Arc<[T]>,
    items: impl Iterator<Item = T> + Clone,
) {
    if !items.clone().eq(published.iter().cloned()) {
        *published = items.collect();
    }
}

#[cfg(test)]
#[path = "actor/tests.rs"]
mod tests;

mod coverage;
