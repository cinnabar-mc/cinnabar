use std::sync::{Arc, Mutex, PoisonError};

use bevy::prelude::Resource;
use render_model::ActorArtworkPageId;

#[derive(Debug, Default)]
struct Outcome {
    uploaded: bool,
    unavailable_pages: Vec<ActorArtworkPageId>,
}

/// Draw results for the latest non-empty actor frame the renderer processed.
///
/// Rendering overlaps the next main-world update, so a reader may still see the outcome of the
/// frame before. Nothing counts as drawn until the renderer reports.
#[derive(Clone, Debug, Default, Resource)]
pub struct ActorDrawOutcome(Arc<Mutex<Outcome>>);

impl ActorDrawOutcome {
    /// Replaces the outcome: whether the shared buffers reached the GPU and which pages
    /// have at least one missing draw, including a draw waiting for a pipeline.
    pub fn publish(
        &self,
        uploaded: bool,
        unavailable_pages: impl IntoIterator<Item = ActorArtworkPageId>,
    ) {
        let mut outcome = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        outcome.uploaded = uploaded;
        outcome.unavailable_pages.clear();
        outcome.unavailable_pages.extend(unavailable_pages);
    }

    /// Whether instances sampling `page` were drawn.
    #[must_use]
    pub fn draws(&self, page: ActorArtworkPageId) -> bool {
        let outcome = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        outcome.uploaded && !outcome.unavailable_pages.contains(&page)
    }
}
