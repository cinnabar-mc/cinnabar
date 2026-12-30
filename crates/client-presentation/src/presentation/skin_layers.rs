//! Actor skin layers and shield decoration share recoverable texture residency.

use std::{collections::VecDeque, sync::Arc};

use bevy::platform::collections::{HashMap, HashSet};

use actor_animation::ActorRigSnapshot;
use render_model::ActorRigGeometry;
use render_model::{
    ACTOR_LAYER_BODY, ACTOR_LAYER_SKIN_BASE, ActorArtworkLocation, ActorArtworkPages,
    ActorRigRoute, ActorRigSubmission, EquipmentRaster,
};

use super::{
    actors::ActorPresentationBatch, entity_layers::LayerPoseCache, skin_rig::SkinRigCache,
};

const _: () = assert!(ACTOR_LAYER_SKIN_BASE > super::cape::ACTOR_LAYER_CAPE);

/// Whether an instance belongs to a player's animated skin, rather than equipment.
pub fn is_skin_layer(layer: u8) -> bool {
    (ACTOR_LAYER_SKIN_BASE..ACTOR_LAYER_SKIN_BASE + render_api::MAX_SKIN_ANIMATION_LAYERS as u8)
        .contains(&layer)
}

/// One full rendered crowd's animation images may remain resident between views.
const MAX_RESIDENT_SKIN_IMAGES: usize =
    render_model::MAX_RENDERED_PLAYERS * render_api::MAX_SKIN_ANIMATION_LAYERS;

/// Actor layer pages and converted skin poses retained for the selected artwork base.
#[derive(Default)]
pub struct ActorLayerCache {
    base: Option<ActorArtworkPages>,
    packed: bool,
    frame: u64,
    recency: render_model::FrameSlotRecency,
    rasters: Vec<EquipmentRaster>,
    desired: Vec<EquipmentRaster>,
    desired_index: HashSet<ImageKey>,
    image_index: HashMap<ImageKey, usize>,
    locations: Vec<Option<ActorArtworkLocation>>,
    pages: Option<ActorArtworkPages>,
    /// Vacated layers of packed pages whose other images are still resident.
    vacant: HashMap<(u16, u16), Vec<ActorArtworkLocation>>,
    poses: LayerPoseCache,
    assembled: HashMap<(u64, u8), SkinLayer>,
    /// Indices into this frame's body list that need a second pass after image admission.
    animated_bodies: Vec<usize>,
    extras: Vec<ActorRigSubmission>,
    decorations: Vec<(usize, EquipmentRaster, render_model::EntityRigId)>,
}

/// An animated layer shares the current body's style, but owns a separate skeleton and masks.
struct SkinLayer {
    frame: u64,
    rig: render_model::EntityRigId,
    sources: [Arc<[actor_animation::BoneTransform]>; 2],
    hidden: Arc<[u32]>,
    poses: [Arc<[render_model::RenderBoneTransform]>; 2],
}

/// Keys are valid while their corresponding retained raster owns the immutable allocation.
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct ImageKey {
    address: usize,
    width: u16,
    height: u16,
}

impl ImageKey {
    /// Preserves the cache's existing pointer-and-dimensions equality exactly.
    fn new(raster: &EquipmentRaster) -> Self {
        Self {
            address: raster.rgba8.as_ptr() as usize,
            width: raster.width,
            height: raster.height,
        }
    }
}

/// Keeps source dimensions exact when an animation image fits the artwork page format.
fn image_raster(image: &render_api::SkinAnimation) -> Option<EquipmentRaster> {
    Some(EquipmentRaster {
        width: u16::try_from(image.width).ok()?,
        height: u16::try_from(image.height).ok()?,
        rgba8: Arc::clone(&image.rgba8),
    })
}

impl ActorLayerCache {
    /// Retains the first occurrence of each immutable source image in draw order.
    fn retain_image(&mut self, raster: EquipmentRaster) {
        if raster.width == 0
            || raster.height == 0
            || raster.rgba8.len() != usize::from(raster.width) * usize::from(raster.height) * 4
        {
            return;
        }
        #[cfg(test)]
        tests::record_probe();
        // The desired vector may be cleared by the next frame before its index is reused.
        if self.desired.is_empty() {
            self.desired_index.clear();
        }
        if self.desired_index.insert(ImageKey::new(&raster)) {
            self.desired.push(raster);
        }
    }

    /// Resolves one retained source to its published artwork location.
    fn image_location(&self, raster: &EquipmentRaster) -> Option<ActorArtworkLocation> {
        #[cfg(test)]
        tests::record_probe();
        self.image_index
            .get(&ImageKey::new(raster))
            .and_then(|index| self.locations[*index])
    }

