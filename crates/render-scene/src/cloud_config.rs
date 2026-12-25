use assets::CloudQuality;

const NATIVE_CLOUD_MESH_SIZE: u16 = 64;
const NATIVE_RENDER_CHUNK_MARGIN: f32 = 16.0;

/// Camera-adjusted `RENDER_DISTANCE` used directly by classic cloud DistanceControl.
///
/// Vanilla's render distance recalculation removes a distance-dependent
/// margin, applies the caller coefficient, optionally caps it with the platform
/// coefficient, then enforces a minimum of 40 blocks. The caller/platform option
/// admission is separate: this function deliberately does not invent defaults.
#[must_use]
pub fn adjusted_cloud_distance_blocks(
    render_distance_blocks: f32,
    coefficient: f32,
    platform_coefficient: Option<f32>,
) -> Option<f32> {
    // The native cached input is a non-negative signed integer in blocks. Reject
    // unusual application inputs instead of silently converting fractional/NaN
    // values into a shader uniform.
    if !render_distance_blocks.is_finite()
        || render_distance_blocks < 0.0
        || render_distance_blocks >= i32::MAX as f32
        || render_distance_blocks.fract() != 0.0
        || !coefficient.is_finite()
    {
        return None;
    }
    let margin = if render_distance_blocks <= 64.0 {
        render_distance_blocks * 0.015625 * 4.0
    } else if render_distance_blocks <= 80.0 {
        8.0
    } else {
        NATIVE_RENDER_CHUNK_MARGIN
    };
    let unscaled = render_distance_blocks - margin;
    let mut adjusted = unscaled * coefficient;
    if !adjusted.is_finite() {
        return None;
    }
    if let Some(platform_coefficient) = platform_coefficient {
        let cap = unscaled * platform_coefficient;
        if !platform_coefficient.is_finite() || !cap.is_finite() {
            return None;
        }
        adjusted = adjusted.min(cap);
    }
    Some(adjusted.max(40.0))
}

/// Ordinary camera distance from the server-confirmed chunk radius in blocks.
/// Vanilla stores the player's chunk radius as packet radius + one chunk;
/// it converts this to blocks before applying its far-chunk margin.
/// The publisher's residency radius and the selected video setting are not
/// substitutes for this input. Optional platform admission remains separate.
#[must_use]
pub fn adjusted_player_render_distance_blocks(confirmed_blocks: f32) -> Option<f32> {
    if !confirmed_blocks.is_finite() || confirmed_blocks < 0.0 {
        return None;
    }
    adjusted_cloud_distance_blocks(confirmed_blocks + NATIVE_RENDER_CHUNK_MARGIN, 1.0, None)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CloudRenderConfig {
    quality: CloudQuality,
    grid_size: u8,
    mesh_size: u16,
    distance_scale: u8,
    distance_control: bool,
    lighting: bool,
}

impl CloudRenderConfig {
    #[must_use]
    pub const fn native(quality: CloudQuality) -> Self {
        let (grid_size, distance_scale) = match quality {
            CloudQuality::Low => (1, 2),
            CloudQuality::Medium => (2, 3),
            CloudQuality::High => (3, 3),
            CloudQuality::Ultra => (4, 3),
        };
        Self {
            quality,
            grid_size,
            mesh_size: NATIVE_CLOUD_MESH_SIZE,
            distance_scale,
            distance_control: true,
            lighting: true,
        }
    }

    /// Vanilla's feature-disabled Fancy cloud route. Advanced
    /// renderer quality selection is a separate, still-open parity gate.
    #[must_use]
    pub const fn legacy_fancy() -> Self {
        Self {
            grid_size: 1,
            ..Self::native(CloudQuality::High)
        }
    }

    #[must_use]
    pub const fn quality(self) -> CloudQuality {
        self.quality
    }

    #[must_use]
    pub const fn grid_size(self) -> u8 {
        self.grid_size
    }

    #[must_use]
    pub const fn mesh_size(self) -> u16 {
        self.mesh_size
    }

    #[must_use]
    pub const fn distance_scale(self) -> u8 {
        self.distance_scale
    }

    #[must_use]
    pub const fn distance_control(self) -> bool {
        self.distance_control
    }

    #[must_use]
    pub const fn lighting(self) -> bool {
        self.lighting
    }
}

impl Default for CloudRenderConfig {
    fn default() -> Self {
        Self::native(CloudQuality::default())
    }
}
