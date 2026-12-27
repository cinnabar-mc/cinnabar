//! The rest pivots `query.get_default_bone_pivot` reads.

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
        Self::of(own, models)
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
        size_of_val(self.names.as_ref())
            + size_of_val(self.pivots.as_ref())
            + self.names.iter().map(|name| name.len()).sum::<usize>()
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
