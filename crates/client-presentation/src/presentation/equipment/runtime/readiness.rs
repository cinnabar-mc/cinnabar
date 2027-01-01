//! Keeps exact hand eligibility independent from committed attachable animation state.
use super::*;

impl EquipmentRuntime {
    /// Identifies the current item mesh, skin skeleton and model-selection policy.
    pub(crate) fn hand_artwork(&self) -> &Arc<()> {
        &self.poses.resolved.artwork
    }

    /// An authored hand can keep its placement only when both endpoints and controller
    /// parents are stationary and match the previously sampled body.
    pub(crate) fn same_hand_parent(
        old: &ActorRigSubmission,
        body: &ActorRigSubmission,
        layers: &[actor_animation::RenderTextureLayer],
    ) -> bool {
        let same = |a: &RenderPose, b: &RenderPose| {
            Arc::ptr_eq(a, b) || placement_cache::render_equal(a, b)
        };
        !placement_cache::owner_changing(body, layers)
            && same(&old.input.current_bones, &body.input.current_bones)
            && same(&old.input.previous_bones, &body.input.previous_bones)
    }

    /// Visits the startup and optional pack layers without allocating a layer list.
    fn attachable_layers(
        &mut self,
    ) -> impl Iterator<Item = &mut actor_animation::AttachablesRuntime> {
        std::iter::once(&mut self.attachables)
            .chain(self.pack.as_mut().map(|pack| &mut pack.attachables))
    }

    /// Evaluates startup and pack hand models provisionally for the current readiness query.
    pub fn begin_hand_readiness(&mut self) {
        for layer in self.attachable_layers() {
            layer.begin_preview();
        }
    }

    /// Retains computed hand models while returning ordinary equipment to committed evaluation.
    pub fn end_hand_readiness(&mut self) {
        for layer in self.attachable_layers() {
            layer.end_preview();
        }
    }

    /// Adopts a reused hand or discards its provisional models after final source selection.
    pub fn finish_hand_readiness(&mut self, reused: bool) {
        for layer in self.attachable_layers() {
            layer.finish_preview(reused);
        }
    }
}
