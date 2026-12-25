//! Player animations a worn skin replaces, resolved against the rig's own catalog.
use assets::{EntityControllerAnimation, EntityControllerAnimationTarget, MolangSymbolKind};

use super::super::*;

/// `(alias, animation)` pairs a skin's resource patch names, in alias order.
pub(crate) type SkinAliases = Arc<[(Box<str>, Box<str>)]>;

#[derive(Debug, Default)]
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

impl ActorRigState {
    /// Clips outside the rig's authored animations that it can still play.
    pub(crate) fn dependency_clips(&self, assets: &RuntimeEntityAssets) -> Vec<usize> {
        let mut clips = server_animation::dependency_clips(
            assets,
            self.geometry_binding,
            &self.server_animations,
        );
        clips.extend(self.skin_clips.clips.iter().map(|&(_, clip)| clip as usize));
        clips
    }

    /// Resolves the worn skin's animations once per skin and rig geometry, before evaluation.
    pub(crate) fn bind_skin_clips(
        &mut self,
        assets: &RuntimeEntityAssets,
        layout: &VariableLayout,
    ) {
        if self.skin_clips.bound == Some(self.geometry_binding) {
            return;
        }
        self.skin_clips.bound = Some(self.geometry_binding);
        let clips = self.skin_clips.resolve(assets, self.geometry_binding);
        if clips.is_empty() && self.skin_clips.clips.is_empty() {
            return;
        }
        self.skin_clips.clips = clips;
        if self.motion_sampling.is_some() {
            self.motion_sampling = Some(layout.motion_plan(
                assets,
                self.rig_binding,
                self.geometry_binding,
                &self.controllers,
                &self.dependency_clips(assets),
            ));
        }
    }
}

#[cfg(test)]
#[path = "clips_tests.rs"]
mod tests;