    /// Retains bounded immutable page slots across camera turns and empty views.
    /// Only new sources hash pixels; a full cache replaces slots that are no longer visible.
    fn update_pages(&mut self, base: &ActorArtworkPages) -> Option<ActorArtworkPages> {
        let base_changed = self
            .base
            .as_ref()
            .is_none_or(|old| !old.shares_storage_with(base));
        let had_pages = self.pages.is_some();
        if base_changed {
            self.clear_pages();
            self.assembled.clear();
            self.base = Some(base.clone());
        }
        self.frame = self.frame.wrapping_add(1);
        let mut missing = false;
        for raster in &self.desired {
            if let Some(slot) = self.image_index.get(&ImageKey::new(raster)) {
                self.recency.touch(*slot, self.frame);
            } else {
                missing = true;
            }
        }
        if !missing {
            return (base_changed && had_pages).then(|| base.clone());
        }
        if self.packed {
            return Some(
                self.update_packed()
                    .unwrap_or_else(|| self.pack_visible(base)),
            );
        }
        let mut updates = Vec::new();
        for raster in &self.desired {
            if self.image_index.contains_key(&ImageKey::new(raster)) {
                continue;
            }
            let slot = if self.rasters.len() < MAX_RESIDENT_SKIN_IMAGES {
                self.rasters.push(raster.clone());
                self.locations.push(None);
                self.rasters.len() - 1
            } else if let Some(slot) = self.recency.oldest_unused(self.frame) {
                self.rasters[slot] = raster.clone();
                slot
            } else {
                return Some(self.pack_visible(base));
            };
            self.recency.touch(slot, self.frame);
            updates.push((base.pages().len() + slot, raster.clone()));
        }
        let bytes = base
            .pages()
            .iter()
            .map(|page| page.rgba8.len())
            .sum::<usize>()
            + render_model::PLAYER_SKIN_BUDGET_BYTES
            + self
                .rasters
                .iter()
                .map(|raster| raster.rgba8.len())
                .sum::<usize>();
        // Preserve grouped admission and its downscaling when retained slots cannot fit.
        if bytes > render_model::MAX_ACTOR_GPU_PIXEL_BYTES
            || base.pages().len() + self.rasters.len() >= render_model::MAX_ACTOR_TEXTURE_PAGES
        {
            return Some(self.pack_visible(base));
        }
        let previous = self.pages.take().unwrap_or_else(|| base.clone());
        let (pages, locations) = previous.with_equipment_raster_page_updates(&updates);
        if locations.iter().any(Option::is_none) {
            return Some(self.pack_visible(base));
        }
        for ((page, _), location) in updates.into_iter().zip(locations) {
            self.locations[page - base.pages().len()] = location;
        }
        self.index_images();
        self.pages = Some(pages.clone());
        Some(pages)
    }

