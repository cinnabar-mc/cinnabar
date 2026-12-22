//! Lets placed items keep their resolved model while neither their artwork nor the cache changes.

use super::ModelCache;
use render_model::StaticItemPlacement;
use std::sync::Arc;

/// The artwork inputs one placement resolved from, and the slot they selected.
struct Resolved {
    identifier: Arc<str>,
    metadata: u32,
    potted_block: Option<u32>,
    carried_block: Option<assets::BlockVisualId>,
    allow_block_models: bool,
    model: u32,
}

impl Resolved {
    /// Shields and trims draw pack sources that load without a new cache revision, so they are
    /// resolved every frame.
    fn new(placement: &StaticItemPlacement, model: u32) -> Option<Self> {
        (placement.trim.is_none()
            && placement.shield_pattern.is_none()
            && placement.identifier.as_ref() != assets::gui_item::SHIELD_IDENTIFIER)
            .then(|| Self {
                identifier: Arc::clone(&placement.identifier),
                metadata: placement.metadata,
                potted_block: placement.potted_block,
                carried_block: placement.carried_block,
                allow_block_models: placement.allow_block_models,
                model,
            })
    }

    fn matches(&self, placement: &StaticItemPlacement) -> bool {
        placement.trim.is_none()
            && placement.shield_pattern.is_none()
            && self.metadata == placement.metadata
            && self.potted_block == placement.potted_block
            && self.carried_block == placement.carried_block
            && self.allow_block_models == placement.allow_block_models
            && self.identifier == placement.identifier
    }
}

/// Resolved models by placement index. Slots, session artwork and block assets all change the
/// cache revision, which discards every entry.
#[derive(Default)]
pub(super) struct PlacedModels {
    revision: u64,
    entries: Vec<Option<Resolved>>,
    #[cfg(test)]
    pub(super) resolutions: usize,
}

impl PlacedModels {
    /// Prepares to resolve `count` placements against the cache's current revision.
    pub(super) fn begin(&mut self, cache: &ModelCache, count: usize) {
        if self.revision != cache.revision {
            self.revision = cache.revision;
            self.entries.clear();
        }
        self.entries.resize_with(count, || None);
    }

    /// The model of `placement` at `index`, calling `resolve` only when its artwork is new or the
    /// cache is weighing which artwork fits.
    pub(super) fn model(
        &mut self,
        cache: &mut ModelCache,
        index: usize,
        placement: &StaticItemPlacement,
        resolve: impl FnOnce(&mut ModelCache) -> Option<u32>,
    ) -> Option<u32> {
        if let Some(resolved) = &self.entries[index]
            && resolved.matches(placement)
            && let Some(model) = cache.readmit(resolved.model)
        {
            return Some(model);
        }
        #[cfg(test)]
        {
            self.resolutions += 1;
        }
        let model = resolve(cache);
        self.entries[index] = model
            .filter(|_| cache.is_settling())
            .and_then(|model| Resolved::new(placement, model));
        model
    }
}
