//! Player animations a worn skin replaces, resolved against the rig's own catalog.
use assets::{EntityControllerAnimation, EntityControllerAnimationTarget, MolangSymbolKind};

use super::super::*;

/// `(alias, animation)` pairs a skin's resource patch names, in alias order.
pub(crate) type SkinAliases = Arc<[(Box<str>, Box<str>)]>;

#[derive(Clone, Debug, Default)]
pub(crate) struct SkinClips {
    aliases: SkinAliases,
    /// Rig geometry `clips` fit; absent until the next evaluation after a skin change.
    bound: Option<usize>,
    /// `(alias symbol, clip)` in symbol order.
    clips: Box<[(u32, u32)]>,
}

impl SkinClips {
    /// Takes a new skin's aliases. The completed tick keeps its clips until the next `bind`.
    pub(super) fn wear(&mut self, aliases: SkinAliases) {
        self.aliases = aliases;
        self.bound = None;
    }

    /// Resolves the skin's clips once per skin and rig `geometry`. Returns whether the rig's motion
    /// plan has to take in the result.
    pub(super) fn bind(&mut self, assets: &RuntimeEntityAssets, geometry: usize) -> bool {
        if self.bound == Some(geometry) {
            return false;
        }
        self.bound = Some(geometry);
        let clips = self.resolve(assets, geometry);
        let changed = !clips.is_empty() || !self.clips.is_empty();
        self.clips = clips;
        changed
    }

    /// A newly worn alias table must update the live motion plan before detached sampling.
    pub(crate) fn bound_to(&self, geometry: usize) -> bool {
        self.bound == Some(geometry)
    }

    /// Every clip the skin can play.
    pub(super) fn indices(&self) -> impl Iterator<Item = usize> {
        self.clips.iter().map(|&(_, clip)| clip as usize)
    }

    /// The skin's clip for `alias`, which hides whatever the player definition gave that name.
    pub(crate) fn clip(&self, alias: Option<u32>) -> Option<u32> {
        if self.clips.is_empty() {
            return None;
        }
        let alias = alias?;
        self.clips
            .binary_search_by_key(&alias, |&(name, _)| name)
            .ok()
            .map(|index| self.clips[index].1)
    }

    /// What a controller state plays for `animation` on this skin.
    pub(crate) fn target(
        &self,
        animation: &EntityControllerAnimation,
    ) -> EntityControllerAnimationTarget {
        self.clip(animation.alias)
            .map_or(animation.target, EntityControllerAnimationTarget::Clip)
    }

    /// Finds the catalog's clips; an alias or animation it does not know changes nothing.
    fn resolve(&self, assets: &RuntimeEntityAssets, geometry: usize) -> Box<[(u32, u32)]> {
        let Some(geometry) = assets.rig_geometries().get(geometry) else {
            return Box::default();
        };
        if self.aliases.is_empty() {
            return Box::default();
        }
        assets
            .molang_symbols()
            .iter()
            .enumerate()
            .filter(|(_, symbol)| symbol.kind == MolangSymbolKind::Name)
            .filter_map(|(name, symbol)| {
                let index = self
                    .aliases
                    .binary_search_by(|(alias, _)| alias.as_ref().cmp(symbol.identifier.as_ref()))
                    .ok()?;
                let clip =
                    assets.named_animation_clip(&self.aliases[index].1, geometry.geometry)?;
                Some((name as u32, clip))
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "clips_tests.rs"]
mod tests;
