//! Hardware classes that size optional rendering work.

const GIB: u64 = 1 << 30;

/// The selected graphics adapter's class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuKind {
    /// Software, virtual or missing.
    Virtual,
    /// Draws from system RAM; every such GPU that Apple did not make.
    Shared,
    Apple,
    Discrete,
}

/// The kind of device the client runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevicePlatform {
    Computer,
    /// An iPhone or iPad.
    Ios,
    Android,
}

impl DevicePlatform {
    /// The platform this build targets.
    pub const CURRENT: Self = if cfg!(target_os = "android") {
        Self::Android
    } else if cfg!(target_os = "ios") {
        Self::Ios
    } else {
        Self::Computer
    };
}

/// The device facts that decide its [`HardwareTier`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HardwareFacts {
    pub gpu: GpuKind,
    pub platform: DevicePlatform,
    /// Installed RAM, 0 when unknown.
    pub physical_memory_bytes: u64,
    /// Memory of a discrete GPU, 0 when unknown.
    pub dedicated_graphics_memory_bytes: u64,
}

/// How much optional rendering work a device can take.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HardwareTier {
    Low,
    Mid,
    High,
}

impl HardwareTier {
    /// The tier of a device; unknown memory counts as the smallest.
    #[must_use]
    pub const fn classify(facts: HardwareFacts) -> Self {
        if facts.physical_memory_bytes <= 4 * GIB
            || matches!(facts.platform, DevicePlatform::Android)
        {
            return Self::Low;
        }
        match facts.gpu {
            GpuKind::Virtual | GpuKind::Shared => Self::Low,
            // Splits 18 GiB from 24 GiB models; Linux reports less RAM than is installed.
            GpuKind::Apple
                if matches!(facts.platform, DevicePlatform::Computer)
                    && facts.physical_memory_bytes >= 20 * GIB =>
            {
                Self::High
            }
            GpuKind::Apple => Self::Mid,
            GpuKind::Discrete => match nominal_gib(facts.dedicated_graphics_memory_bytes) {
                0..=2 => Self::Low,
                3..=6 => Self::Mid,
                _ => Self::High,
            },
        }
    }

    /// World pixels to draw by default, or `None` for every output pixel.
    #[must_use]
    pub const fn world_pixel_budget(self) -> Option<u32> {
        match self {
            Self::Low => Some(1920 * 1080),
            Self::Mid => Some(2560 * 1440),
            Self::High => None,
        }
    }
}

/// The advertised size of a graphics card. Drivers report slightly less than it, or up to
/// 256 MiB more when they list the CPU-visible window as a separate Vulkan heap.
const fn nominal_gib(bytes: u64) -> u64 {
    bytes.saturating_add(GIB / 2) / GIB
}

/// Recognizes Apple hardware through its vendor ID or Vulkan driver and adapter names.
#[must_use]
pub fn apple_gpu_identity(vendor: u32, driver: &str, name: &str) -> bool {
    const APPLE_VENDOR_ID: u32 = 0x106B;
    vendor == APPLE_VENDOR_ID || driver == "Honeykrisp" || name.starts_with("Apple ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use DevicePlatform::{Android, Computer, Ios};

    const MIB: u64 = 1 << 20;

    fn tier(gpu: GpuKind, platform: DevicePlatform, ram: u64, vram: u64) -> HardwareTier {
        HardwareTier::classify(HardwareFacts {
            gpu,
            platform,
            physical_memory_bytes: ram,
            dedicated_graphics_memory_bytes: vram,
        })
    }

    /// Dedicated memory alone separates discrete cards, whatever the driver adds or withholds.
    #[test]
    fn discrete_tiers_follow_the_advertised_card_size() {
        for (vram_mib, expected) in [
            (0, HardwareTier::Low),
            (2048, HardwareTier::Low),
            (2048 + 256, HardwareTier::Low),
            (3072, HardwareTier::Mid),
            (4096, HardwareTier::Mid),
            (6144 - 128, HardwareTier::Mid),
            (6144 + 256, HardwareTier::Mid),
            (8192 - 256, HardwareTier::High),
            (24576, HardwareTier::High),
        ] {
            for ram in [8 * GIB, 16 * GIB, 64 * GIB] {
                assert_eq!(
                    tier(GpuKind::Discrete, Computer, ram, vram_mib * MIB),
                    expected,
                    "{vram_mib} MiB"
                );
            }
        }
    }

    /// 4 GiB of RAM or less is low end whatever the GPU, as is RAM that could not be read.
    #[test]
    fn little_or_unknown_ram_is_low() {
        for gpu in [
            GpuKind::Virtual,
            GpuKind::Shared,
            GpuKind::Apple,
            GpuKind::Discrete,
        ] {
            for ram in [0, 3 * GIB, 4 * GIB] {
                assert_eq!(tier(gpu, Computer, ram, 24 * GIB), HardwareTier::Low);
            }
        }
        assert_eq!(
            tier(GpuKind::Discrete, Computer, 4 * GIB + 1, 24 * GIB),
            HardwareTier::High
        );
    }

    /// Unified memory lifts only Apple desktops and laptops to the top tier.
    #[test]
    fn unified_memory_counts_only_for_apple_computers() {
        let apple = |platform, ram| tier(GpuKind::Apple, platform, ram, 0);
        for (ram, expected) in [
            (18 * GIB, HardwareTier::Mid),
            (20 * GIB - 1, HardwareTier::Mid),
            (20 * GIB, HardwareTier::High),
            // About what Linux reports on a 24 GiB Mac.
            (23 * GIB, HardwareTier::High),
            (23 * GIB + GIB / 2, HardwareTier::High),
            (24 * GIB, HardwareTier::High),
        ] {
            assert_eq!(apple(Computer, ram), expected, "{ram} bytes");
        }
        assert_eq!(apple(Ios, 24 * GIB), HardwareTier::Mid);
        for gpu in [GpuKind::Virtual, GpuKind::Shared] {
            assert_eq!(tier(gpu, Computer, 128 * GIB, 0), HardwareTier::Low);
        }
    }

    /// Android stays low end even where an emulator exposes the host's GPU.
    #[test]
    fn android_is_always_low() {
        for gpu in [
            GpuKind::Virtual,
            GpuKind::Shared,
            GpuKind::Apple,
            GpuKind::Discrete,
        ] {
            assert_eq!(tier(gpu, Android, 32 * GIB, 16 * GIB), HardwareTier::Low);
        }
    }
}
