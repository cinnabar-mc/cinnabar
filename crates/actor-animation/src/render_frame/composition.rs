//! Composition results retained independently for each geometry and tick endpoint.
use super::*;

#[derive(Debug, Default)]
pub(crate) struct Compositions {
    poses: BTreeMap<(Option<u32>, bool), ComposedPose>,
}

/// One geometry endpoint's local channels and the matrices they produced.
#[derive(Debug, Default)]
struct ComposedPose {
    local: Vec<pose::LocalDelta>,
    model: Option<Arc<[BoneTransform]>>,
}

impl Compositions {
    /// Compose into the retained allocation only after its last reader has let go.
    pub(super) fn body(
        &mut self,
        state: &ActorRigState,
        previous: bool,
        local: &[pose::LocalDelta],
    ) -> Option<Arc<[BoneTransform]>> {
        let count = state.posed_bones().len();
        self.compose(None, previous, count, local, |old| {
            if let Some(mut model) = old
                && model.len() == count
                && let Some(output) = Arc::get_mut(&mut model)
            {
                state.compose_into(local, output)?;
                return Some(model);
            }
            let mut model: Arc<[BoneTransform]> =
                std::iter::repeat_n(BoneTransform::default(), count).collect();
            state.compose_into(local, Arc::get_mut(&mut model)?)?;
            Some(model)
        })
    }

    /// Avoids reconstructing matrices when sampled local channels are identical.
    pub(crate) fn compose(
        &mut self,
        geometry: Option<u32>,
        previous: bool,
        count: usize,
        local: &[pose::LocalDelta],
        compose: impl FnOnce(Option<Arc<[BoneTransform]>>) -> Option<Arc<[BoneTransform]>>,
    ) -> Option<Arc<[BoneTransform]>> {
        if !super::cache::enabled() {
            return compose(None);
        }
        let entry = self.poses.entry((geometry, previous)).or_default();
        if let Some(model) = &entry.model
            && model.len() == count
            && entry.local.len() == local.len()
            && entry.local.iter().zip(local).all(|(a, b)| a.same_bits(*b))
        {
            return Some(Arc::clone(model));
        }
        // A failed composition may have written only a prefix. Leave the slot invalid.
        let composed = compose(entry.model.take())?;
        entry.local.clear();
        entry.local.extend_from_slice(local);
        entry.model = Some(Arc::clone(&composed));
        Some(composed)
    }
}
