//! Immutable source keys compare content only within one artwork slot.
use render_model::ActorTexturePage;
use std::{collections::hash_map::RandomState, hash::BuildHasher};

/// Fingerprints speed up comparisons; exact source equality keeps collisions harmless.
#[derive(Clone)]
pub(super) struct TextureKey {
    page: ActorTexturePage,
    fingerprint: u64,
}

impl TextureKey {
    /// Hashes content only when a publication introduces a different source allocation.
    pub(super) fn new(page: &ActorTexturePage, hasher: &RandomState) -> Self {
        #[cfg(test)]
        super::work_tests::record_hash(page.rgba8.len());
        Self {
            page: page.clone(),
            fingerprint: hasher.hash_one((page.width, page.height, page.layers, &page.rgba8)),
        }
    }

    /// Pointer identity is safe because every key owns its immutable source allocation.
    pub(super) fn shares_pixels_with(&self, page: &ActorTexturePage) -> bool {
        self.page.width == page.width
            && self.page.height == page.height
            && self.page.layers == page.layers
            && self.page.rgba8.ptr_eq(&page.rgba8)
    }

    /// Keeps the fingerprint and adopts the new storage when a slot receives identical pixels.
    pub(super) fn adopt_pixels(&mut self, page: &ActorTexturePage) -> bool {
        if !self.matches_pixels(page) {
            return false;
        }
        self.page = page.clone();
        true
    }

    /// Material flags do not change the uploaded texels.
    fn matches_pixels(&self, page: &ActorTexturePage) -> bool {
        self.page.dimensions() == page.dimensions()
            && self.page.layers == page.layers
            && self.page.rgba8 == page.rgba8
    }

    /// Reports whether uploaded source layers cover every layer requested by a fallback.
    pub(super) fn contains_layers(&self, layers: u32) -> bool {
        self.page.layers >= layers
    }
}

impl PartialEq for TextureKey {
    /// Source dimensions and exact pixels define texture reuse independently of material flags.
    fn eq(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint && self.matches_pixels(&other.page)
    }
}
impl Eq for TextureKey {}
