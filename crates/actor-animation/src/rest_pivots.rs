//! The rest pivots `query.get_default_bone_pivot` reads.

use super::*;
use render::LayerSkeleton;

/// Rest pivots of the models a rig's render controllers draw instead of its own. Vanilla keeps one
/// skeleton per distinct model, in controller order, and reads one of the last it added, whichever
/// model draws. Which one within a controller follows its hash table, so the latest model that has
/// the bone answers here.
#[derive(Debug)]
pub(super) struct RestPivots {
    names: Box<[Box<str>]>,
    pivots: Box<[[f32; 3]]>,
}

/// The models a rig's render controllers draw instead of its own.
#[derive(Debug)]
pub(super) struct LayerModels {
    /// By geometry.
    pub(super) skeletons: BTreeMap<u32, Option<Arc<LayerSkeleton>>>,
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
        let layers = assets.render_layers(binding).iter().flat_map(|layer| {
            let first = layer.first_geometry as usize;
            geometries
                .get(first..first + usize::from(layer.geometry_count))
                .unwrap_or_default()
        });
        let models = layers.filter_map(|choice| {
            let index = skeletons
                .binary_search_by_key(&choice.geometry, |(geometry, _)| *geometry)
                .ok()?;
            skeletons[index].1.as_deref().map(LayerSkeleton::rest)
        });
        Self::of(own, models)
    }

    /// Pivots of `models`, in controller order, past the rig's `own`.
    fn of<'a>(own: Skeleton<'a>, models: impl Iterator<Item = Skeleton<'a>>) -> Self {
        let mut added = vec![own];
        for model in models {
            if !added.iter().any(|earlier| same_skeleton(*earlier, model)) {
                added.push(model);
            }
        }
        let mut names: Vec<Box<str>> = Vec::new();
        let mut pivots = Vec::new();
        for (bones, model_names) in added[1..].iter().rev() {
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

    /// The rest pivot of `bone`; none when only the rig's own model can have it.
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
