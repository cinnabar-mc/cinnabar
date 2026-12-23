//! Far-terrain policy shared by settings, both menus and far terrain itself.

/// The Far Terrain modes in their stable saved order. Retired settings keys are ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FarTerrainMode {
    /// On only when the render distance asks for more than this device meshes in full
    /// detail by default; otherwise exactly as Off.
    Auto,
    On,
    Off,
}

impl FarTerrainMode {
    /// Far terrain requires an explicit player choice before it runs.
    pub const DEFAULT: Self = Self::Off;

    /// Every mode, in saved order.
    pub const ALL: [Self; 3] = [Self::Auto, Self::On, Self::Off];

    /// The mode saved as `index`; an unknown index reads as the default.
    #[must_use]
    pub const fn from_index(index: i32) -> Self {
        match index {
            0 => Self::Auto,
            1 => Self::On,
            _ => Self::DEFAULT,
        }
    }

    #[must_use]
    pub const fn index(self) -> i32 {
        self as i32
    }

    /// True when far terrain runs at `render_distance` requested chunks on `tier`.
    #[must_use]
    pub const fn enabled(self, render_distance: u32, tier: DeviceTier) -> bool {
        match self {
            Self::Auto => render_distance > tier.auto_full_detail_chunks(),
            Self::On => true,
            Self::Off => false,
        }
    }
}

/// How much far-terrain work a device can take, judged by its recommended render distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceTier {
    Low,
    Mid,
    High,
}

impl DeviceTier {
    /// Below 16 recommended chunks is low end, below 32 mid range, the rest high end.
    #[must_use]
    pub const fn from_recommended_render_distance(chunks: u8) -> Self {
        if chunks < 16 {
            Self::Low
        } else if chunks < 32 {
            Self::Mid
        } else {
            Self::High
        }
    }

    /// Chunks of cached terrain this tier draws past what the server loaded.
    #[must_use]
    pub const fn far_reach_chunks(self) -> u32 {
        match self {
            Self::Low => 32,
            Self::Mid => 96,
            Self::High => 255,
        }
    }

    /// The most GPU memory far-terrain tiles may take, including the old buffers kept alive
    /// while grown ones are filled.
    #[must_use]
    pub const fn far_terrain_gpu_bytes(self) -> u64 {
        match self {
            Self::Low => 36 << 20,
            Self::Mid => 144 << 20,
            Self::High => 288 << 20,
        }
    }
}

/// The farthest horizon on any device, in chunks from the player.
pub const MAX_FAR_HORIZON_CHUNKS: u32 = 255;

/// The "Full-detail distance" setting's Auto value; other values are chunks.
pub const FULL_DETAIL_AUTO: u32 = 0;

/// The full-detail distances the Advanced setting offers besides Auto, in chunks. The
/// smallest stays beyond the 12-chunk actor render distance, so entities always stand on
/// full-detail terrain.
pub const MIN_FULL_DETAIL_CHUNKS: u32 = 16;
pub const MAX_FULL_DETAIL_CHUNKS: u32 = 64;
pub const FULL_DETAIL_STEP_CHUNKS: u32 = 16;

impl DeviceTier {
    /// Chunks meshed in full detail when the setting is Auto.
    #[must_use]
    pub const fn auto_full_detail_chunks(self) -> u32 {
        match self {
            Self::Low => 24,
            Self::Mid => 32,
            Self::High => 48,
        }
    }
}

/// The radius meshed in full detail, or `None` when everything within the render distance
/// is: the setting (Auto picks by tier), capped at the render distance.
#[must_use]
pub const fn full_detail_chunks(
    setting: u32,
    render_distance: u32,
    tier: DeviceTier,
) -> Option<u32> {
    let chosen = if setting == FULL_DETAIL_AUTO {
        tier.auto_full_detail_chunks()
    } else if setting < MIN_FULL_DETAIL_CHUNKS {
        MIN_FULL_DETAIL_CHUNKS
    } else {
        setting
    };
    if chosen < render_distance {
        Some(chosen)
    } else {
        None
    }
}

/// How far far terrain is drawn: the tier's reach past the radius the server loaded. The
/// render distance, which is what the server is asked for, has no part in it.
#[must_use]
pub const fn far_horizon_chunks(loaded_radius: u32, tier: DeviceTier) -> u32 {
    let wanted = loaded_radius.saturating_add(tier.far_reach_chunks());
    if loaded_radius > MAX_FAR_HORIZON_CHUNKS {
        loaded_radius
    } else if wanted < MAX_FAR_HORIZON_CHUNKS {
        wanted
    } else {
        MAX_FAR_HORIZON_CHUNKS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The horizon extends what the server loaded by the tier's reach, up to one maximum.
    #[test]
    fn horizon_extends_the_loaded_radius_by_the_tier() {
        assert_eq!(far_horizon_chunks(12, DeviceTier::Low), 44);
        assert_eq!(far_horizon_chunks(12, DeviceTier::Mid), 108);
        assert_eq!(
            far_horizon_chunks(12, DeviceTier::High),
            MAX_FAR_HORIZON_CHUNKS
        );
        assert_eq!(
            far_horizon_chunks(MAX_FAR_HORIZON_CHUNKS, DeviceTier::Low),
            MAX_FAR_HORIZON_CHUNKS
        );
        assert!(
            far_horizon_chunks(300, DeviceTier::Low) >= 300,
            "loaded columns past the maximum keep their far drawer"
        );
        assert_eq!(
            DeviceTier::from_recommended_render_distance(10),
            DeviceTier::Low
        );
        assert_eq!(
            DeviceTier::from_recommended_render_distance(28),
            DeviceTier::Mid
        );
        assert_eq!(
            DeviceTier::from_recommended_render_distance(48),
            DeviceTier::High
        );
    }

    /// Auto runs far terrain only past the tier's automatic full-detail radius.
    #[test]
    fn auto_enables_only_past_the_full_detail_radius() {
        for tier in [DeviceTier::Low, DeviceTier::Mid, DeviceTier::High] {
            let threshold = tier.auto_full_detail_chunks();
            assert!(!FarTerrainMode::Auto.enabled(threshold, tier));
            assert!(FarTerrainMode::Auto.enabled(threshold + 1, tier));
            assert!(FarTerrainMode::On.enabled(8, tier));
            assert!(!FarTerrainMode::Off.enabled(255, tier));
        }
    }

    /// Explicit mode indices retain their stable values through storage round trips.
    #[test]
    fn explicit_modes_round_trip_through_saved_indices() {
        assert_eq!(FarTerrainMode::from_index(1), FarTerrainMode::On);
        assert_eq!(FarTerrainMode::from_index(0), FarTerrainMode::Auto);
        for mode in FarTerrainMode::ALL {
            assert_eq!(FarTerrainMode::from_index(mode.index()), mode);
        }
        for unknown in [i32::MIN, -1, FarTerrainMode::ALL.len() as i32, i32::MAX] {
            assert_eq!(FarTerrainMode::from_index(unknown), FarTerrainMode::Off);
        }
    }
}
