//! Composition results retained per geometry, shared by matching tick endpoints.
use super::*;

#[derive(Debug, Default)]
pub(crate) struct Compositions {
    poses: BTreeMap<Option<u32>, [ComposedPose; 2]>,
}

/// One geometry endpoint's local channels and the matrices they produced.
#[derive(Debug, Default)]
struct ComposedPose {
    local: Vec<pose::LocalDelta>,
    model: Arc<[BoneTransform]>,
}

impl Compositions {
    /// Avoids reconstructing matrices when sampled local channels are identical.
    pub(crate) fn compose(
        &mut self,
        geometry: Option<u32>,
        previous: bool,
        count: usize,
        local: &[pose::LocalDelta],
        compose: impl FnOnce(&mut [BoneTransform]) -> Option<()>,
    ) -> Option<Arc<[BoneTransform]>> {
        let build = || {
            let mut model: Arc<[BoneTransform]> =
                std::iter::repeat_n(BoneTransform::default(), count).collect();
            compose(Arc::get_mut(&mut model)?)?;
            Some(model)
        };
        if !super::cache::enabled() {
            return build();
        }
        let pair = self.poses.entry(geometry).or_default();
        // Motion can replace both endpoints with the same channels. Sharing the
        // model also lets presentation and the matrix arena convert it just once.
        for side in [previous, !previous] {
            let entry = &pair[usize::from(side)];
            if entry.model.len() == count
                && entry.local.len() == local.len()
                && entry.local.iter().zip(local).all(|(a, b)| a.same_bits(*b))
            {
                return Some(Arc::clone(&entry.model));
            }
        }
        let entry = &mut pair[usize::from(previous)];
        let composed = build()?;
        entry.local.clear();
        entry.local.extend_from_slice(local);
        entry.model = composed;
        Some(Arc::clone(&entry.model))
    }
}
