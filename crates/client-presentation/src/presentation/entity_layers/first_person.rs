//! The models a pack's controllers give the first-person player.

use super::*;

/// What a pack's controllers draw of the player in first person.
pub(crate) struct FirstPersonLayers {
    /// The player's skin as each controller drawing it does, without those showing no bone.
    pub(crate) skins: Vec<ActorRigSubmission>,
    /// Every other model or texture, in hand draw order.
    pub(crate) models: Vec<(ActorRigSubmission, ActorArtworkLocation)>,
}

/// Consecutive light and filter layers of one model composite in this order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Composite {
    Light,
    Filter,
}

/// Only reorder color draws that leave depth intact. Other blends retain controller order.
fn composite(model: &ActorRigSubmission) -> Option<Composite> {
    use render_api::render_state::{BlendFactor, BlendOperation};

    let raster = model.material.render_state?;
    let color = raster.blend?.color;
    if raster.depth.write || !raster.write_color || color.operation != BlendOperation::Add {
        return None;
    }
    match (color.source, color.destination) {
        (BlendFactor::SourceAlpha, BlendFactor::One) => Some(Composite::Light),
        (BlendFactor::DestinationColor, BlendFactor::SourceColor) => Some(Composite::Filter),
        _ => None,
    }
}

impl FirstPersonLayers {
    /// `arm` without the bones no controller shows; `None` when that leaves none. A controller
    /// drawing the skin on a model of the pack's own has other bones, so the arm stays whole.
    pub(crate) fn mask(&self, mut arm: ActorRigSubmission) -> Option<ActorRigSubmission> {
        let input = &mut arm.input;
        if self.skins.iter().all(|skin| skin.input.rig == input.rig) {
            let shown = |bone: usize| {
                self.skins.iter().any(|skin| {
                    let bone = skin.input.current_bones.get(bone);
                    bone.is_some_and(|bone| bone.translation_scale[3] != 0.0)
                })
            };
            let hidden: Vec<_> = (0..input.current_bones.len())
                .filter(|&bone| !shown(bone))
                .map(|bone| bone as u32)
                .collect();
            let still = Arc::ptr_eq(&input.previous_bones, &input.current_bones);
            input.current_bones = hide_bones(&input.current_bones, &hidden);
            input.previous_bones = if still {
                Arc::clone(&input.current_bones)
            } else {
                hide_bones(&input.previous_bones, &hidden)
            };
        }
        shows_a_bone(&arm).then_some(arm)
    }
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
            skins: Vec::new(),
            models: Vec::new(),
        };
        for (index, layer) in resolved.iter().enumerate() {
            let mut submission = body.clone();
            apply_layer(&mut submission, layer, index, cache);
            if !shows_a_bone(&submission) {
                continue;
            }
            match layer.location {
                Some(location) => drawn.models.push((submission, location)),
                None => drawn.skins.push(submission),
            }
        }
        // The hand numbers models in this order before appending held items. A filter
        // multiplies the accumulated color, including light added by the same model.
        for group in drawn.models.chunk_by_mut(|(a, _), (b, _)| {
            a.input.rig == b.input.rig && composite(a).is_some() && composite(b).is_some()
        }) {
            group.sort_by_key(|(model, _)| composite(model));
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
