//! Paints client-owned OreUI screens in apps that run without the game's UI runtime.

use super::{
    UiPresentationError, forms::oreui_runtime::with_oreui_pages, texture_atlas::font_texture_array,
};
use crate::ui_runtime::render_adapter::{UiRenderViewport, adapt_ui_draw_list};
use assets::RuntimeFontCatalog;
use oreui::{Look, OreUiScreen, Originals, images::OreUiImages};
use render_model::{UiRenderInput, UiRenderTextureArray};
use std::sync::Arc;
use ui::{DesktopGuiScale, TextLayoutCache, UiScale, UiTree};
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
    gui_scale_modifier: ui::GuiScaleModifier,
    revision: u64,
}

impl StandalonePainter {
    /// Uses installed OreUI artwork or draws its fallbacks.
    /// An unset `gui_scale` uses the player's modifier for the window.
    pub fn new(
        font: Arc<RuntimeFontCatalog>,
        images: Option<OreUiImages>,
        gui_scale: Option<u8>,
        gui_scale_modifier: ui::GuiScaleModifier,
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
            gui_scale_modifier,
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
        let physical = viewport.physical_size;
        let metrics = match self.gui_scale {
            Some(fixed) => TextMetrics::for_viewport(physical, dpi, Some(fixed)),
            None => TextMetrics::for_modifier(
                dpi,
                DesktopGuiScale::for_window(physical),
                self.gui_scale_modifier,
            ),
        };
        let (mut nodes, mut next) = (Vec::new(), 1);
        let painted = paint(
            &mut self.screen,
            size,
            &mut PaintFrame {
                layouts: &mut self.layouts,
                font: &self.font,
                metrics,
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
    fn the_fitted_gui_scale_yields_to_the_players_choice() {
        let viewport = UiRenderViewport {
            physical_size: [1280, 720],
            dpi_scale: DpiScale::new(1.0).unwrap(),
            safe_area: SafeArea::ZERO,
        };
        let drawn = |gui_scale, modifier| {
            let font = ui_engine::test_support::fixture_font();
            StandalonePainter::new(font, None, gui_scale, modifier)
                .unwrap()
                .render(viewport, 0.0, |_, _, frame| Ok(frame.metrics.gui_scale))
                .unwrap()
                .1
        };
        let percent = ui::GuiScaleModifier::Percent(ui::GuiScalePercent::new(135).unwrap());
        assert_eq!(drawn(None, ui::GuiScaleModifier::default()), 2.0);
        assert_eq!(drawn(None, ui::GuiScaleModifier::LegacyOffset(-1)), 1.0);
        assert_eq!(drawn(None, percent), 2.7);
        assert_eq!(drawn(Some(1), percent), 1.0);
    }

    /// The side of the first Settings category icon, drawn as the fallback's square tile.
    fn settings_icon_side(physical: [u32; 2], modifier: ui::GuiScaleModifier) -> f32 {
        let font = ui_engine::test_support::fixture_font();
        let mut painter = StandalonePainter::new(font, None, None, modifier).unwrap();
        let viewport = UiRenderViewport {
            physical_size: physical,
            dpi_scale: DpiScale::new(1.0).unwrap(),
            safe_area: SafeArea::ZERO,
        };
        let view = oreui::test_support::settings_view("video_forced_index");
        let artwork = std::collections::HashMap::new();
        painter
            .render(viewport, 0.0, |screen, size, frame| {
                let input = oreui::menu_screen::MenuInput {
                    view: &view,
                    size,
                    portrait: None,
                    translate: &|_| None,
                    artwork: &artwork,
                    title_artwork: None,
                    scrolls: &mut Default::default(),
                    geometry: Default::default(),
                };
                // Filter out border edges using the menu's scale, even at 1% HUD scale.
                let menu = screen.accessibility_metrics(frame.metrics);
                let rem = menu.gui_scale * ui::oreui_theme::GUI_PIXELS_PER_REM;
                ui_engine::engine::screen::Screen::paint(screen, input, frame)?;
                Ok(oreui::test_support::solids(frame.nodes)
                    .into_iter()
                    .map(|(b, color)| ([b[2] - b[0], b[3] - b[1]], color))
                    .find(|([w, h], color)| {
                        *color == ui::oreui_theme::BORDER && (w - h).abs() < 1e-3 && *w > rem
                    })
                    .expect("a category icon")
                    .0[0])
            })
            .unwrap()
            .1
    }

    #[test]
    fn category_icons_follow_the_gui_percentage_with_a_readable_minimum() {
        use ui::{GuiScaleModifier, GuiScalePercent};
        // Odd native scales round the 24-texel art down at 100%.
        for (physical, native_side) in [([1920, 1080], 48.0), ([1366, 768], 24.0)] {
            let native = ui::gui_scale(physical, None) as f32;
            let minimum = ui::oreui_theme::minimum_gui_scale(native, 1.0) / native;
            for percent in [1, 49, 50, 51, 66, 67, 75, 99, 100, 101, 125, 200] {
                let modifier = GuiScaleModifier::Percent(GuiScalePercent::new(percent).unwrap());
                let expected = native_side * (f32::from(percent) / 100.0).max(minimum);
                let side = settings_icon_side(physical, modifier);
                assert!(
                    (side - expected).abs() < 0.01,
                    "{percent}% in {physical:?}: {side} != {expected}"
                );
            }
        }
    }
}
