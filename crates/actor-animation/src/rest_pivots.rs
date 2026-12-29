//! Rest pivots and pivot-relative locator offsets read by animation scripts.

use super::*;
use render::LayerSkeleton;

/// Rest pivots of the distinct models a rig's render controllers name after its own.
///
/// Bedrock reads one skeleton, among the last distinct ones the controllers add. A worn skin takes
/// the place of the rig's own model, so when that model is last the posed skeleton answers.
///
/// Incomplete: the order within one controller isn't predictable, so authored order stands in. A
/// bone the last model lacks comes from an earlier one, where Bedrock reads 0.
#[derive(Debug)]
pub(super) struct RestPivots {
    pub(super) locators: Option<Arc<RootLocators>>,
    names: Box<[Box<str>]>,
    pivots: Box<[[f32; 3]]>,
}

/// The models a rig's render controllers draw instead of its own.
#[derive(Debug)]
pub(super) struct LayerModels {
    /// Identifies the catalog that supplied the skeletons even if a pack is replaced mid-rig.
    pub(super) catalog: std::sync::Weak<RuntimeEntityAssets>,
    /// Covers every drawable candidate and controller model.
    pub(super) bounds: Option<rig_plans::LayerBounds>,
    /// By geometry.
    pub(super) skeletons: BTreeMap<u32, Option<Arc<LayerSkeleton>>>,
    /// Relative to the selected geometry, so they change with it.
    pub(super) rest_pivots: Arc<RestPivots>,
}

type Skeleton<'a> = (&'a [RuntimeBone], &'a [Box<str>]);

impl RestPivots {
    pub(super) fn new(
        assets: &RuntimeEntityAssets,
        binding: usize,
        geometry: usize,
        own: Skeleton<'_>,
        skeletons: &[(u32, Option<Arc<LayerSkeleton>>)],
    ) -> Self {
        let geometries = &assets.render_data().geometries;
        let mut models = Vec::new();
        for layer in assets.render_layers(binding) {
            let first = layer.first_geometry as usize;
            let choices = geometries
                .get(first..first + usize::from(layer.geometry_count))
                .unwrap_or_default();
            // A controller without choices draws the rig's own model.
            if choices.is_empty() {
                models.push(own);
            }
            for choice in choices {
                let index =
                    skeletons.binary_search_by_key(&choice.geometry, |(geometry, _)| *geometry);
                if let Ok(index) = index
                    && let Some(skeleton) = &skeletons[index].1
                {
                    models.push(skeleton.rest());
                }
            }
        }
        let mut rest = Self::of(own, models);
        rest.locators = RootLocators::collect(assets, geometry);
        rest
    }

    /// Pivots of `models`, in controller order, that come after the rig's `own`.
    fn of<'a>(own: Skeleton<'a>, models: impl IntoIterator<Item = Skeleton<'a>>) -> Self {
        let mut added: Vec<Skeleton<'a>> = Vec::new();
        for model in models {
            if !added.iter().any(|earlier| same_skeleton(*earlier, model)) {
                added.push(model);
            }
        }
        let after_own = added
            .iter()
            .rev()
            .take_while(|model| !same_skeleton(**model, own));
        let mut names: Vec<Box<str>> = Vec::new();
        let mut pivots = Vec::new();
        for (bones, model_names) in after_own {
            for (bone, name) in bones.iter().zip(*model_names) {
                if !names.contains(name) {
                    names.push(name.clone());
                    pivots.push(bone.pivot);
                }
            }
        }
        Self {
            locators: None,
            names: names.into(),
            pivots: pivots.into(),
        }
    }

    /// The rest pivot of `bone`; none leaves it to the posed skeleton.
    pub(super) fn pivot(&self, bone: &str) -> Option<[f32; 3]> {
        self.names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(bone))
            .map(|index| self.pivots[index])
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.locators
            .as_deref()
            .map_or(0, RootLocators::retained_bytes)
            + size_of_val(self.names.as_ref())
            + size_of_val(self.pivots.as_ref())
            + self.names.iter().map(|name| name.len()).sum::<usize>()
    }
}

/// Immutable locator offsets shared by the root rig and equipment driven by that rig.
#[derive(Debug, PartialEq)]
pub struct RootLocators(Box<[NamedOffset]>);

type NamedOffset = (Box<str>, [f32; 3]);

impl RootLocators {
    /// Resolve inherited names through the same catalog that places effects on the actor.
    fn collect(assets: &RuntimeEntityAssets, geometry: usize) -> Option<Arc<Self>> {
        let offsets: Box<[NamedOffset]> = assets
            .geometry_locators(geometry)
            .map(|binding| {
                // The resolved pivot mirrors X and uses blocks. Locator offsets use authored pixels.
                let [x, y, z] = binding.pivot;
                let pivot = [-x, y, z];
                let offset = std::array::from_fn(|axis| {
                    binding.locator.offset[axis].get() - pivot[axis] * 16.0
                });
                (binding.locator.name.clone(), offset)
            })
            .collect();
        (!offsets.is_empty()).then(|| Arc::new(Self(offsets)))
    }

    /// Returns one authored offset in pixels, independent of the current animation pose.
    pub(super) fn offset(&self, name: &str, axis: usize) -> Option<f32> {
        let index = self
            .0
            .binary_search_by(|(key, _)| key.as_ref().cmp(name))
            .ok()?;
        self.0[index].1.get(axis).copied()
    }

    /// Includes the shared allocation, slice and owned names in the rig cache budget.
    fn retained_bytes(&self) -> usize {
        2 * size_of::<usize>()
            + size_of::<Self>()
            + size_of_val(self.0.as_ref())
            + self.0.iter().map(|(name, _)| name.len()).sum::<usize>()
    }
}

/// Whether two models share bone names, parents and pivots, in order.
fn same_skeleton((bones, names): Skeleton<'_>, (others, other_names): Skeleton<'_>) -> bool {
    names == other_names
        && bones
            .iter()
            .zip(others)
            .all(|(bone, other)| bone.parent == other.parent && bone.pivot == other.pivot)
}

#[cfg(test)]
#[path = "rest_pivots/tests.rs"]
mod tests;
