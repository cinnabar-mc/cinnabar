//! Restart-only settings: what this launch chose and whether a saved choice still waits.

use super::{SettingId, SettingsOptions, language::is_french, vulkan_driver::VulkanDriver};
use crate::graphics_backend::{Backend, Platform};

/// English restart text, which is also its localization key.
pub mod text {
    pub const NEEDED: &str = "Restart needed to switch to %1$s";
    pub const NOW: &str = "Restart now";
    pub const LATER: &str = "Later";
    pub const ASK: &str = "Restart now?";
    pub const TITLE: &str = "Restart needed";
    pub const USING: &str = "Using %1$s now.";
    pub const LEAVES_WORLD: &str = "This leaves your current world.";
    pub const REOPEN: &str = concat!("Close and reopen ", product_name!(), " to apply.");
}

/// `key`'s built-in French, the only language besides English our own settings text has.
pub fn french(key: &str) -> Option<&'static str> {
    Some(match key {
        text::NEEDED => "Redémarrage nécessaire pour passer à %1$s",
        text::NOW => "Redémarrer maintenant",
        text::LATER => "Plus tard",
        text::ASK => "Redémarrer maintenant ?",
        text::TITLE => "Redémarrage nécessaire",
        text::USING => "%1$s est utilisé actuellement.",
        text::LEAVES_WORLD => "Vous quitterez votre monde actuel.",
        text::REOPEN => concat!(
            "Fermez puis rouvrez ",
            product_name!(),
            " pour appliquer le changement."
        ),
        _ => return None,
    })
}

/// Restart text in the player's language.
pub fn localized(key: &'static str, language: Option<&str>) -> &'static str {
    match french(key) {
        Some(text) if is_french(language) => text,
        _ => key,
    }
}

/// The renderer this launch settled on and the saved choice it read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RendererState {
    pub active: Backend,
    /// The saved Graphics API at launch; `None` is Auto.
    pub launch_choice: Option<Backend>,
    pub launch_revision: u64,
    /// `WGPU_BACKEND` replaced the saved choice for this launch.
    pub environment_locked: bool,
    /// Why Auto avoids each API on the GPU in use, in [`Backend::ALL`] order.
    pub driver_rules: [Option<&'static str>; Backend::ALL.len()],
    /// The API Auto starts with on the GPU in use, when it is not the platform's first.
    pub preferred: Option<Backend>,
    /// The Vulkan driver this launch requested; `None` where the player has no choice of driver.
    pub vulkan_driver: Option<VulkanDriver>,
}

impl RendererState {
    /// A launch that read `launch_choice` and runs `active`, with no driver facts.
    pub const fn new(
        active: Backend,
        launch_choice: Option<Backend>,
        launch_revision: u64,
        environment_locked: bool,
    ) -> Self {
        Self {
            active,
            launch_choice,
            launch_revision,
            environment_locked,
            driver_rules: [None; Backend::ALL.len()],
            preferred: None,
            vulkan_driver: None,
        }
    }

    /// Why Auto avoids `backend` on the GPU in use.
    pub fn driver_rule(&self, backend: Backend) -> Option<&'static str> {
        self.driver_rules[backend as usize]
    }
}

/// A saved choice that takes effect only after a restart.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingRestart {
    pub setting: SettingId,
    /// The API the next launch tries first; `None` is Auto.
    pub target: Option<Backend>,
    pub active: Backend,
    /// The driver the next launch loads and the one this launch requested, when the API choice
    /// stays the same.
    pub driver: Option<[VulkanDriver; 2]>,
    /// Changes with every choice, so an answer covers one change.
    pub revision: u64,
}

impl PendingRestart {
    pub fn target_label(&self, platform: Platform) -> &'static str {
        match (self.driver, self.target) {
            (Some([target, _]), _) => target.api_label(),
            (None, Some(backend)) => backend.label(platform),
            (None, None) => "Auto",
        }
    }

    pub fn active_label(&self, platform: Platform) -> &'static str {
        match self.driver {
            Some([_, active]) if self.active == Backend::Vulkan => active.api_label(),
            _ => self.active.label(platform),
        }
    }
}

/// A press on the restart bar or in one of its questions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestartAction {
    /// Restarts, asking first when that leaves a world.
    Now,
    /// Restarts from an open question.
    Confirm,
    /// Keeps playing; the change waits for the next launch.
    Later,
}

/// The restart question a dialog asks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestartPrompt {
    /// The player is leaving Settings without answering the bar.
    LeavingSettings,
    /// Restarting now ends the current session.
    LeavingWorld,
}

/// Whether the client can start itself again; on mobile only the player can reopen it.
pub const fn can_relaunch(platform: Platform) -> bool {
    !cfg!(target_arch = "wasm32") && !matches!(platform, Platform::Android | Platform::Ios)
}

