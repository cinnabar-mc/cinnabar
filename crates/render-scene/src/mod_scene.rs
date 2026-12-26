use bevy::{prelude::Resource, render::extract_resource::ExtractResource};
use mod_api::MAX_BLOCK_HIGHLIGHTS;
use mod_render::{RenderOutput, block_highlights, geometry::ModVertex};
use std::sync::Arc;

/// Requests host-owned skin preparation for a selected actor even when its main body is hidden.
#[derive(Resource, Default)]
pub struct ActorCoverageRequests {
    pub connection: u64,
    pub dimension: i32,
    pub runtime_ids: Vec<u64>,
}

/// Publishes incarnation keys and the admitted body/equipment cost without model or pose data.
/// The first-person hand's layers belong to no actor a mod could name.
pub fn mask_targets(frame: &crate::ActorRenderFrame) -> Vec<(mod_api::drawing::MaskEntity, u64)> {
    let mut targets = std::collections::BTreeMap::<_, u64>::new();
    for (entry, instance) in frame.rig.manifest.iter().zip(frame.rig.instances.iter()) {
        if entry.identity.runtime_id == render_model::hand::HAND_LAYER_RUNTIME_ID {
            continue;
        }
        let key = mod_api::drawing::MaskEntity {
            connection: entry.identity.session_id,
            dimension: entry.identity.dimension,
            runtime_id: entry.identity.runtime_id,
            spawn_revision: entry.identity.spawn_revision.get(),
        };
        let vertices = frame
            .rig
            .geometry_spans
            .get(instance.geometry_id as usize)
            .map_or(0, |span| u64::from(span.vertex_count));
        let total = targets.entry(key).or_default();
        *total = total.saturating_add(vertices);
    }
    targets.into_iter().collect()
}
/// The current mod's render output, extracted whenever the mod commits a change.
#[derive(Resource, Clone, Debug, Default)]
pub struct ModRenderScene {
    generation: u64,
    layers: Option<Box<Layers>>,
    pub passes: Arc<[mod_render::Pass]>,
    pub retained: Vec<Arc<mod_render::retained::Resources>>,
    pub gpu_reservations: Vec<mod_render::GpuReservation>,
    pub masks: Arc<[mod_render::masks::Mask]>,
    pub vertices: Arc<[ModVertex]>,
    pub bundle_vertices: Vec<(mod_render::GpuLedger, Arc<[ModVertex]>)>,
    pub debug_vertices: Arc<[ModVertex]>,
    pub block_vertices: Arc<[ModVertex]>,
    drawn_blocks: Option<Arc<[mod_api::native_render::BlockHighlight]>>,
}

/// Only the main world merges contributors and rebuilds geometry.
#[derive(Clone, Debug, Default)]
struct Layers {
    personal_generation: u64,
    server_generation: u64,
    personal: RenderOutput,
    server: RenderOutput,
    merge: mod_render::RenderMerge,
    primitives: Arc<mod_render::Primitives>,
}

impl ExtractResource<bevy::render::RenderApp> for ModRenderScene {
    type Source = Self;

    fn extract_resource(source: &Self) -> Self {
        Self {
            generation: source.generation,
            passes: Arc::clone(&source.passes),
            retained: source.retained.clone(),
            gpu_reservations: source.gpu_reservations.clone(),
            masks: Arc::clone(&source.masks),
            vertices: Arc::clone(&source.vertices),
            bundle_vertices: source.bundle_vertices.clone(),
            debug_vertices: Arc::clone(&source.debug_vertices),
            block_vertices: Arc::clone(&source.block_vertices),
            layers: None,
            drawn_blocks: None,
        }
    }
}

impl ModRenderScene {
    /// Identifies a current server contributor so frame publication preserves its anchor policy.
    pub fn is_server_contributor(&self, resources: &Arc<mod_render::retained::Resources>) -> bool {
        self.layers
            .iter()
            .flat_map(|layers| &layers.server.retained)
            .any(|server| Arc::ptr_eq(server, resources))
    }

