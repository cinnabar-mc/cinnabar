//! Restart-only settings: what this launch chose and whether a saved choice still waits.

use super::{SettingId, SettingsOptions};
use crate::graphics_backend::{Backend, Platform};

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
    /// Changes with every choice, so an answer covers one change.
    pub revision: u64,
}

impl PendingRestart {
    pub fn target_label(&self, platform: Platform) -> &'static str {
        self.target
            .map_or("Auto", |backend| backend.label(platform))
    }

    pub fn active_label(&self, platform: Platform) -> &'static str {
        self.active.label(platform)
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
    pub fn pending_restart(&self, renderer: &RendererState) -> Option<PendingRestart> {
        let target = self.graphics_api();
        let revision = self.graphics_api_revision();
        let differs = match target {
            Some(backend) => backend != renderer.active,
            None => renderer.launch_choice.is_some(),
        };
        (revision != renderer.launch_revision && differs && !renderer.environment_locked).then_some(
            PendingRestart {
                setting: SettingId::GraphicsApi,
                target,
                active: renderer.active,
                revision,
            },
        )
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