    /// Only exact, fully admitted groups can retain extra layers without lowering visible quality.
    fn update_packed(&mut self) -> Option<ActorArtworkPages> {
        let previous = self.pages.as_ref()?;
        let mut tails = HashMap::<_, _>::default();
        for (raster, location) in self.rasters.iter().zip(&self.locations) {
            let mut location = (*location)?;
            let page = &previous.pages()[usize::from(location.page()) - 1];
            let size = (raster.width, raster.height);
            if page.dimensions() != size {
                return None;
            }
            if (page.layers as usize) < page.equipment_layer_capacity() {
                location.layer = page.layers;
                tails.insert(size, (location, page.equipment_layer_capacity()));
            }
        }
        let mut cold = HashMap::<_, VecDeque<usize>>::default();
        for slot in self.recency.unused(self.frame) {
            let image = &self.rasters[slot];
            cold.entry((image.width, image.height))
                .or_default()
                .push_back(slot);
        }
        let mut bytes = previous
            .pages()
            .iter()
            .fold(render_model::PLAYER_SKIN_BUDGET_BYTES, |sum, page| {
                sum + page.rgba8.len()
            });
        let mut updates = Vec::new();
        let mut arrivals = Vec::new();
        for image in &self.desired {
            if self.image_index.contains_key(&ImageKey::new(image)) {
                continue;
            }
            let size = (image.width, image.height);
            let location = if self.rasters.len() < MAX_RESIDENT_SKIN_IMAGES.max(self.desired.len())
                && bytes + image.rgba8.len() <= render_model::MAX_ACTOR_GPU_PIXEL_BYTES
                && let Some((tail, capacity)) = tails.get_mut(&size)
                && (tail.layer as usize) < *capacity
            {
                let location = *tail;
                tail.layer += 1;
                bytes += image.rgba8.len();
                self.rasters.push(image.clone());
                self.locations.push(Some(location));
                self.recency.touch(self.rasters.len() - 1, self.frame);
                location
            } else if let Some(slot) = cold.get_mut(&size).and_then(VecDeque::pop_front) {
                self.rasters[slot] = image.clone();
                self.recency.touch(slot, self.frame);
                self.locations[slot]?
            } else {
                arrivals.push(image.clone());
                continue;
            };
            updates.push((location, image.clone()));
        }
        // Reserve same-size replacements first. Only a new group can displace another size.
        let mut new_pages = Vec::new();
        let mut new_slots = Vec::new();
        let mut replacements = Vec::new();
        for image in arrivals {
            let size = (image.width, image.height);
            let slot = if self.rasters.len() < MAX_RESIDENT_SKIN_IMAGES.max(self.desired.len()) {
                self.rasters.push(image.clone());
                self.locations.push(None);
                self.rasters.len() - 1
            } else {
                let slot = self.recency.oldest_unused(self.frame)?;
                let old = std::mem::replace(&mut self.rasters[slot], image.clone());
                let location = self.locations[slot].take()?;
                let page = usize::from(location.page()) - 1;
                if previous.pages()[page].layers == 1
                    && !tails
                        .get(&(old.width, old.height))
                        .is_some_and(|(tail, _)| tail.page() == location.page() && tail.layer() > 1)
                {
                    replacements.push((page, image));
                    self.locations[slot] = Some(location);
                    self.recency.touch(slot, self.frame);
                    continue;
                }
                self.vacant
                    .entry((old.width, old.height))
                    .or_default()
                    .push(location);
                slot
            };
            self.recency.touch(slot, self.frame);
            if let Some(location) = self.vacant.get_mut(&size).and_then(Vec::pop) {
                self.locations[slot] = Some(location);
                updates.push((location, image));
            } else {
                new_slots.push(slot);
                new_pages.push(image);
            }
        }
        let mut pages = previous.clone().with_equipment_layer_updates(&updates)?;
        if !replacements.is_empty() {
            let (changed, locations) = pages.with_equipment_raster_page_updates(&replacements);
            if locations.iter().any(Option::is_none) {
                return None;
            }
            pages = changed;
        }
        if !new_pages.is_empty() {
            let (changed, locations) = pages.with_equipment_rasters(&new_pages);
            for (slot, location) in new_slots.into_iter().zip(locations) {
                let location = location?;
                let image = &self.rasters[slot];
                if changed.pages()[usize::from(location.page()) - 1].dimensions()
                    != (image.width, image.height)
                {
                    return None;
                }
                self.locations[slot] = Some(location);
            }
            pages = changed;
        }
        self.index_images();
        self.pages = Some(pages.clone());
        Some(pages)
    }

    /// Drops the old base's page slots without discarding this frame's selected images.
    fn clear_pages(&mut self) {
        self.rasters.clear();
        self.image_index.clear();
        self.locations.clear();
        self.vacant.clear();
        self.recency = Default::default();
        self.pages = None;
        self.packed = false;
    }

    /// Rebuilds the pointer index after page slots have been appended or reused.
    fn index_images(&mut self) {
        self.image_index.clear();
        self.image_index.extend(
            self.rasters
                .iter()
                .enumerate()
                .map(|(index, image)| (ImageKey::new(image), index)),
        );
    }

    /// Uses the existing grouped budget policy when exact single-layer residency cannot fit.
    fn pack_visible(&mut self, base: &ActorArtworkPages) -> ActorArtworkPages {
        self.rasters.clone_from(&self.desired);
        self.vacant.clear();
        self.recency = Default::default();
        for slot in 0..self.rasters.len() {
            self.recency.touch(slot, self.frame);
        }
        let (pages, locations) = base.clone().with_equipment_rasters(&self.rasters);
        self.locations = locations;
        self.index_images();
        self.pages = Some(pages.clone());
        self.packed = true;
        pages
    }

