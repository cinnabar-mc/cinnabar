//! Draws a container screen from the base catalog when the installed resource pack breaks it.

use std::sync::Arc;

use json_ui::Catalog;
use ui_engine::engine::{
    FormEngine,
    screen::{PaintError, PaintFrame},
};
use ui_engine::frame::EngineFrame;

use super::{ContainerInput, ContainerScreen, ScreenLayout};
use crate::container_source::{ContainerFrame, ContainerSource};

/// The screens each catalog failed to draw since the pack last changed. Holding the catalogs keeps
/// their identities unique.
#[derive(Default)]
pub(super) struct FailedScreens(Vec<(Arc<Catalog>, &'static str)>);

impl FailedScreens {
    /// The catalog `reference` draws from: the installed one until its screen fails, then the base.
    pub(super) fn catalog<'e>(&self, engine: &'e FormEngine, reference: &str) -> &'e Arc<Catalog> {
        if self.contains(engine.catalog(), reference) {
            engine.base_catalog()
        } else {
            engine.catalog()
        }
    }

    fn contains(&self, catalog: &Arc<Catalog>, reference: &str) -> bool {
        self.0
            .iter()
            .any(|(failed, screen)| Arc::ptr_eq(failed, catalog) && *screen == reference)
    }

    /// Whether the base catalog failed `reference` too, leaving nothing to draw it from.
    pub(super) fn exhausted(&self, engine: &FormEngine, reference: &str) -> bool {
        self.contains(self.catalog(engine, reference), reference)
    }

    /// Records and logs that the catalog `reference` draws from failed it.
    pub(super) fn record(
        &mut self,
        engine: &FormEngine,
        reference: &'static str,
        error: Option<&PaintError>,
    ) {
        let catalog = Arc::clone(self.catalog(engine, reference));
        let reason = error.map_or_else(
            || "the screen did not resolve".to_owned(),
            ToString::to_string,
        );
        if Arc::ptr_eq(&catalog, engine.base_catalog()) {
            tracing::error!(screen = reference, %reason, "container screen failed to draw");
        } else {
            tracing::warn!(
                screen = reference,
                %reason,
                "resource pack container screen failed; drawing the vanilla screen"
            );
        }
        self.0.push((catalog, reference));
    }
}

impl ContainerScreen {
    /// Follows an installed, replaced or cleared resource pack, even one installed before: every
    /// screen gets a fresh attempt and texture-dependent layout is released.
    pub fn pack_changed(&mut self) {
        self.failed = FailedScreens::default();
        self.invalidate_textures();
    }

    /// Draws the open inventory or container through `engine`, painting nothing on `None`. A screen
    /// the installed pack cannot draw comes from the base catalog, and one neither can draw is not
    /// tried again, until the pack changes. `frame`'s renderers draw after the item renderer.
    pub fn paint(
        &mut self,
        engine: &FormEngine,
        source: &dyn ContainerSource,
        items: &ContainerFrame<'_>,
        input: ContainerInput<'_>,
        frame: &mut PaintFrame<'_>,
    ) -> Option<EngineFrame> {
        if matches!(input.layout, ScreenLayout::Personal { .. }) {
            let _ = self.collect_preparation(engine, true);
        }
        let (reference, _) = input.layout.screen();
        while !self.failed.exhausted(engine, reference) {
            let error = match self.render(engine, source, items, input, frame, None) {
                Ok(Some(drawn)) => return Some(drawn),
                Ok(None) => None,
                Err(error) => Some(error),
            };
            self.failed.record(engine, reference, error.as_ref());
        }
        None
    }
}
