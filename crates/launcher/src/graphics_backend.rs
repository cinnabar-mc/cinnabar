//! Stability policy shared by startup and the persisted Video setting.

use serde::{Deserialize, Serialize};

pub mod blocklist;
pub mod preference;
#[cfg(test)]
mod tests;

/// AMD's PCI vendor identifier, used by its API preferences and Windows Vulkan driver versions.
pub const AMD_PCI_VENDOR: u32 = 0x1002;
/// Intel's PCI vendor identifier, used to decode its Windows Vulkan driver versions.
pub const INTEL_PCI_VENDOR: u32 = 0x8086;
/// NVIDIA's PCI vendor identifier, used to decode its Windows Vulkan driver versions.
pub const NVIDIA_PCI_VENDOR: u32 = 0x10de;

/// Decodes the vendor-specific driver version a Windows Vulkan driver reports. This is the Vulkan
/// driver's own version, never comparable with the DXGI version of the same package. Vendors without
/// a known layout keep the raw number, which no version rule matches.
pub fn windows_vulkan_driver_version(vendor: u32, packed: u32) -> String {
    match vendor {
        AMD_PCI_VENDOR => format!(
            "{}.{}.{}",
            packed >> 22,
            (packed >> 12) & 0x3ff,
            packed & 0xfff
        ),
        INTEL_PCI_VENDOR => format!("{}.{}", packed >> 14, packed & 0x3fff),
        NVIDIA_PCI_VENDOR => format!("{}.{:02}", packed >> 22, (packed >> 14) & 0xff),
        _ => packed.to_string(),
    }
}

/// Explains why a previously failed saved API is skipped until its setting changes.
pub const PREVIOUS_FAILURE_REASON: &str = "it failed during an earlier launch";

/// Explains which API replaced a saved choice and where the player can change it.
pub fn fallback_notice(
    requested: Backend,
    chosen: Backend,
    platform: Platform,
    reason: &str,
) -> String {
    format!(
        "{} could not start, so this launch uses {}. Update your graphics driver or choose another Graphics API in Video settings. Reason: {}",
        requested.label(platform),
        chosen.label(platform),
        reason
    )
}

/// Explains why Auto left an API that crashed in the last launch and how to try it again.
pub fn crash_notice(crashed: Backend, chosen: Backend, platform: Platform) -> String {
    format!(
        "The game stopped unexpectedly on {crashed}, so this launch uses {}. To try {crashed} again, choose Auto or {crashed} under Graphics API in Video settings, then restart.",
        chosen.label(platform),
        crashed = crashed.label(platform),
    )
}

// Keep the enum, names and complete registry together so a new API cannot be omitted.
macro_rules! backends {
    ($($variant:ident => ($name:literal, $label:literal)),+ $(,)?) => {
        /// APIs understood by the graphics policy; platform support is defined below.
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "lowercase")]
        pub enum Backend { $($variant),+ }
        impl Backend {
            /// Every backend in persisted Video choice order. Append new entries.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            /// The wgpu environment spelling for a single API.
            pub const fn name(self) -> &'static str { match self { $(Self::$variant => $name),+ } }
            /// The API name shown in Video settings on this platform.
            pub const fn label(self, platform: Platform) -> &'static str {
                if matches!((self, platform), (Self::Gl, Platform::Android)) { return "GLES"; }
                match self { $(Self::$variant => $label),+ }
            }
        }
    };
}
backends!(Vulkan => ("vulkan", "Vulkan"), Dx12 => ("dx12", "DirectX 12"), Metal => ("metal", "Metal"), Gl => ("gl", "OpenGL"));

impl Backend {
    /// Parses a single backend, rejecting lists and unsupported spellings.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|backend| backend.name() == value)
    }
}

/// Platforms with a native graphics-backend policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Windows,
    Linux,
    Android,
    Macos,
    Ios,
}

impl Platform {
    /// The current client platform; other Unix targets follow Linux's available APIs.
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "android") {
            Self::Android
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "ios") {
            Self::Ios
        } else {
            Self::Linux
        }
    }

    /// The platform subset of available APIs in default order.
    pub const fn backends(self) -> &'static [Backend] {
        match self {
            Self::Windows => &[Backend::Dx12, Backend::Vulkan, Backend::Gl],
            Self::Linux => &[Backend::Vulkan],
            Self::Android => &[Backend::Vulkan, Backend::Gl],
            Self::Macos | Self::Ios => &[Backend::Metal],
        }
    }

    /// Desktop OpenGL is opt-in. Android also tries GLES on devices without usable Vulkan.
    pub fn automatic_backends(self) -> &'static [Backend] {
        match self.backends() {
            [automatic @ .., Backend::Gl] if self != Self::Android => automatic,
            all => all,
        }
    }
}

/// Adapter identity and driver details recorded before device creation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Adapter {
    pub name: String,
    pub vendor: u32,
    pub device: u32,
    pub driver: String,
    pub driver_info: String,
    #[serde(default)]
    pub driver_version: String,
    #[serde(default)]
    pub integrated: bool,
}

/// Applies environment and Video overrides before platform defaults and crash exclusions.
/// Explicit choices bypass automatic filters, but must still be supported by this platform.
pub fn candidates(
    defaults: &[Backend],
    supported: &[Backend],
    environment: Option<&[Backend]>,
    video: Option<Backend>,
    sentinel_failed: &[Backend],
) -> Vec<Backend> {
    if let Some(explicit) = environment {
        return explicit
            .iter()
            .copied()
            .filter(|backend| supported.contains(backend))
            .collect();
    }
    if let Some(backend) = video {
        return supported
            .contains(&backend)
            .then_some(backend)
            .into_iter()
            .collect();
    }
    defaults
        .iter()
        .copied()
        .filter(|backend| supported.contains(backend) && !sentinel_failed.contains(backend))
        .collect()
}