    /// Appends skin layers using their own mesh/poses and the body's placement and lighting.
    pub fn apply<'a>(
        &mut self,
        batch: &mut ActorPresentationBatch,
        base: &ActorArtworkPages,
        rig_of: impl Fn(u64) -> Option<ActorRigSnapshot<'a>>,
        rigs: &mut SkinRigCache,
        register: impl FnMut(ActorRigGeometry),
        decoration_of: impl FnMut(
            &mut ActorRigSubmission,
            Option<ActorArtworkLocation>,
        ) -> Option<(EquipmentRaster, render_model::EntityRigId)>,
    ) -> Option<ActorArtworkPages> {
        let count = batch.submissions.len();
        self.apply_indexed(
            batch,
            base,
            (count, 0..count),
            rig_of,
            rigs,
            register,
            decoration_of,
        )
    }

    /// Indices whose composed images could not be placed during the last application.
    pub(crate) fn unplaced_decorations(&self) -> impl Iterator<Item = usize> + '_ {
        self.decorations.iter().map(|(index, ..)| *index)
    }

    /// The publisher knows which prefix contains bodies and which equipment needs artwork.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_indexed<'a>(
        &mut self,
        batch: &mut ActorPresentationBatch,
        base: &ActorArtworkPages,
        (body_count, decorations): (usize, impl Iterator<Item = usize>),
        rig_of: impl Fn(u64) -> Option<ActorRigSnapshot<'a>>,
        rigs: &mut SkinRigCache,
        mut register: impl FnMut(ActorRigGeometry),
        mut decoration_of: impl FnMut(
            &mut ActorRigSubmission,
            Option<ActorArtworkLocation>,
        ) -> Option<(EquipmentRaster, render_model::EntityRigId)>,
    ) -> Option<ActorArtworkPages> {
        self.desired.clear();
        self.decorations.clear();
        self.animated_bodies.clear();
        self.poses.begin_frame();
        for index in decorations {
            let draw = &mut batch.submissions[index];
            let location = batch.artwork.at(index, draw.input.identity);
            if let Some((raster, rig)) = decoration_of(draw, location) {
                self.retain_image(raster.clone());
                self.decorations.push((index, raster, rig));
            }
        }
        for (index, body) in batch.submissions[..body_count].iter().enumerate() {
            if body.input.identity.layer != ACTOR_LAYER_BODY || body.route == ActorRigRoute::NoDraw
            {
                continue;
            }
            let Some(rig) = rig_of(body.input.identity.runtime_id) else {
                continue;
            };
            if rig.skin_layers.is_empty() {
                continue;
            }
            self.animated_bodies.push(index);
            for layer in rig.skin_layers {
                let Some(raster) = image_raster(&layer.image) else {
                    continue;
                };
                self.retain_image(raster);
            }
        }
        let changed = self.update_pages(base);
        let mut decorations = std::mem::take(&mut self.decorations);
        decorations.retain(|(index, raster, rig)| {
            if let Some(location) = self.image_location(raster)
                && let Some(draw) = batch.submissions.get_mut(*index)
            {
                draw.texture_layer = location.layer();
                draw.input.rig = *rig;
                batch
                    .artwork
                    .set(*index, draw.input.identity, Some(location));
                return false;
            }
            true
        });
        self.decorations = decorations;
        for &index in &self.animated_bodies {
            let body = &batch.submissions[index];
            let Some(rig) = rig_of(body.input.identity.runtime_id) else {
                continue;
            };
            for layer in rig.skin_layers {
                let Some(raster) = image_raster(&layer.image) else {
                    continue;
                };
                let Some(location) = self.image_location(&raster) else {
                    continue;
                };
                let id = ACTOR_LAYER_SKIN_BASE + layer.image.kind.slot() as u8;
                let key = (body.input.identity.runtime_id, id);
                let (geometry, poses) = if let Some(entry) = self.assembled.get_mut(&key)
                    && Arc::ptr_eq(&entry.sources[0], &layer.previous)
                    && Arc::ptr_eq(&entry.sources[1], &layer.current)
                    && Arc::ptr_eq(&entry.hidden, &layer.hidden_bones)
                    && rigs.touch(entry.rig, &layer.geometry)
                {
                    entry.frame = self.frame;
                    (entry.rig, entry.poses.clone())
                } else {
                    let Some(geometry) =
                        rigs.rig(&layer.geometry, layer.mesh.as_ref(), &mut register)
                    else {
                        continue;
                    };
                    let (Some(previous), Some(current)) = (
                        self.poses.convert(&layer.previous),
                        self.poses.convert(&layer.current),
                    ) else {
                        continue;
                    };
                    let poses = [previous, current].map(|pose| {
                        if layer.hidden_bones.is_empty() {
                            pose
                        } else {
                            self.poses.hide(&pose, &layer.hidden_bones)
                        }
                    });
                    self.assembled.insert(
                        key,
                        SkinLayer {
                            frame: self.frame,
                            rig: geometry,
                            sources: [Arc::clone(&layer.previous), Arc::clone(&layer.current)],
                            hidden: Arc::clone(&layer.hidden_bones),
                            poses: poses.clone(),
                        },
                    );
                    (geometry, poses)
                };
                let mut submission = super::actors::attached_layer(body, geometry, id, poses);
                submission.route = ActorRigRoute::Compiled;
                submission.texture_layer = location.layer();
                submission.uv_anim = layer.uv_anim;
                batch
                    .artwork
                    .push(submission.input.identity, Some(location));
                self.extras.push(submission);
            }
        }
        self.assembled.retain(|_, entry| entry.frame == self.frame);
        batch.submissions.append(&mut self.extras);
        changed
    }
}

#[cfg(test)]
#[path = "skin_layers_tests.rs"]
mod tests;
