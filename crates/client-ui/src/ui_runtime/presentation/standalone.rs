//! Paints client-owned OreUI screens in apps that run without the game's UI runtime.

use super::{
    UiPresentationError, forms::oreui_runtime::with_oreui_pages, texture_atlas::font_texture_array,
};
use crate::ui_runtime::render_adapter::{UiRenderViewport, adapt_ui_draw_list};
use assets::RuntimeFontCatalog;
use oreui::{Look, OreUiScreen, Originals, images::OreUiImages};
use render_model::{UiRenderInput, UiRenderTextureArray};
use std::sync::Arc;
use ui::{TextLayoutCache, UiScale, UiTree};
use ui_engine::{
    engine::{
        rect,
        screen::{PaintError, PaintFrame},
    },
    text_metrics::TextMetrics,
};

const TEXT_CACHE_ENTRIES: usize = 512;
const TEXT_CACHE_BYTES: usize = 4 * 1024 * 1024;

pub struct StandalonePainter {
    font: Arc<RuntimeFontCatalog>,
    textures: Arc<UiRenderTextureArray>,
    solid_page: u16,
    layouts: TextLayoutCache,
    screen: OreUiScreen,
    gui_scale: Option<u8>,
    revision: u64,
}

impl StandalonePainter {
    /// Uses the installed OreUI artwork when present and its drawn fallbacks otherwise;
    /// no `gui_scale` picks one from the window.
    pub fn new(
        font: Arc<RuntimeFontCatalog>,
        images: Option<OreUiImages>,
        gui_scale: Option<u8>,
    ) -> Result<Self, UiPresentationError> {
        let (mut textures, solid_page) = font_texture_array(&font)?;
        let mut screen = OreUiScreen::default();
        if let Some(images) = images {
            let start = textures.dynamic_start();
            let first =
                u16::try_from(start).map_err(|_| UiPresentationError::InvalidFontTexture)?;
            textures = with_oreui_pages(&textures, start, &images)
                .map_err(|_| UiPresentationError::InvalidFontTexture)?;
            screen.look = Look::Originals;
            screen.originals = Some(Arc::new(Originals::new(first, images)));
        }
        Ok(Self {
            font,
            textures: Arc::new(textures),
            solid_page,
            layouts: TextLayoutCache::new(TEXT_CACHE_ENTRIES, TEXT_CACHE_BYTES),
            screen,
            gui_scale,
            revision: 0,
        })
    }

    /// Builds one frame from what `paint` draws in logical window space. Painting nothing
    /// yields a frame that clears the interface.
    pub fn render<T>(
        &mut self,
        viewport: UiRenderViewport,
        now: f64,
        paint: impl FnOnce(&mut OreUiScreen, [f32; 2], &mut PaintFrame<'_>) -> Result<T, PaintError>,
    ) -> Result<(UiRenderInput, T), UiPresentationError> {
        let dpi = viewport.dpi_scale;
        let size = viewport.physical_size.map(|side| side as f32 / dpi.get());
        let (mut nodes, mut next) = (Vec::new(), 1);
        let painted = paint(
            &mut self.screen,
            size,
            &mut PaintFrame {
                layouts: &mut self.layouts,
                font: &self.font,
                metrics: TextMetrics::for_viewport(viewport.physical_size, dpi, self.gui_scale),
                solid_page: self.solid_page,
                safe_area: viewport.safe_area,
                content: size,
                translate: &|_| None,
                language: [0; 3],
                now,
                nodes: &mut nodes,
                next: &mut next,
                renderers: &mut [],
            },
        )?;
        let mut tree = UiTree::new(nodes).map_err(UiPresentationError::Tree)?;
        tree.layout(
            rect(0.0, 0.0, size[0], size[1])?,
            UiScale::default(),
            viewport.safe_area,
        )
        .map_err(UiPresentationError::Tree)?;
        let list = tree.build_draw_list().map_err(UiPresentationError::Tree)?;
        let mut input = adapt_ui_draw_list(&list, Arc::clone(&self.textures), viewport)
            .map_err(UiPresentationError::Adapter)?;
        self.revision += 1;
        input.revision = self.revision;
        Ok((input, painted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{DpiScale, SafeArea};

    #[test]
    fn a_chosen_gui_scale_replaces_the_one_fitted_to_the_window() {
        let viewport = UiRenderViewport {
            physical_size: [1280, 720],
            dpi_scale: DpiScale::new(1.0).unwrap(),
            safe_area: SafeArea::ZERO,
        };
        let drawn = |gui_scale| {
            let font = ui_engine::test_support::fixture_font();
            StandalonePainter::new(font, None, gui_scale)
                .unwrap()
                .render(viewport, 0.0, |_, _, frame| Ok(frame.metrics.gui_scale))
                .unwrap()
                .1
        };
        assert_eq!(drawn(Some(1)), 1.0);
        assert_ne!(drawn(None), 1.0);
    }
}
