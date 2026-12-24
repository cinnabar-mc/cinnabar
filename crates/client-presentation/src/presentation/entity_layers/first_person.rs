//! The models a pack's controllers give the first-person player.

use super::*;

/// What a pack's controllers draw of the player in first person.
pub(crate) struct FirstPersonLayers {
    /// The skin body with the bones its controller hides; `None` when it shows none.
    pub(crate) body: Option<ActorRigSubmission>,
    /// Every other model or texture, in controller order.
    pub(crate) models: Vec<(ActorRigSubmission, ActorArtworkLocation)>,
}

/// Resolves the controllers of a player drawn in first person; `None` when none of them draws
/// anything, which keeps the built-in arms.
pub(crate) fn first_person_layers(
    body: &ActorRigSubmission,
    layers: &[RenderTextureLayer],
    artwork: &ActorArtworkPages,
    cache: &mut LayerPoseCache,
) -> Option<FirstPersonLayers> {
    let mut resolved = std::mem::take(&mut cache.resolved);
    resolve(body, layers, artwork, cache, &mut resolved, true);
    let drawn = (!resolved.is_empty()).then(|| {
        let mut drawn = FirstPersonLayers {
            body: None,
            models: Vec::new(),
        };
        for (index, layer) in resolved.iter().enumerate() {
            let submission = layered(body, layer, index, cache);
            if !shows_a_bone(&submission) {
                continue;
            }
            match layer.location {
                Some(location) => drawn.models.push((submission, location)),
                None if index == 0 => drawn.body = Some(submission),
                None => {}
            }
        }
        drawn
    });
    resolved.clear();
    cache.resolved = resolved;
    drawn
}

#[cfg(test)]
#[path = "first_person_tests.rs"]
mod first_person_tests;
