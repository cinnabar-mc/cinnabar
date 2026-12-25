//! Device inputs and the ordinary desktop render-distance recommendation.

use render_api::MAX_DEVICE_VIEW_DISTANCE_CHUNKS;

pub const MIN_RENDER_DISTANCE_CHUNKS: u8 = 5;
const SHARED_MEMORY_DISTANCE: u8 = 16;
const ANDROID_DEFAULT_RENDER_DISTANCE_CAP: u8 = 8;
const SHARED_MEMORY_THRESHOLD_BYTES: u64 = 350 * 1024 * 1024;
const GPU_BYTES_PER_CHUNK_SQUARED: f64 = 514_718.554_687_5;

/// Caps the first-launch recommended render distance on Android so 2-core mobile GPUs do not
/// start with heavy terrain coverage while still letting players raise the slider manually.
const fn platform_recommended_distance(recommended: u8, android: bool) -> u8 {
    if android && recommended > ANDROID_DEFAULT_RENDER_DISTANCE_CAP {
        ANDROID_DEFAULT_RENDER_DISTANCE_CAP
    } else {
        recommended
    }
}

/// Installed RAM and dedicated graphics memory, in bytes rather than current free memory.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderDistanceDevice {
    pub physical_memory_bytes: u64,
    pub dedicated_graphics_memory_bytes: u64,
    /// Platform type 2 can use the whole graphics-memory estimate; desktop uses half.
    pub use_full_graphics_memory: bool,
}

/// The ordinary device levels and their recommended first-launch selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenderDistanceDefaults {
    pub recommended: u8,
    pub native_maximum: u8,
}

impl Default for RenderDistanceDefaults {
    /// Missing device information uses the smallest selectable distance.
    fn default() -> Self {
        Self {
            recommended: MIN_RENDER_DISTANCE_CHUNKS,
            native_maximum: MIN_RENDER_DISTANCE_CHUNKS,
        }
    }
}

/// The farthest view distance vanilla offers a device with this much memory, whatever its GPU.
pub fn device_view_distance_chunks(physical_memory_bytes: u64) -> u8 {
    let device = RenderDistanceDevice {
        physical_memory_bytes,
        ..Default::default()
    };
    device.defaults().native_maximum
}

impl RenderDistanceDevice {
    /// Computes the recommendation separately from the RAM-limited list of levels.
    pub fn defaults(self) -> RenderDistanceDefaults {
        self.defaults_for_platform(cfg!(target_os = "android"))
    }

    /// Keeps the Android recommendation cap independent of the selectable device levels.
    fn defaults_for_platform(self, android: bool) -> RenderDistanceDefaults {
        if self.physical_memory_bytes == 0 {
            return RenderDistanceDefaults::default();
        }
        let ram_units = (self.physical_memory_bytes >> 10).wrapping_sub(0x180000) / 0xa00;
        let native_maximum = ((ram_units as f32).sqrt() as u32).clamp(
            MIN_RENDER_DISTANCE_CHUNKS as u32,
            MAX_DEVICE_VIEW_DISTANCE_CHUNKS as u32,
        ) as u8;
        let shared = self.dedicated_graphics_memory_bytes < SHARED_MEMORY_THRESHOLD_BYTES;
        let graphics_limit = if shared {
            SHARED_MEMORY_DISTANCE
        } else {
            let bytes =
                self.dedicated_graphics_memory_bytes >> u32::from(!self.use_full_graphics_memory);
            ((bytes as f64 / GPU_BYTES_PER_CHUNK_SQUARED).sqrt().round() as u32)
                .min(MAX_DEVICE_VIEW_DISTANCE_CHUNKS as u32) as u8
        };
        let limit = native_maximum.min(graphics_limit).max(7);
        let recommended = (MIN_RENDER_DISTANCE_CHUNKS + (limit - MIN_RENDER_DISTANCE_CHUNKS) / 2)
            .min(native_maximum);
        RenderDistanceDefaults {
            recommended: platform_recommended_distance(recommended, android),
            native_maximum,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_inputs_choose_the_recommendation_and_ram_levels_independently() {
        for (ram_gib, gpu_mib, full, expected) in [
            (2, 0, false, (9, 14)),
            (4, 0, false, (10, 32)),
            (8, 256, false, (10, 51)),
            (8, 4096, false, (28, 51)),
            (16, 4096, false, (35, 77)),
            (32, 8192, false, (48, 96)),
            (32, 8192, true, (50, 96)),
            (1, 0, false, (10, 96)),
        ] {
            let defaults = RenderDistanceDevice {
                physical_memory_bytes: ram_gib << 30,
                dedicated_graphics_memory_bytes: gpu_mib << 20,
                use_full_graphics_memory: full,
            }
            .defaults_for_platform(false);
            assert_eq!((defaults.recommended, defaults.native_maximum), expected);
        }
    }

    // Retail 1.26.63 logins claim 76 with the top memory tier. Their RAM was not recorded; 76 is
    // what a 16 GB PC gets once firmware reserves its part.
    #[test]
    fn device_view_distance_matches_a_retail_login() {
        for (mib, chunks) in [(16_256, 76), (32 << 10, 96)] {
            assert_eq!(device_view_distance_chunks(mib << 20), chunks);
        }
    }

    #[test]
    fn shared_memory_threshold_and_small_level_lists_are_exact() {
        let device = RenderDistanceDevice {
            physical_memory_bytes: 16 << 30,
            dedicated_graphics_memory_bytes: SHARED_MEMORY_THRESHOLD_BYTES - 1,
            use_full_graphics_memory: false,
        };
        assert_eq!(device.defaults_for_platform(false).recommended, 10);
        assert_eq!(
            RenderDistanceDevice {
                dedicated_graphics_memory_bytes: SHARED_MEMORY_THRESHOLD_BYTES,
                ..device
            }
            .defaults_for_platform(false)
            .recommended,
            12
        );
        assert_eq!(
            RenderDistanceDevice {
                physical_memory_bytes: 1536 << 20,
                ..device
            }
            .defaults_for_platform(false)
            .recommended,
            MIN_RENDER_DISTANCE_CHUNKS
        );
        assert_eq!(
            RenderDistanceDevice::default().defaults(),
            RenderDistanceDefaults::default()
        );
    }

    #[test]
    fn android_recommended_render_distance_caps_shared_memory_defaults() {
        let device = RenderDistanceDevice {
            physical_memory_bytes: 4 << 30,
            ..RenderDistanceDevice::default()
        };
        let desktop = device.defaults_for_platform(false);
        let android = device.defaults_for_platform(true);
        assert_eq!(android.recommended, 8);
        assert_eq!(android.native_maximum, desktop.native_maximum);
        assert_eq!(
            RenderDistanceDevice::default().defaults_for_platform(true),
            RenderDistanceDefaults::default()
        );
        assert_eq!(
            device.defaults().recommended,
            if cfg!(target_os = "android") { 8 } else { 10 }
        );
    }
}
