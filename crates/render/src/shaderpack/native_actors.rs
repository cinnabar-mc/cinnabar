//! Selects native actor layers from the pack geometry actually prepared this frame.

use bevy::{ecs::system::SystemParam, prelude::*};

use super::{
    actors::{self, ViewActors},
    plugin::ShaderPackViews,
};

/// Reads completed pack preparation when native commands execute, including allocation failures.
#[derive(SystemParam)]
pub(crate) struct NativeActorCoverage<'w> {
    views: Option<Res<'w, ShaderPackViews>>,
    drawn: Option<Res<'w, render_scene::shaderpack::ShaderPackDrawnCategories>>,
}

impl NativeActorCoverage<'_> {
    /// Checks the source the pack prepared for this view, retaining failed sources natively.
    fn replaces(&self, view: Entity, source: impl FnOnce(&ViewActors) -> bool) -> bool {
        self.drawn.as_ref().is_some_and(|drawn| drawn.terrain)
            && self.views.as_ref().is_some_and(|views| {
                views
                    .states
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&view)
                    .is_some_and(|state| !state.actors.allocation_failed && source(&state.actors))
            })
    }

    /// Whether this view's pack prepared the world actor source.
    pub(crate) fn actors(&self, view: Entity) -> bool {
        self.replaces(view, |actors| actors.replaces_actors)
    }

    /// Keeps incompatible or unavailable block-entity sources on their native material path.
    pub(crate) fn blocks(&self, view: Entity) -> bool {
        self.replaces(view, |actors| actors.replaces_blocks)
    }

    /// Static viewmodels and unprepared rigs retain the native hand's private depth.
    pub(crate) fn hand(&self, view: Entity) -> bool {
        self.replaces(view, |actors| actors.replaces_hand)
    }
}

/// Tests hand compatibility without making it a condition of world replacement. A pack cannot
/// draw the hand's model layers, so a hand with any stays native, sharing one depth with them.
pub(super) fn hand_supported(
    hand: Option<&render_scene::HandRigScene>,
    viewmodel: Option<&render_scene::ViewmodelScene>,
) -> bool {
    viewmodel.is_none_or(|scene| scene.frame.is_none())
        && hand.is_none_or(|scene| scene.model_layers().is_none())
        && actors::compatibility::frame_supported(None, hand, None)
}

#[cfg(test)]
mod tests {
    use super::hand_supported;

    /// A pack drawing the arm without its models would leave them no depth to test against.
    #[test]
    fn a_hand_with_model_layers_stays_native() {
        let mut hand = render_scene::HandRigScene::default();
        assert!(hand_supported(Some(&hand), None));
        hand.set_model_layers(Some(1.2));
        assert!(!hand_supported(Some(&hand), None));
        hand.set_model_layers(None);
        assert!(hand_supported(Some(&hand), None));
    }
}
