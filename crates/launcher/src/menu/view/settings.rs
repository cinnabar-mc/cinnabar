use super::{MenuAction, MenuView, SettingsSliderPointer};
use crate::menu::settings_options::{
    COMMAND_MACRO_COUNT, SETTINGS_OPTIONS, SettingDefinition, SettingId, SettingsGroup,
    definitions::SettingChoice,
    graphics_api,
    layout::{SettingPanel, VideoTab},
    notes,
    reset::{Reset, binding_rows},
    restart::{PendingRestart, RendererState},
};
use crate::menu::{settings_sections::SettingSection, shader_pack_status::PackIssue};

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
    pub renderer: RendererView,
    /// The last reset, while the player can still undo it.
    pub undo: Option<Reset>,
}

/// Launch and renderer facts that settings notes and the restart bar need.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RendererView {
    /// What startup chose; `None` where the host picks the renderer itself.
    pub launch: Option<RendererState>,
    /// The loaded shader pack draws Far Terrain.
    pub pack_far_terrain: bool,
    pub reflex_available: bool,
    /// The change the player put off, whose bar stays hidden.
    pub answered: Option<u64>,
    /// The launch environment turns packet recording off whatever its setting says.
    pub capture_disabled: bool,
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

    /// Whether a shader pack draws the world; a failed pack leaves Vanilla rendering.
    fn shader_pack_active(&self) -> bool {
        self.render_mode == ui::RenderMode::ShaderPack
            && !matches!(self.renderer_issue, Some(PackIssue::Failure(_)))
    }

    /// What notes depend on beyond the saved settings.
    fn note_session(&self) -> notes::Session {
        let shader_pack = self.shader_pack_active();
        notes::Session {
            renderer: self.settings.renderer.launch,
            shader_pack,
            far_terrain_blocked: shader_pack
                && !self.shader_pack_loading
                && !self.settings.renderer.pack_far_terrain,
            vsync: self.vsync,
            capture_disabled: self.settings.renderer.capture_disabled,
        }
    }

    /// The caption of `option`'s `choice`; graphics APIs are named as their platform names them.
    pub fn setting_choice_label(
        &self,
        option: &SettingDefinition,
        choice: usize,
        choices: &[SettingChoice],
    ) -> &'static str {
        (option.id == SettingId::GraphicsApi)
            .then(|| graphics_api::backend(choice))
            .flatten()
            .map_or(choices[choice].label, |backend| {
                backend.label(self.settings_options.platform())
            })
    }

    /// The note under `id`'s row.
    pub fn setting_note(&self, id: SettingId) -> Option<notes::Note> {
        self.settings_options.note(id, &self.note_session())
    }

    /// Whether the launch environment decides `id`, so its row cannot be edited.
    pub fn setting_locked(&self, id: SettingId) -> bool {
        id == SettingId::GraphicsApi
            && self
                .settings
                .renderer
                .launch
                .is_some_and(|renderer| renderer.environment_locked)
    }

    /// Whether this device and host offer `id` at all.
    pub fn setting_available(&self, id: SettingId) -> bool {
        use crate::graphics_backend::Platform;
        let platform = self.settings_options.platform();
        if id == SettingId::SmoothRotationSpeed {
            return self.settings_options.full_keyboard();
        }
        if id == SettingId::Reflex {
            return self.settings.renderer.reflex_available;
        }
        if id == SettingId::BorderlessFullscreen && platform != Platform::Macos {
            return false;
        }
        if id == SettingId::GraphicsApi && platform.backends().len() < 2 {
            return false;
        }
        if id == SettingId::VulkanDriver {
            let launch = self.settings.renderer.launch;
            return launch.is_some_and(|renderer| renderer.vulkan_driver.is_some());
        }
        // iOS surfaces offer only FIFO, so neither choice would do anything.
        if matches!(id, SettingId::Vsync | SettingId::Vrr) && platform == Platform::Ios {
            return false;
        }
        // The browser build has no pacing or GPU timing to drive it.
        if id == SettingId::DynamicResolution && cfg!(target_arch = "wasm32") {
            return false;
        }
        id.definition()
            .section
            .iter()
            .all(|(panel, _)| match panel {
                SettingPanel::Touch => self.touch_available,
                SettingPanel::Replays => self.replays.available,
                SettingPanel::Updates => self.updates.active && !self.updates.managed,
                SettingPanel::ModUpdates => self.settings_section_shown(SettingSection::Mods),
                _ => true,
            })
    }

    /// Whether the player changed `id` from its default and can change it back.
    pub fn setting_modified(&self, id: SettingId) -> bool {
        match id {
            SettingId::FullScreen => self.fullscreen,
            SettingId::GuiScale => self.gui_scale_modified,
            SettingId::Vsync if self.vsync.forced.is_some() => false,
            _ if self.setting_locked(id) => false,
            _ => self.settings_options.modified(id),
        }
    }

    fn count_modified<'a>(&self, options: impl Iterator<Item = &'a SettingDefinition>) -> usize {
        options
            .filter(|option| self.setting_available(option.id) && self.setting_modified(option.id))
            .count()
    }

    /// How many of the settings `group` shows differ from their defaults.
    pub fn modified_in(&self, group: SettingsGroup) -> usize {
        self.count_modified(SETTINGS_OPTIONS.iter().filter(|option| group.shows(option)))
    }

    /// How many of one device's mappings, command macros included, differ from their defaults.
    pub fn modified_mappings(&self, gamepad: bool) -> usize {
        let options = &self.settings_options;
        let macros = if gamepad { 0 } else { COMMAND_MACRO_COUNT };
        binding_rows(gamepad)
            .filter(|row| options.key_modified(*row))
            .count()
            + (0..macros)
                .filter(|slot| options.macro_modified(*slot))
                .count()
    }

    /// Everything the Modified filter lists.
    pub fn modified_total(&self) -> usize {
        self.modified_in(SettingsGroup::All)
            + self.modified_mappings(false)
            + self.modified_mappings(true)
    }

    /// The saved change that waits for a restart.
    pub fn pending_restart(&self) -> Option<PendingRestart> {
        self.settings_options
            .pending_restart(self.settings.renderer.launch.as_ref()?)
    }

    /// The pending change the player has not answered yet, which the restart bar offers.
    pub fn unanswered_restart(&self) -> Option<PendingRestart> {
        self.pending_restart()
            .filter(|pending| self.settings.renderer.answered != Some(pending.revision))
    }

    /// Whether `section` holds the setting that waits for a restart.
    pub fn section_awaits_restart(&self, section: SettingSection) -> bool {
        self.pending_restart().is_some_and(|pending| {
            let panels = pending.setting.definition().section;
            panels.iter().any(|(panel, _)| panel.section() == section)
        })
    }

    /// Whether `tab` holds the setting that waits for a restart.
    pub fn tab_awaits_restart(&self, tab: VideoTab) -> bool {
        self.pending_restart().is_some_and(|pending| {
            let panels = pending.setting.definition().section;
            panels
                .iter()
                .any(|(panel, _)| panel.video_tab() == Some(tab))
        })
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

    /// Notes about a pack must not outlive its failure, when Vanilla rendering is back.
    #[test]
    fn a_failed_or_loading_pack_is_never_blamed_for_far_terrain() {
        let mut view = MenuView::new(true, "Steve".into());
        view.render_mode = ui::RenderMode::ShaderPack;
        let session = view.note_session();
        assert!(session.shader_pack && session.far_terrain_blocked);
        view.shader_pack_loading = true;
        assert!(!view.note_session().far_terrain_blocked);
        view.shader_pack_loading = false;
        view.settings.renderer.pack_far_terrain = true;
        assert!(!view.note_session().far_terrain_blocked);
        view.renderer_issue = Some(PackIssue::Failure("bad pack".into()));
        assert!(!view.note_session().shader_pack);
    }

    #[test]
    fn an_answer_hides_the_bar_but_keeps_the_pending_change() {
        use crate::graphics_backend::{Backend, Platform};
        let mut view = MenuView::new(true, "Steve".into());
        assert_eq!(view.pending_restart(), None, "no renderer was published");
        view.settings.renderer.launch = Some(RendererState::new(Backend::Dx12, None, 0, false));
        let options = std::sync::Arc::make_mut(&mut view.settings_options);
        options.set_platform(Platform::Windows);
        options.set(SettingId::GraphicsApi.index(), Backend::Vulkan as i32 + 1);
        let pending = view.unanswered_restart().unwrap();
        view.settings.renderer.answered = Some(pending.revision);
        assert_eq!(view.unanswered_restart(), None);
        assert_eq!(view.pending_restart(), Some(pending));
        assert!(view.section_awaits_restart(SettingSection::Video));
        assert!(!view.section_awaits_restart(SettingSection::Sound));
        assert!(view.tab_awaits_restart(VideoTab::Display));
        assert!(!view.tab_awaits_restart(VideoTab::Overview));
        std::sync::Arc::make_mut(&mut view.settings_options)
            .set(SettingId::GraphicsApi.index(), Backend::Gl as i32 + 1);
        assert!(
            view.unanswered_restart().is_some(),
            "a new change asks again"
        );
    }

    #[test]
    fn ios_omits_mod_management_and_its_update_preferences() {
        use crate::graphics_backend::Platform;
        let mut view = MenuView::new(true, "Player".into());
        for (platform, offered) in [
            (Platform::Ios, false),
            (Platform::Android, true),
            (Platform::Macos, true),
            (Platform::Windows, true),
            (Platform::Linux, true),
        ] {
            std::sync::Arc::make_mut(&mut view.settings_options).set_platform(platform);
            assert_eq!(
                view.settings_section_shown(SettingSection::Mods),
                offered,
                "{platform:?}"
            );
            for id in [SettingId::ModUpdateChecks, SettingId::ModAutoUpdate] {
                assert_eq!(view.setting_available(id), offered, "{id:?} {platform:?}");
            }
        }
    }

    #[test]
    fn modified_counts_follow_edits_and_resets() {
        let mut view = MenuView::new(true, "Steve".into());
        assert_eq!(view.modified_total(), 0);
        view.fullscreen = true;
        let options = std::sync::Arc::make_mut(&mut view.settings_options);
        options.set(SettingId::FieldOfView.index(), 80);
        options.set(SettingId::OreuiDarkMode.index(), 1);
        assert!(options.unbind_key(0));
        assert!(options.set_macro_command(0, "time set day"));
        let display = SettingsGroup::VideoTab(VideoTab::Display);
        assert_eq!(view.modified_in(display), 1);
        assert_eq!(view.modified_in(SettingsGroup::VIDEO), 2);
        assert_eq!(view.modified_in(SettingsGroup::APPEARANCE), 1);
        let mappings = view.modified_mappings(false);
        assert!(mappings >= 2, "the key and the macro");
        assert_eq!(view.modified_total(), 3 + mappings);
        view.vsync.forced = Some(true);
        let options = std::sync::Arc::make_mut(&mut view.settings_options);
        let default = render_api::VsyncMode::DEFAULT.enabled();
        options.set(SettingId::Vsync.index(), i32::from(!default));
        assert_eq!(
            view.modified_in(SettingsGroup::VIDEO),
            2,
            "a launch override cannot be reset"
        );
        std::sync::Arc::make_mut(&mut view.settings_options)
            .reset(Reset::Settings(SettingsGroup::VIDEO));
        assert_eq!(view.modified_in(SettingsGroup::VIDEO), 1, "fullscreen");
        assert_eq!(view.modified_total(), 2 + mappings);
    }

    /// A hidden row's saved choice must not linger in the Modified count.
    #[test]
    fn vsync_and_vrr_are_unavailable_only_on_ios() {
        use crate::graphics_backend::Platform;
        let mut view = MenuView::new(true, "Steve".into());
        let default = render_api::VsyncMode::DEFAULT.enabled();
        for (platform, offered) in [
            (Platform::Windows, true),
            (Platform::Linux, true),
            (Platform::Android, true),
            (Platform::Macos, true),
            (Platform::Ios, false),
        ] {
            let options = std::sync::Arc::make_mut(&mut view.settings_options);
            options.set_platform(platform);
            options.set(SettingId::Vsync.index(), i32::from(!default));
            options.set(SettingId::Vrr.index(), render_api::VrrPreference::On as i32);
            for id in [SettingId::Vsync, SettingId::Vrr] {
                assert_eq!(view.setting_available(id), offered, "{id:?} {platform:?}");
            }
            let modified = if offered { 2 } else { 0 };
            assert_eq!(view.modified_total(), modified, "{platform:?}");
        }
    }

    #[test]
    fn repeated_activations_refresh_the_revision_and_input_source() {
        let mut settings = SettingsInteraction::default();
        let action = MenuAction::SettingsTab(VideoTab::Display);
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
        let action = MenuAction::SettingsTab(VideoTab::Display);
        let mut settings = SettingsInteraction {
            control_activation: Some((action, u64::MAX)),
            ..Default::default()
        };
        settings.record_activation(action, false);
        assert_eq!(settings.control_activation, Some((action, 0)));
    }
}
