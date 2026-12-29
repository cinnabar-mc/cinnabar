//! Measured API preferences for Auto. A preference only orders one GPU's own APIs: unlike a driver
//! rule, it never marks the other API as unsafe or changes which GPU ranks first.

use super::{AMD_PCI_VENDOR, Adapter, Backend, Platform};

/// GPUs whose fastest measured API is not the first in their platform's order.
struct Preference {
    platform: Platform,
    vendor: u32,
    devices: &'static [u32],
    /// Part of the measured driver's name, so a translation layer over the same GPU never matches.
    driver: &'static str,
    backend: Backend,
    reason: &'static str,
}

/// Discrete Polaris 10, 11, 12, 20, 21 and 30 devices named in the PCI ID Repository. Polaris 22,
/// which Intel packages with its own driver releases, keeps the platform's order.
const POLARIS: &[u32] = &[
    // Ellesmere, including the RX 470, 480, 570, 580 and 590.
    0x67c0, 0x67c2, 0x67c4, 0x67c7, 0x67ca, 0x67cc, 0x67cf, 0x67d0, 0x67d4, 0x67d7, 0x67df, 0x6fdf,
    // Baffin, including the RX 460 and 560.
    0x67e0, 0x67e1, 0x67e3, 0x67e8, 0x67e9, 0x67eb, 0x67ef, 0x67ff,
    // Lexa, including the RX 540 and 550.
    0x6980, 0x6981, 0x6985, 0x6986, 0x6987, 0x698f, 0x6995, 0x699f,
];

const PREFERENCES: &[Preference] = &[Preference {
    platform: Platform::Windows,
    vendor: AMD_PCI_VENDOR,
    devices: POLARIS,
    driver: "AMD proprietary",
    backend: Backend::Vulkan,
    reason: "AMD Polaris GPUs draw frames faster with Vulkan than with DX12",
}];

/// Why Auto tries `backend` first on this adapter; `None` keeps the platform's order.
pub fn reason(platform: Platform, backend: Backend, adapter: &Adapter) -> Option<&'static str> {
    PREFERENCES
        .iter()
        .find(|preference| {
            preference.platform == platform
                && preference.backend == backend
                && preference.vendor == adapter.vendor
                && preference.devices.contains(&adapter.device)
                && adapter.driver.contains(preference.driver)
        })
        .map(|preference| preference.reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics_backend::{INTEL_PCI_VENDOR, NVIDIA_PCI_VENDOR, blocklist};

    /// An adapter as its Windows Vulkan driver lists it.
    fn adapter(vendor: u32, device: u32, driver: &str) -> Adapter {
        Adapter {
            name: "synthetic GPU".into(),
            vendor,
            device,
            driver: driver.into(),
            driver_info: "26.3.1 (AMD proprietary shader compiler)".into(),
            driver_version: "2.0.353".into(),
            integrated: false,
        }
    }

    const AMD_DRIVER: &str = "AMD proprietary driver";

    #[test]
    fn only_polaris_on_windows_prefers_vulkan() {
        for device in [
            0x67df, 0x6fdf, 0x67ef, 0x67ff, 0x6980, 0x6987, 0x6995, 0x699f,
        ] {
            let gpu = adapter(AMD_PCI_VENDOR, device, AMD_DRIVER);
            let preferred = |platform, backend| reason(platform, backend, &gpu).is_some();
            assert!(preferred(Platform::Windows, Backend::Vulkan), "{device:#x}");
            assert!(!preferred(Platform::Windows, Backend::Dx12), "{device:#x}");
            assert!(!preferred(Platform::Linux, Backend::Vulkan), "{device:#x}");
        }
        for (name, vendor, device) in [
            ("Vega 56", AMD_PCI_VENDOR, 0x687f),
            ("Vega M", AMD_PCI_VENDOR, 0x694c),
            ("RX 5500", AMD_PCI_VENDOR, 0x7340),
            ("RX 6600 XT", AMD_PCI_VENDOR, 0x73ff),
            ("RTX 5070", NVIDIA_PCI_VENDOR, 0x2f04),
            ("Arc A770", INTEL_PCI_VENDOR, 0x56a0),
            ("Adreno", 0x5143, 0x0c36),
            ("another vendor's 0x67df", NVIDIA_PCI_VENDOR, 0x67df),
        ] {
            let gpu = adapter(vendor, device, AMD_DRIVER);
            for backend in Backend::ALL {
                assert_eq!(reason(Platform::Windows, *backend, &gpu), None, "{name}");
            }
        }
    }

    /// Vulkan layered over DX12 lists the same PCI identity without the measured driver.
    #[test]
    fn an_unmeasured_driver_keeps_the_platform_order() {
        for driver in ["Dozen", "?", ""] {
            let gpu = adapter(AMD_PCI_VENDOR, 0x67df, driver);
            assert_eq!(reason(Platform::Windows, Backend::Vulkan, &gpu), None);
        }
    }

    /// A rule against DX12 would rank an integrated GPU above Polaris once Vulkan has crashed.
    #[test]
    fn a_preferred_gpu_has_no_driver_rule_against_its_other_apis() {
        for preference in PREFERENCES {
            let automatic = preference.platform.automatic_backends();
            assert!(automatic.contains(&preference.backend));
            for device in preference.devices {
                let gpu = adapter(preference.vendor, *device, preference.driver);
                for backend in automatic {
                    assert_eq!(
                        blocklist::rejection(preference.platform, *backend, &gpu),
                        None,
                        "{device:#x}"
                    );
                }
            }
        }
    }
}
