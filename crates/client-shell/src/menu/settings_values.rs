//! Window and viewport settings retained by the menu.

use super::MenuRuntime;

impl MenuRuntime {
    /// A capture's fixed CLI scale, cleared when the native option is changed.
    pub fn gui_scale_preference(&self) -> Option<u8> {
        self.display.gui_scale_preference
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_gui_scale_preference(&mut self, preference: Option<u8>) {
        self.display.gui_scale_preference = preference
            .filter(|scale| *scale > 0)
            .map(|scale| scale.clamp(1, 4));
    }

    /// The saved player scale, independently of a fixed CLI override.
    pub fn gui_scale_modifier(&self) -> ui::GuiScaleModifier {
        self.display.gui_scale
    }

    /// Choosing a percentage replaces the legacy preference and clears the fixed override.
    pub fn set_gui_scale_percent(&mut self, percent: ui::GuiScalePercent) {
        self.display.gui_scale_preference = None;
        self.display.gui_scale = ui::GuiScaleModifier::Percent(percent);
    }

    /// The most recently observed optimal desktop scale.
    pub(crate) fn displayed_desktop_scale(&self) -> Option<ui::DesktopGuiScale> {
        self.display.desktop_scale
    }

    /// Updates the window-dependent scale used for Settings and login.
    pub fn sync_gui_scale(&mut self, desktop: ui::DesktopGuiScale) {
        self.display.desktop_scale = Some(desktop);
    }

    /// The value shown on the GUI-scale slider.
    pub(super) fn displayed_gui_scale_percent(&self) -> ui::GuiScalePercent {
        use ui::{GuiScaleModifier, GuiScalePercent};
        match (
            self.display.desktop_scale,
            self.display.gui_scale_preference,
        ) {
            (Some(desktop), Some(fixed)) => {
                let optimal = desktop.scale_for_offset(0);
                GuiScalePercent::clamped(
                    (f32::from(fixed.min(optimal)) / f32::from(optimal)
                        * f32::from(GuiScalePercent::DEFAULT.get()))
                    .round() as u8,
                )
            }
            (Some(desktop), None) => desktop.percent(self.display.gui_scale),
            (None, _) => match self.display.gui_scale {
                GuiScaleModifier::Percent(percent) => percent,
                GuiScaleModifier::LegacyOffset(_) => GuiScalePercent::DEFAULT,
            },
        }
    }

    /// The saved player setting converted to a vanilla desktop login offset.
    pub fn login_gui_scale_offset(&self) -> i8 {
        let modifier = self.display.gui_scale;
        self.display.desktop_scale.map_or_else(
            || match modifier {
                ui::GuiScaleModifier::LegacyOffset(offset) => offset.clamp(-4, 0),
                ui::GuiScaleModifier::Percent(_) => 0,
            },
            |desktop| desktop.login_offset(modifier),
        )
    }

    /// A settings press waiting to be applied to the primary window.
    pub fn take_fullscreen_change(&mut self) -> Option<bool> {
        self.display.fullscreen_change.take()
    }

    /// Mirror the window without queuing a new settings press.
    pub fn sync_fullscreen(&mut self, fullscreen: bool) {
        self.display.fullscreen = fullscreen;
    }

    /// Selects in-place fullscreen for the next entry on macOS.
    #[cfg(target_os = "macos")]
    pub(crate) fn prefers_borderless_fullscreen(&self) -> bool {
        use launcher::menu::settings_options::SettingId;
        self.preferences
            .settings_options
            .value(SettingId::BorderlessFullscreen)
            != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu() -> MenuRuntime {
        MenuRuntime::new(true, 2, "Steve".to_owned())
    }

    #[test]
    fn a_gui_scale_change_clears_the_fixed_cli_override() {
        let mut menu = menu();
        menu.set_gui_scale_preference(Some(2));
        menu.sync_gui_scale(ui::DesktopGuiScale::for_window([640, 360]));
        let scale = ui::GuiScalePercent::new(135).unwrap();
        menu.activate(launcher::menu::MenuAction::SettingsScale(scale));
        assert_eq!(menu.gui_scale_preference(), None);
        assert_eq!(
            menu.gui_scale_modifier(),
            ui::GuiScaleModifier::Percent(scale)
        );
    }

    #[test]
    fn login_offset_is_clamped_to_the_native_range() {
        let mut menu = menu();
        menu.display.gui_scale = ui::GuiScaleModifier::LegacyOffset(-10);
        assert_eq!(menu.login_gui_scale_offset(), -4);
        menu.sync_gui_scale(ui::DesktopGuiScale::for_window([1920, 1080]));
        assert_eq!(menu.login_gui_scale_offset(), -2);
        for (percent, offset) in [(1, -2), (75, -1), (100, 0), (200, 0)] {
            menu.set_gui_scale_percent(ui::GuiScalePercent::new(percent).unwrap());
            assert_eq!(menu.login_gui_scale_offset(), offset);
        }
        menu.sync_gui_scale(ui::DesktopGuiScale::for_window([375, 249]));
        menu.set_gui_scale_percent(ui::GuiScalePercent::new(1).unwrap());
        assert_eq!(menu.login_gui_scale_offset(), 0);
    }

    #[test]
    fn fullscreen_mirroring_does_not_queue_a_setting_change() {
        let mut menu = menu();
        menu.sync_fullscreen(true);
        assert!(menu.view().fullscreen);
        assert_eq!(menu.take_fullscreen_change(), None);
        menu.activate(launcher::menu::MenuAction::SettingsFullscreen(false));
        assert!(!menu.view().fullscreen);
        assert_eq!(menu.take_fullscreen_change(), Some(false));
        assert_eq!(menu.take_fullscreen_change(), None);
    }
}
