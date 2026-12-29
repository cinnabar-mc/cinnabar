//! New-menu sizing leaves the gameplay GUI preference unchanged.

use launcher::menu::settings_options::SettingsOptions;
use ui_engine::text_metrics::TextMetrics;

use crate::OreUiScreen;

impl OreUiScreen {
    /// Refreshes the menu preference, including while a loading screen hides the menu.
    pub fn configure_accessibility(&mut self, settings: &SettingsOptions) {
        self.extra_large_ui = settings.extra_large_ui();
    }

    /// Applies the menu floor before Extra Large UI so text and hit regions scale together.
    pub fn accessibility_metrics(&self, metrics: TextMetrics) -> TextMetrics {
        let native = metrics.native_gui_scale;
        let floor = ui::oreui_theme::minimum_gui_scale(native, metrics.dpi_scale.get());
        let extra = f32::from(u8::from(self.extra_large_ui));
        let mut menu =
            TextMetrics::for_gui_scale(metrics.dpi_scale, metrics.gui_scale.max(floor) + extra);
        menu.native_gui_scale = native + extra;
        menu
    }
}