    /// Adopts `output` unless `generation` is already applied.
    pub fn apply(&mut self, output: &RenderOutput, generation: u64) {
        let layers = self.layers.get_or_insert_default();
        if generation == layers.personal_generation {
            return;
        }
        layers.personal_generation = generation;
        layers.personal = output.clone();
        self.publish_layers();
    }

    /// Publishes changed personal content without comparing it to the merged server layer.
    pub fn apply_if_changed(&mut self, output: &RenderOutput) -> bool {
        let layers = self.layers.get_or_insert_default();
        let changed = layers.personal != *output;
        if changed {
            let generation = layers.personal_generation.wrapping_add(1);
            self.apply(output, generation);
        }
        changed
    }

    /// Publishes session-owned client-part drawing beside personal mod output.
    pub fn apply_server(&mut self, output: &RenderOutput, generation: u64) -> bool {
        let layers = self.layers.get_or_insert_default();
        if generation == layers.server_generation {
            return false;
        }
        layers.server_generation = generation;
        layers.server = output.clone();
        self.publish_layers();
        true
    }

    /// Combines both owners through the same renderer budgets and publication path.
    fn publish_layers(&mut self) {
        let layers = self.layers.as_mut().expect("publishing initialized layers");
        let output = layers.merge.merge([&layers.personal, &layers.server]);
        self.generation = self.generation.wrapping_add(1);
        self.passes = output.passes.into();
        self.retained = output.retained;
        if !Arc::ptr_eq(&layers.primitives, &output.primitives)
            || self
                .gpu_reservations
                .iter()
                .map(|r| (&r.ledger, &r.primitives))
                .ne(output
                    .gpu_reservations
                    .iter()
                    .map(|r| (&r.ledger, &r.primitives)))
        {
            layers.primitives = Arc::clone(&output.primitives);
            self.vertices = mod_render::geometry::build_partition(
                &output.primitives,
                &output.gpu_reservations,
                None,
            )
            .into();
            self.bundle_vertices = output
                .gpu_reservations
                .iter()
                .enumerate()
                .map(|(index, r)| {
                    (
                        r.ledger.clone(),
                        mod_render::geometry::build_partition(
                            &output.primitives,
                            &output.gpu_reservations,
                            Some(index),
                        )
                        .into(),
                    )
                })
                .collect();
        }
        self.gpu_reservations = output.gpu_reservations;
        self.masks = output.masks;
    }

    /// Publishes Java F3 debug line vertices (hitboxes, chunk borders).
    pub fn set_debug_vertices(&mut self, debug_vertices: Arc<[ModVertex]>) {
        if Arc::ptr_eq(&self.debug_vertices, &debug_vertices) {
            return;
        }
        self.debug_vertices = debug_vertices;
    }

    /// Adopts a packet mod's validated block highlights, drawn through world geometry.
    pub fn set_drawn_block_highlights(
        &mut self,
        blocks: &[mod_api::native_render::BlockHighlight],
    ) {
        let blocks = &blocks[..blocks.len().min(MAX_BLOCK_HIGHLIGHTS)];
        if self.drawn_blocks.as_deref().unwrap_or_default() == blocks {
            return;
        }
        self.drawn_blocks = Some(Arc::from(blocks));
        self.block_vertices = block_highlights::build_styled(
            blocks
                .iter()
                .map(|block| (block.position, block.colour, block.outline.as_ref())),
        )
        .into();
    }

    /// Drops every pass and primitive, as when a mod traps, reloads or is revoked.
    pub fn clear(&mut self) {
        if self.generation != 0
            || !self.passes.is_empty()
            || !self.masks.is_empty()
            || self.vertex_count() != 0
        {
            *self = Self::default();
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn pass_count(&self) -> usize {
        self.passes.len()
    }

    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
            + self.debug_vertices.len()
            + self.block_vertices.len()
            + self
                .bundle_vertices
                .iter()
                .map(|(_, vertices)| vertices.len())
                .sum::<usize>()
    }
}

#[cfg(test)]
mod block_highlights_tests;
#[cfg(test)]
mod layers_tests;

/// Same-frame placement and GPU inputs for retained world drawing.
pub mod retained;
