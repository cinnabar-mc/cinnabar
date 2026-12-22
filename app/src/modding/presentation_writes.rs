//! Change tracking for the presentation writes of mod systems.

use std::ops::{Deref, DerefMut};

use bevy::prelude::{DetectChangesMut, ResMut};
use client_shell::ui_resources::UiPresentationResource;

/// The presentation as one mod system writes it. Dropping it marks the resource changed only when
/// the system changed what the next UI frame draws, so an idle mod leaves the previous frame
/// reusable.
///
/// A panel needs no report: it counts as changed while it paints before or after the system, and
/// a closed one draws nothing. Nor do mod screens, which draw only over a container, whose frames
/// always build. Every other write that can change the frame must be passed to [`Self::record`].
pub(super) struct PresentationWrites<'w> {
    presentation: ResMut<'w, UiPresentationResource>,
    changed: bool,
}

impl<'w> PresentationWrites<'w> {
    /// Starts tracking one system's writes.
    pub(super) fn new(presentation: ResMut<'w, UiPresentationResource>) -> Self {
        let changed = presentation.mod_ui().mod_panel_painting();
        Self {
            presentation,
            changed,
        }
    }

    /// Counts a write that reported whether it changed the frame.
    pub(super) fn record(&mut self, changed: bool) {
        self.changed |= changed;
    }
}

impl Deref for PresentationWrites<'_> {
    type Target = UiPresentationResource;

    fn deref(&self) -> &Self::Target {
        &self.presentation
    }
}

impl DerefMut for PresentationWrites<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.presentation.bypass_change_detection()
    }
}

impl Drop for PresentationWrites<'_> {
    fn drop(&mut self) {
        if self.changed || self.presentation.mod_ui().mod_panel_painting() {
            self.presentation.set_changed();
        }
    }
}

#[cfg(test)]
mod tests;
