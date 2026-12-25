//! Finds the actors riding one that draws a closing depth-only layer, such as a boat's water hole.
use std::collections::HashSet;

use render_model::{ACTOR_LAYER_CLOSING_MASK, ActorRigSubmission};

/// Runtime ids of the actors in `submissions` whose chain of vehicles reaches an actor drawing a
/// closing depth-only layer. `unique_id` gives an actor's unique id from its runtime id, and
/// `ridden` the unique id of the actor a unique id rides. A malformed link cycle is followed for
/// at most as many steps as there are submissions.
pub(super) fn closing_mask_riders(
    submissions: &[ActorRigSubmission],
    unique_id: impl Fn(u64) -> Option<i64>,
    ridden: impl Fn(i64) -> Option<i64>,
) -> Vec<u64> {
    let masked: HashSet<i64> = submissions
        .iter()
        .filter(|submission| {
            submission.input.identity.layer == ACTOR_LAYER_CLOSING_MASK
                && !submission.material.raster().write_color
        })
        .filter_map(|submission| unique_id(submission.input.identity.runtime_id))
        .collect();
    if masked.is_empty() {
        return Vec::new();
    }
    let mut checked = HashSet::new();
    let mut riders = Vec::new();
    for submission in submissions {
        let runtime_id = submission.input.identity.runtime_id;
        if !checked.insert(runtime_id) {
            continue;
        }
        let Some(mut actor) = unique_id(runtime_id) else {
            continue;
        };
        for _ in 0..submissions.len() {
            let Some(vehicle) = ridden(actor) else {
                break;
            };
            if masked.contains(&vehicle) {
                riders.push(runtime_id);
                break;
            }
            actor = vehicle;
        }
    }
    riders
}

#[cfg(test)]
mod tests;
