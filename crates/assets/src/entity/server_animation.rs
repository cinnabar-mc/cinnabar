use super::{EntityAssetKind, RuntimeEntityAssets};

impl RuntimeEntityAssets {
    /// Resolves an entity alias before the pack's globally named server-selected clips.
    #[must_use]
    pub fn server_animation_clip(&self, binding: usize, identifier: &str) -> Option<u32> {
        let geometry = self.rig_geometries().get(binding)?;
        let first = geometry.first_animation as usize;
        let end = first.checked_add(geometry.animation_count as usize)?;
        if let Some(alias) = self
            .rig_animations()
            .get(first..end)?
            .iter()
            .find(|binding| {
                self.molang_symbols()
                    .get(binding.name as usize)
                    .is_some_and(|name| name.identifier.as_ref() == identifier)
            })
        {
            return Some(alias.clip);
        }
        self.named_animation_clip(identifier, geometry.geometry)
    }

    /// The pack's animation `identifier`, compiled for `geometry` or bound to its bones by name.
    #[must_use]
    pub fn named_animation_clip(&self, identifier: &str, geometry: u32) -> Option<u32> {
        let kind = EntityAssetKind::Animation;
        let first = self.symbols().partition_point(|symbol| {
            (symbol.kind, symbol.identifier.as_ref()) < (kind, identifier)
        });
        let count = self.symbol_candidates(kind, identifier).len();
        (first..first + count).find_map(|symbol| self.clip_for_geometry(symbol as u32, geometry))
    }
}