impl SettingsOptions {
    /// The saved change this launch cannot apply. A launch that fell back from its saved choice
    /// leaves nothing pending until the player chooses again.
    /// A platform with one API has no such setting, so nothing can wait there either.
    pub fn pending_restart(&self, renderer: &RendererState) -> Option<PendingRestart> {
        if self.platform().backends().len() < 2 {
            return None;
        }
        let target = self.graphics_api();
        let revision = self.graphics_api_revision();
        let differs = match target {
            Some(backend) => backend != renderer.active,
            None => renderer.launch_choice.is_some(),
        };
        let driver = renderer
            .vulkan_driver
            .map(|active| [self.vulkan_driver(), active])
            .filter(|[next, active]| {
                // Any driver chosen while another API stands in for Vulkan asks to try it again.
                let changes = next != active || renderer.active != Backend::Vulkan;
                !differs && changes && matches!(target, None | Some(Backend::Vulkan))
            });
        (revision != renderer.launch_revision
            && (differs || driver.is_some())
            && !renderer.environment_locked)
            .then_some(PendingRestart {
                setting: if driver.is_some() {
                    SettingId::VulkanDriver
                } else {
                    SettingId::GraphicsApi
                },
                target,
                active: renderer.active,
                driver,
                revision,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows options after `choices` were picked in order, each through the settings row.
    fn choose(options: &mut SettingsOptions, choice: Option<Backend>) {
        let value = choice.map_or(0, |backend| backend as i32 + 1);
        options.set(SettingId::GraphicsApi.index(), value);
        assert_eq!(options.graphics_api(), choice);
    }

    /// Windows options that saved `choice` before launch, and the launch that read them.
    fn launch(
        choice: Option<Backend>,
        active: Backend,
        locked: bool,
    ) -> (SettingsOptions, RendererState) {
        let mut options = SettingsOptions::default();
        options.set_platform(Platform::Windows);
        choose(&mut options, choice);
        let renderer = RendererState::new(active, choice, options.graphics_api_revision(), locked);
        (options, renderer)
    }

    #[test]
    fn a_choice_waits_until_it_is_switched_back() {
        let (mut options, renderer) = launch(None, Backend::Dx12, false);
        assert_eq!(options.pending_restart(&renderer), None);
        choose(&mut options, Some(Backend::Vulkan));
        let pending = options.pending_restart(&renderer).unwrap();
        assert_eq!(pending.target, Some(Backend::Vulkan));
        assert_eq!(pending.target_label(Platform::Windows), "Vulkan");
        assert_eq!(pending.active_label(Platform::Windows), "DirectX 12");
        for same in [None, Some(Backend::Dx12)] {
            choose(&mut options, same);
            assert_eq!(options.pending_restart(&renderer), None, "{same:?}");
        }
    }

    #[test]
    fn returning_to_auto_from_an_explicit_choice_waits() {
        for reset in [false, true] {
            let (mut options, renderer) = launch(Some(Backend::Vulkan), Backend::Vulkan, false);
            if reset {
                options.reset_one(SettingId::GraphicsApi);
            } else {
                choose(&mut options, None);
            }
            let pending = options.pending_restart(&renderer).unwrap();
            assert_eq!(pending.target_label(Platform::Windows), "Auto");
            choose(&mut options, Some(Backend::Vulkan));
            assert_eq!(options.pending_restart(&renderer), None);
        }
    }

    #[test]
    fn an_automatic_fallback_stays_quiet_until_the_player_chooses_again() {
        let (mut options, renderer) = launch(Some(Backend::Vulkan), Backend::Dx12, false);
        assert_eq!(options.pending_restart(&renderer), None);
        choose(&mut options, Some(Backend::Vulkan));
        assert!(options.pending_restart(&renderer).is_some());
        choose(&mut options, Some(Backend::Dx12));
        assert_eq!(options.pending_restart(&renderer), None);
    }

    #[test]
    fn an_environment_override_leaves_nothing_to_restart_for() {
        let (mut options, renderer) = launch(None, Backend::Gl, true);
        choose(&mut options, Some(Backend::Vulkan));
        assert_eq!(options.pending_restart(&renderer), None);
    }

    /// Resetting an imported choice once asked Linux players to restart for a hidden setting.
    #[test]
    fn a_platform_with_one_api_never_waits() {
        for platform in [Platform::Linux, Platform::Macos, Platform::Ios] {
            let mut options = SettingsOptions::default();
            options.set_platform(platform);
            let only = platform.backends()[0];
            choose(&mut options, Some(only));
            let revision = options.graphics_api_revision();
            let renderer = RendererState::new(only, Some(only), revision, false);
            options.reset_one(SettingId::GraphicsApi);
            assert_ne!(options.graphics_api_revision(), revision);
            assert_eq!(options.pending_restart(&renderer), None, "{platform:?}");
        }
    }

    #[test]
    fn every_restart_text_has_french_with_the_same_values() {
        for key in [
            text::NEEDED,
            text::NOW,
            text::LATER,
            text::ASK,
            text::TITLE,
            text::USING,
            text::LEAVES_WORLD,
            text::REOPEN,
        ] {
            let french = localized(key, Some("fr_CA"));
            assert_ne!(french, key);
            assert_eq!(french.contains("%1$s"), key.contains("%1$s"), "{key}");
            assert_eq!(localized(key, Some("de_DE")), key);
        }
    }

    #[test]
    fn every_change_can_be_answered_separately() {
        let (mut options, renderer) = launch(None, Backend::Dx12, false);
        choose(&mut options, Some(Backend::Vulkan));
        let first = options.pending_restart(&renderer).unwrap();
        choose(&mut options, Some(Backend::Gl));
        let second = options.pending_restart(&renderer).unwrap();
        assert_ne!(first.revision, second.revision);
    }
}
