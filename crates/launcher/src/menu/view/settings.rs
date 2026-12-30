use super::{MenuAction, MenuView, SettingsSliderPointer};
use crate::menu::settings_options::SettingId;

/// Transient settings controls shared by the live menu and its presented views.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SettingsInteraction {
    pub section: u8,
    pub video_tab: crate::menu::settings_options::layout::VideoTab,
    pub filter: crate::menu::settings_options::layout::SettingsFilter,
    pub dropdown: Option<u16>,
    pub pointer: Option<[f32; 2]>,
    /// Last interactive activation and its monotonic input revision.
    pub control_activation: Option<(MenuAction, u64)>,
    pub control_activation_navigation: bool,
    /// Continuous pointer position, independent of the persisted slider step.
    pub slider_pointer: Option<SettingsSliderPointer>,
    /// Slider rows by [`MenuAction::settings_slider_row`].
    pub slider_hovered: Option<u16>,
    pub slider_selected: Option<u16>,
    pub key_remap: Option<u16>,
    pub advanced_graphics: bool,
    /// Launch override and detected support (including Boost) for this session.
    pub reflex_override: Option<render_api::ReflexPreference>,
    pub reflex_support: Option<render_api::ReflexPreference>,
}

/// Session VSync state that the saved choice does not show.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VsyncView {
    /// VSync forced by a launch flag; the saved toggle is shown locked to it.
    pub forced: Option<bool>,
    /// The driver or display recently held frames at the refresh rate with VSync off.
    pub held_at_refresh: bool,
}

impl MenuView {
    /// The VSync state shown by the control, including launch overrides.
    pub fn vsync_enabled(&self) -> bool {
        self.vsync
            .forced
            .unwrap_or_else(|| self.settings_options.vsync().enabled())
    }

    /// VSync On already explains a frame rate held at display refresh.
    pub fn refresh_cap_hint_shown(&self) -> bool {
        self.vsync.held_at_refresh && !self.vsync_enabled()
    }
}

impl MenuAction {
    /// Resolves a search link to its owning panel and reveal target.
    pub fn settings_destination(
        self,
    ) -> Option<(crate::menu::settings_options::layout::SettingPanel, Self)> {
        use crate::menu::settings_options::{GAMEPAD_OFFSET, layout::SettingPanel, macro_row};
        match self {
            Self::SettingsLocate(panel, _) => Some((panel, self)),
            Self::SettingsLocateKey(index) => {
                let row = usize::from(index);
                let panel = if row >= GAMEPAD_OFFSET && macro_row(row).is_none() {
                    SettingPanel::Controller
                } else {
                    SettingPanel::Keyboard
                };
                Some((panel, Self::SettingsKey(index)))
            }
            _ => None,
        }
    }

    /// The settings row whose slider this step belongs to, as kept in
    /// [`SettingsInteraction`]'s slider fields: an option's own index, or
    /// [`SettingId::GuiScale`]'s for a GUI-scale step.
    pub fn settings_slider_row(self) -> Option<u16> {
        match self {
            Self::SettingsOption(index, _) => Some(index),
            Self::SettingsScale(_) => Some(SettingId::GuiScale.index() as u16),
            _ => None,
        }
    }
}

impl SettingsInteraction {
    /// Records a fresh input activation even when the control and value repeat.
    pub fn record_activation(&mut self, action: MenuAction, navigation: bool) {
        let revision = self
            .control_activation
            .map_or(1, |(_, revision)| revision.wrapping_add(1));
        self.control_activation = Some((action, revision));
        self.control_activation_navigation = navigation;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hint must never appear beside a VSync choice that explains the frame rate.
    #[test]
    fn the_refresh_cap_hint_needs_a_detection_with_vsync_off() {
        use render_api::VsyncMode::{Off, OffNoTearing, On};
        for (held_at_refresh, forced, saved, expected) in [
            (true, None, Off, true),
            (true, None, OffNoTearing, true),
            (true, None, On, false),
            (true, Some(false), On, true),
            (true, Some(true), Off, false),
            (false, None, Off, false),
        ] {
            let mut view = MenuView::new(true, "Steve".into());
            view.vsync = VsyncView {
                forced,
                held_at_refresh,
            };
            std::sync::Arc::make_mut(&mut view.settings_options)
                .set(SettingId::Vsync.index(), saved as i32);
            assert_eq!(
                view.refresh_cap_hint_shown(),
                expected,
                "{forced:?} {saved:?}"
            );
        }
    }

    #[test]
    fn repeated_activations_refresh_the_revision_and_input_source() {
        let mut settings = SettingsInteraction::default();
        let action = MenuAction::SettingsAdvancedGraphics;
        settings.record_activation(action, false);
        let first = settings;
        settings.record_activation(action, true);

        assert_eq!(first.control_activation, Some((action, 1)));
        assert!(!first.control_activation_navigation);
        assert_eq!(settings.control_activation, Some((action, 2)));
        assert!(settings.control_activation_navigation);
        assert_ne!(first, settings);
    }

    #[test]
    fn activation_revision_wraps_without_losing_the_action() {
        let action = MenuAction::SettingsAdvancedGraphics;
        let mut settings = SettingsInteraction {
            control_activation: Some((action, u64::MAX)),
            ..Default::default()
        };
        settings.record_activation(action, false);
        assert_eq!(settings.control_activation, Some((action, 0)));
    }
}
