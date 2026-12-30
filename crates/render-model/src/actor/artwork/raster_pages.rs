//! Immutable page updates preserve storage for untouched artwork.
use super::page_budget::within_page_budget;
use super::*;

/// Adds the immutable source's exact pixel bytes to its content digest.
pub(super) fn hash_pixels(hasher: &mut Sha256, pixels: &[u8]) {
    #[cfg(test)]
    super::raster_page_tests::record_hashed_bytes(pixels.len());
    hasher.update(pixels);
}

impl ActorTexturePage {
    /// Maximum layers of this size in an ordinary equipment array.
    pub fn equipment_layer_capacity(&self) -> usize {
        page_budget::page_layers(self.width, self.height)
    }
}

impl ActorArtworkPages {
    /// A previous texture at this zero-based page index can show another actor's layer.
    pub fn requires_current_pixels(&self, index: usize) -> bool {
        self.reassigned_pages.contains(&index)
    }

    /// Replaces or appends exact layers on owned equipment pages. A layout or budget mismatch
    /// rejects the whole batch so the caller can use grouped admission.
    #[must_use]
    pub fn with_equipment_layer_updates(
        mut self,
        updates: &[(ActorArtworkLocation, EquipmentRaster)],
    ) -> Option<Self> {
        if updates.is_empty() {
            return Some(self);
        }
        let mut bytes = self
            .pages
            .iter()
            .fold(player_page_bytes(), |sum, page| sum + page.rgba8.len());
        let mut changed = BTreeMap::<usize, Vec<Arc<[u8]>>>::new();
        let mut hasher = Sha256::new();
        hasher.update(self.identity);
        hasher.update(b"equipment-layer-updates-v1");
        for (location, raster) in updates {
            let id = location.page;
            let index = usize::from(id.checked_sub(1)?);
            let page = self.pages.get(index)?;
            let size = usize::from(raster.width) * usize::from(raster.height) * 4;
            if size == 0
                || raster.rgba8.len() != size
                || page.dimensions() != (raster.width, raster.height)
                || page.multitexture
                || !self.equipment.contains(&(id, 0))
                || page.rgba8.parts().len() != page.layers as usize
            {
                return None;
            }
            let layers = changed
                .entry(index)
                .or_insert_with(|| page.rgba8.parts().to_vec());
            let layer = location.layer as usize;
            if layer == layers.len() {
                bytes = bytes.checked_add(size)?;
                if layer >= page.equipment_layer_capacity()
                    || !within_page_budget(self.pages.len(), bytes)
                {
                    return None;
                }
                layers.push(Arc::clone(&raster.rgba8));
                Arc::make_mut(&mut self.equipment).insert((id, location.layer));
            } else {
                if self.has_sheet_animations() {
                    Arc::make_mut(&mut self.sheet_animations).remove(&(id, location.layer));
                }
                *layers.get_mut(layer)? = Arc::clone(&raster.rgba8);
                if !self.reassigned_pages.contains(&index) {
                    Arc::make_mut(&mut self.reassigned_pages).insert(index);
                }
            }
            hasher.update(id.to_le_bytes());
            hasher.update(location.layer.to_le_bytes());
            hasher.update(raster.width.to_le_bytes());
            hasher.update(raster.height.to_le_bytes());
            hash_pixels(&mut hasher, &raster.rgba8);
        }
        let mut pages = self.pages.to_vec();
        for (index, layers) in changed {
            pages[index].layers = layers.len() as u32;
            pages[index].rgba8 = PagePixels::from_owned_layers(layers);
        }
        self.identity = hasher.finalize().into();
        self.replace_pages(pages, &[]);
        Some(self)
    }

    /// Updates owned single-layer equipment pages at zero-based generic-page indices.
    /// An index at the end appends a page; existing entity and multilayer pages are protected.
    /// Invalid or over-budget rasters return no location and leave their slot unchanged.
    /// Call `with_equipment_rasters` when grouped, downscaled admission is required instead.
    #[must_use]
    pub fn with_equipment_raster_page_updates(
        mut self,
        updates: &[(usize, EquipmentRaster)],
    ) -> (Self, Vec<Option<ActorArtworkLocation>>) {
        let mut pages = self.pages.to_vec();
        let mut equipment = (*self.equipment).clone();
        let mut bytes = pages
            .iter()
            .fold(player_page_bytes(), |sum, page| sum + page.rgba8.len());
        let mut hasher = Sha256::new();
        hasher.update(self.identity);
        hasher.update(b"equipment-raster-page-updates-v1");
        let mut locations = Vec::with_capacity(updates.len());
        let mut changed = false;
        for (index, raster) in updates {
            let Some(page_id) = index
                .checked_add(1)
                .and_then(|id| ActorArtworkPageId::try_from(id).ok())
            else {
                locations.push(None);
                continue;
            };
            let replacement = pages.get(*index);
            let owned = replacement
                .is_none_or(|page| page.layers == 1 && equipment.contains(&(page_id, 0)));
            let next_bytes = bytes
                .saturating_sub(replacement.map_or(0, |page| page.rgba8.len()))
                .saturating_add(raster.rgba8.len());
            if *index > pages.len()
                || !owned
                || raster.width == 0
                || raster.height == 0
                || raster.rgba8.len() != usize::from(raster.width) * usize::from(raster.height) * 4
                || !within_page_budget(pages.len().max(index + 1), next_bytes)
            {
                locations.push(None);
                continue;
            }
            let page = ActorTexturePage {
                width: raster.width,
                height: raster.height,
                layers: 1,
                rgba8: Arc::clone(&raster.rgba8).into(),
                multitexture: false,
            };
            hasher.update(page_id.to_le_bytes());
            hasher.update(page.width.to_le_bytes());
            hasher.update(page.height.to_le_bytes());
            hash_pixels(&mut hasher, &raster.rgba8);
            if *index == pages.len() {
                pages.push(page);
            } else {
                if self.has_sheet_animations() {
                    Arc::make_mut(&mut self.sheet_animations).remove(&(page_id, 0));
                }
                pages[*index] = page;
            }
            equipment.insert((page_id, 0));
            locations.push(Some(ActorArtworkLocation {
                page: page_id,
                layer: 0,
                pose_mode: assets::ActorPoseMode::CompiledLiteral,
                multitexture: None,
            }));
            bytes = next_bytes;
            changed = true;
        }
        if changed {
            self.identity = hasher.finalize().into();
            self.replace_pages(pages, &[]);
            self.equipment = Arc::new(equipment);
        }
        (self, locations)
    }
}
