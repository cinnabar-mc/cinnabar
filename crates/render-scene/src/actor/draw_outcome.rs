use std::sync::{Arc, Mutex, PoisonError};

use bevy::prelude::Resource;
use render_model::ActorArtworkPageId;

#[derive(Debug, Default)]
struct Outcome {
    uploaded: bool,
    unbound_pages: Vec<ActorArtworkPageId>,
}

/// What the renderer could bind of the latest non-empty actor frame it prepared.
///
/// Rendering overlaps the next main-world update, so a reader may still see the outcome of the
/// frame before. Nothing counts as drawn until the renderer reports.
#[derive(Clone, Debug, Default, Resource)]
pub struct ActorDrawOutcome(Arc<Mutex<Outcome>>);

impl ActorDrawOutcome {
    /// Replaces the outcome: whether the frame's shared buffers are on the GPU, and the artwork
    /// pages its draws need but cannot bind.
    pub fn publish(
        &self,
        uploaded: bool,
        unbound_pages: impl IntoIterator<Item = ActorArtworkPageId>,
    ) {
        let mut outcome = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        outcome.uploaded = uploaded;
        outcome.unbound_pages.clear();
        outcome.unbound_pages.extend(unbound_pages);
    }

    /// Whether instances sampling `page` were drawn.
    #[must_use]
    pub fn draws(&self, page: ActorArtworkPageId) -> bool {
        let outcome = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        outcome.uploaded && !outcome.unbound_pages.contains(&page)
    }
}
