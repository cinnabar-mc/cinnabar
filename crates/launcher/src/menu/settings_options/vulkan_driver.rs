//! The Vulkan driver Android loads for the renderer; it applies at startup like the Graphics API.

use super::{SettingId, SettingsOptions, definitions::SettingChoice};
use crate::graphics_backend::{Backend, Platform};

/// Which Vulkan implementation the next launch loads.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VulkanDriver {
    /// The driver the device ships.
    #[default]
    System,
    /// Mesa's open-source Adreno driver, when the APK packages one.
    Turnip,
}

impl VulkanDriver {
    /// Every driver in saved-index order.
    pub const ALL: [Self; 2] = [Self::System, Self::Turnip];

    /// The name shown in Settings.
    pub const fn label(self) -> &'static str {
        CHOICES[self as usize].label
    }

    /// The driver together with its API, for text that may also name another API.
    pub const fn api_label(self) -> &'static str {
        match self {
            Self::System => "Vulkan (System)",
            Self::Turnip => "Vulkan (Turnip)",
        }
    }
}

/// Explains why `chosen` runs although the player saved Turnip, and how to leave it.
pub fn failure_notice(chosen: Backend, platform: Platform, reason: &str) -> String {
    format!(
        "Turnip could not start, so this launch uses {}. To use your device's own driver, choose {} under Vulkan Driver in Video settings. Reason: {reason}",
        chosen.label(platform),
        VulkanDriver::System.label(),
    )
}

/// Labels in [`VulkanDriver::ALL`] order.
pub const CHOICES: &[SettingChoice] = &[
    SettingChoice {
        name: "system",
        label: "System",
    },
    SettingChoice {
        name: "turnip",
        label: "Turnip",
    },
];

const _: () = assert!(CHOICES.len() == VulkanDriver::ALL.len());

/// Whether choosing `id` starts a new renderer recovery cycle at the next launch.
pub(super) const fn restarts_recovery(id: SettingId) -> bool {
    matches!(id, SettingId::GraphicsApi | SettingId::VulkanDriver)
}

impl SettingsOptions {
    /// The saved driver; platforms other than Android always use their own.
    pub fn vulkan_driver(&self) -> VulkanDriver {
        if self.platform() != Platform::Android {
            return VulkanDriver::System;
        }
        usize::try_from(self.value(SettingId::VulkanDriver))
            .ok()
            .and_then(|choice| VulkanDriver::ALL.get(choice).copied())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::{super::SettingsGroup, super::restart::RendererState, *};

    /// Android options that launched on Vulkan with the system driver, and that launch.
    fn launched() -> (SettingsOptions, RendererState) {
        let mut options = SettingsOptions::default();
        options.set_platform(Platform::Android);
        let mut renderer = RendererState::new(Backend::Vulkan, None, 0, false);
        renderer.vulkan_driver = Some(VulkanDriver::System);
        (options, renderer)
    }

    #[test]
    fn a_saved_driver_applies_only_on_android() {
        let (mut options, _) = launched();
        options.set(SettingId::VulkanDriver.index(), VulkanDriver::Turnip as i32);
        let mut loaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        loaded.set_platform(Platform::Android);
        assert_eq!(loaded.vulkan_driver(), VulkanDriver::Turnip);
        loaded.set_platform(Platform::Windows);
        assert_eq!(loaded.vulkan_driver(), VulkanDriver::System);
    }

    #[test]
    fn an_unknown_saved_driver_reads_as_the_system_one() {
        let saved = serde_json::json!({
            "schema": super::super::SETTINGS_SCHEMA,
            "values": {"vulkan_driver": 9}
        });
        let mut loaded = SettingsOptions::decode(&serde_json::to_vec(&saved).unwrap()).unwrap();
        loaded.set_platform(Platform::Android);
        assert_eq!(loaded.vulkan_driver(), VulkanDriver::System);
    }

    /// A new driver must be tried even after the previous one crashed and excluded Vulkan.
    #[test]
    fn choosing_a_driver_waits_for_a_restart_and_starts_a_new_recovery_cycle() {
        let (mut options, renderer) = launched();
        assert_eq!(options.pending_restart(&renderer), None);
        options.set(SettingId::VulkanDriver.index(), VulkanDriver::Turnip as i32);
        assert_ne!(options.graphics_api_revision(), 0);
        let pending = options.pending_restart(&renderer).unwrap();
        assert_eq!(pending.setting, SettingId::VulkanDriver);
        assert_eq!(pending.target_label(Platform::Android), "Vulkan (Turnip)");
        assert_eq!(pending.active_label(Platform::Android), "Vulkan (System)");
        options.set(SettingId::VulkanDriver.index(), VulkanDriver::System as i32);
        assert_eq!(options.pending_restart(&renderer), None);
    }

    #[test]
    fn a_driver_change_waits_for_nothing_under_a_saved_gles() {
        let (mut options, _) = launched();
        options.set(SettingId::GraphicsApi.index(), Backend::Gl as i32 + 1);
        let revision = options.graphics_api_revision();
        let mut renderer = RendererState::new(Backend::Gl, Some(Backend::Gl), revision, false);
        renderer.vulkan_driver = Some(VulkanDriver::System);
        options.set(SettingId::VulkanDriver.index(), VulkanDriver::Turnip as i32);
        assert_eq!(options.pending_restart(&renderer), None);
    }

    /// After a crash the launch runs GLES with the driver unchanged, so picking the same one again is
    /// how the player asks for another try.
    #[test]
    fn choosing_the_same_driver_after_a_fallback_offers_the_restart_that_retries_it() {
        let (mut options, _) = launched();
        options.set(SettingId::VulkanDriver.index(), VulkanDriver::Turnip as i32);
        let revision = options.graphics_api_revision();
        let mut renderer = RendererState::new(Backend::Gl, None, revision, false);
        renderer.vulkan_driver = Some(VulkanDriver::Turnip);
        assert_eq!(options.pending_restart(&renderer), None);
        options.set(SettingId::VulkanDriver.index(), VulkanDriver::Turnip as i32);
        let pending = options.pending_restart(&renderer).unwrap();
        assert_eq!(pending.target_label(Platform::Android), "Vulkan (Turnip)");
        assert_eq!(pending.active_label(Platform::Android), "GLES");
    }

    #[test]
    fn a_failed_turnip_names_the_api_in_use_the_way_back_and_the_reason() {
        let notice = failure_notice(Backend::Gl, Platform::Android, "no supported GPU");
        for expected in ["Turnip", "GLES", "System", "no supported GPU"] {
            assert!(notice.contains(expected), "{notice}");
        }
    }

    /// Both renderer choices share one revision, so a group reset and its undo move it once.
    #[test]
    fn undoing_a_reset_of_both_renderer_choices_restores_the_revision() {
        let (mut options, _) = launched();
        options.set(SettingId::GraphicsApi.index(), Backend::Vulkan as i32 + 1);
        options.set(SettingId::VulkanDriver.index(), VulkanDriver::Turnip as i32);
        let saved = options.graphics_api_revision();
        let removed = options.reset(super::super::reset::Reset::Settings(SettingsGroup::VIDEO));
        assert_eq!(options.vulkan_driver(), VulkanDriver::System);
        assert_eq!(options.graphics_api_revision(), saved + 1);
        options.undo_reset(&removed);
        assert_eq!(options.vulkan_driver(), VulkanDriver::Turnip);
        assert_eq!(options.graphics_api_revision(), saved);
    }
}
