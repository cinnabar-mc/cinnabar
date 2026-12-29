//! Per-frame text metrics shared by every HUD, chat, scoreboard and nametag run.

use assets::RuntimeFontCatalog;
use ui::{
    DesktopGuiScale, DpiScale, GuiScaleModifier, TextLayoutRequest, TextShadow, TextStyle,
    TextWrap, UiScale,
};

use ui::gui_scale;

use ui::{FONT_DESIGN_PIXEL_TEXELS, TEXT_BASELINE_64, TEXT_LINE_HEIGHT_64, TEXT_SHADOW_OFFSET_64};

/// Per-frame text metrics shared by every HUD, chat, and scoreboard run so a
/// single frame cannot mix scales or line pitches. Font atlas texels are two
/// texels per GUI design pixel, while sprite geometry uses one GUI pixel.
#[derive(Clone, Copy, PartialEq)]
pub struct TextMetrics {
    pub scale: UiScale,
    /// Physical pixels per GUI unit: the GUI scale, on whose pixel grid draws land.
    pub gui_scale: f32,
    /// The GUI scale native sprites round their size at; a player's percentage scales the result.
    pub native_gui_scale: f32,
    pub dpi_scale: DpiScale,
    pub line_height_64: u32,
    pub baseline_64: u32,
    shadow: TextShadow,
}

impl TextMetrics {
    /// Uses the same GUI-scale choice as sprite geometry. The font atlas
    /// is authored at two texels per GUI design pixel, so its logical scale is
    /// half the sprite scale before the platform DPI is removed. Display DPI
    /// changes logical layout units, not the selected physical GUI scale.
    pub fn for_viewport(
        physical_size: [u32; 2],
        dpi_scale: DpiScale,
        preference: Option<u8>,
    ) -> Self {
        Self::for_gui_scale(dpi_scale, gui_scale(physical_size, preference) as f32)
    }

    /// Metrics for a supported, possibly fractional, physical GUI scale.
    pub fn for_gui_scale(dpi_scale: DpiScale, gui_scale: f32) -> Self {
        let dpi = dpi_scale.get();
        let scale = gui_scale / (FONT_DESIGN_PIXEL_TEXELS as f32 * dpi);
        Self {
            scale: UiScale::display_clamped(scale)
                .expect("supported GUI scale and DPI produce a valid display scale"),
            gui_scale,
            native_gui_scale: gui_scale,
            dpi_scale,
            line_height_64: TEXT_LINE_HEIGHT_64,
            baseline_64: TEXT_BASELINE_64,
            shadow: TextShadow::Offset64(TEXT_SHADOW_OFFSET_64),
        }
    }

    /// Metrics for the player's modifier on a desktop window.
    pub fn for_modifier(
        dpi_scale: DpiScale,
        desktop: DesktopGuiScale,
        modifier: GuiScaleModifier,
    ) -> Self {
        Self {
            native_gui_scale: desktop.native_scale(modifier),
            ..Self::for_gui_scale(dpi_scale, desktop.scale(modifier))
        }
    }

    pub fn request<'a>(
        &self,
        text: &'a str,
        width_64: u32,
        font: &'a RuntimeFontCatalog,
    ) -> TextLayoutRequest<'a> {
        TextLayoutRequest {
            text,
            style: TextStyle::default(),
            width_64,
            line_height_64: self.line_height_64,
            baseline_64: self.baseline_64,
            scale: self.scale,
            font,
            wrap: TextWrap {
                device_scale_65536: (self.dpi_scale.get() * 65_536.0).round() as u32,
                allow_visual_overflow: true,
                ..TextWrap::default()
            },
        }
    }

    pub const fn shadow(&self) -> TextShadow {
        self.shadow
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::GuiScalePercent;

    #[test]
    fn desktop_default_scale_uses_physical_pixels_at_every_display_dpi() {
        for (physical, expected) in [
            ([1280, 720], 2),
            ([1366, 768], 3),
            ([1920, 1080], 4),
            ([2560, 1440], 5),
        ] {
            for dpi in [1.0, 1.25, 1.5] {
                let metrics =
                    TextMetrics::for_viewport(physical, DpiScale::new(dpi).unwrap(), None);
                assert_eq!(
                    metrics.gui_scale, expected as f32,
                    "{physical:?}, DPI {dpi}"
                );
                let logical_gui_pixel = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
                assert!(
                    (logical_gui_pixel * dpi - expected as f32).abs() < 1e-5,
                    "{physical:?}, DPI {dpi}"
                );
            }
        }
    }

    #[test]
    fn every_percentage_reaches_layout_with_one_dpi_conversion() {
        for optimal in 1..=8 {
            let desktop = DesktopGuiScale::for_window([376 * optimal, 250 * optimal]);
            for percent in GuiScalePercent::MIN..=GuiScalePercent::MAX {
                let gui = desktop.scale(GuiScaleModifier::Percent(
                    GuiScalePercent::new(percent).unwrap(),
                ));
                for dpi in [DpiScale::MIN, 1.0, 1.5, 2.0, 3.0, DpiScale::MAX] {
                    let metrics = TextMetrics::for_gui_scale(DpiScale::new(dpi).unwrap(), gui);
                    assert_eq!(metrics.gui_scale, gui);
                    let expected = gui / (FONT_DESIGN_PIXEL_TEXELS as f32 * dpi);
                    assert_eq!(metrics.scale.get(), expected);
                    assert!(metrics.scale.quantized().get() > 0.0);
                }
            }
        }
    }
}
