//! Routes companion color layers with their late depth mask, and closing masks after opaque draws.
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use crate::actor::gpu::ActorDrawSpan;
use render_model::{ActorDrawManifestEntry, ActorGpuInstance, ActorRenderIdentity};

/// Stores sorted draw ranges in flat storage and keeps dependent passes adjacent.
#[derive(Default)]
pub(super) struct SortedDraws {
    pub(super) indices: Vec<usize>,
    pub(super) ranges: Vec<Range<usize>>,
}

impl SortedDraws {
    /// Reuses the previous frame's storage and queues each coupled actor as one item.
    pub(super) fn prepare(&mut self, spans: &[ActorDrawSpan], manifest: &[ActorDrawManifestEntry]) {
        self.indices.clear();
        self.ranges.clear();
        let mut pairs: BTreeMap<_, Vec<usize>> = BTreeMap::new();
        for (index, span) in spans
            .iter()
            .enumerate()
            .filter(|(_, span)| super::phase::sorted(span.material, &span.raster))
        {
            if let Some(actor) = pair_owner(span, manifest) {
                pairs.entry(actor).or_default().push(index);
            } else if pairs.is_empty() {
                let start = self.indices.len();
                self.indices.push(index);
                self.ranges.push(start..start + 1);
            }
        }
        // Ordinary actors have no coupled layers. Only replay the suffix starting
        // at the first pair, whose later layers must follow it immediately.
        let Some(first) = pairs.values().map(|indices| indices[0]).min() else {
            return;
        };
        for (index, span) in spans
            .iter()
            .enumerate()
            .skip(first)
            .filter(|(_, span)| super::phase::sorted(span.material, &span.raster))
        {
            let start = self.indices.len();
            if let Some(actor) = pair_owner(span, manifest) {
                let Some(pair) = pairs.remove(&actor) else {
                    continue;
                };
                self.indices.extend(pair);
            } else {
                self.indices.push(index);
            }
            self.ranges.push(start..self.indices.len());
        }
    }
}

/// Ignores routing and shading flags when identifying a dissolve depth producer.
fn depth_producer(material: u32) -> bool {
    material & assets::EntityRenderMaterialState::KIND_MASK
        == assets::EntityRenderMaterial::DissolveDepth as u32
}

/// Whether sorted draws group this material by the full actor identity.
pub(super) fn coupled(material: u32) -> bool {
    depth_producer(material) || material & crate::actor::material::LATE_DISSOLVE_COLOR != 0
}

/// Identifies sorted depth masks and the companion color layers routed with them.
fn pair_owner(
    span: &ActorDrawSpan,
    manifest: &[ActorDrawManifestEntry],
) -> Option<ActorRenderIdentity> {
    coupled(span.material)
        .then(|| {
            manifest
                .get(span.first as usize)
                .map(|entry| owner(entry.identity))
        })
        .flatten()
}

/// Matches layers from the same published actor state independently of their draw layer.
fn owner(identity: ActorRenderIdentity) -> ActorRenderIdentity {
    ActorRenderIdentity {
        layer: 0,
        ..identity
    }
}

/// Only a closing layer or a dissolve depth producer can change any instance's route.
pub(super) fn needs_routing(entry: &ActorDrawManifestEntry, instance: &ActorGpuInstance) -> bool {
    entry.identity.layer == render_model::ACTOR_LAYER_CLOSING_MASK
        || depth_producer(instance.material)
}

/// Routes closing depth-only layers out of the opaque pass, and ahead of them the other sorted
/// layers of their actors and of `closing_mask_riders`.
/// Leaves ordinary dissolve pairs opaque and routes color with an owner's sorted depth mask.
/// The sorted draw plan keeps each marked color adjacent to its depth mask.
pub(super) fn instances(
    output: &mut [ActorGpuInstance],
    manifest: &[ActorDrawManifestEntry],
    rasters: &[render_api::render_state::RenderState],
    closing_mask_riders: &[u64],
) {
    let masked = route_closing_layers(output, manifest, rasters);
    if masked.is_empty() {
        return;
    }
    for (instance, entry) in output.iter_mut().zip(manifest) {
        let runtime_id = entry.identity.runtime_id;
        if (masked.contains(&runtime_id) || closing_mask_riders.contains(&runtime_id))
            && instance.material & crate::actor::material::CLOSING_MASK == 0
            && super::phase::sorted(
                instance.material,
                &crate::actor::material::instance_raster(rasters, instance),
            )
        {
            instance.material |= crate::actor::material::BEFORE_CLOSING_MASKS;
        }
    }
}

/// Marks closing masks and the dissolve colour layers that follow a sorted depth mask, and
/// returns the runtime ids of the actors with a closing mask.
fn route_closing_layers(
    output: &mut [ActorGpuInstance],
    manifest: &[ActorDrawManifestEntry],
    rasters: &[render_api::render_state::RenderState],
) -> BTreeSet<u64> {
    let mut masked = BTreeSet::new();
    for (instance, entry) in output.iter_mut().zip(manifest) {
        if entry.identity.layer == render_model::ACTOR_LAYER_CLOSING_MASK
            && crate::actor::material::closes_with_depth_only(
                instance.material,
                &crate::actor::material::instance_raster(rasters, instance),
            )
        {
            instance.material |= crate::actor::material::CLOSING_MASK;
            masked.insert(entry.identity.runtime_id);
        }
    }
    let late: BTreeSet<_> = output
        .iter()
        .zip(manifest)
        .filter(|(instance, _)| {
            depth_producer(instance.material)
                && super::phase::sorted(
                    instance.material,
                    &crate::actor::material::instance_raster(rasters, instance),
                )
        })
        .map(|(_, entry)| owner(entry.identity))
        .collect();
    if late.is_empty() {
        return masked;
    }
    for (instance, entry) in output.iter_mut().zip(manifest) {
        if instance.material & assets::EntityRenderMaterialState::KIND_MASK
            == assets::EntityRenderMaterial::DissolveColor as u32
            && late.contains(&owner(entry.identity))
        {
            instance.material |= crate::actor::material::LATE_DISSOLVE_COLOR;
        }
    }
    masked
}
