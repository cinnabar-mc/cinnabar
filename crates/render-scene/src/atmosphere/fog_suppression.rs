//! Local removal of distance fog.

use super::AtmosphereFrame;

/// Fog start and end, in blocks, of a frame without fog: beyond any view distance, and far enough
/// apart that the density shader packs derive from them is nearly zero.
const NO_FOG_RANGE: [f32; 2] = [1.0e6, 2.0e6];

impl AtmosphereFrame {
    /// Moves distance fog out of reach, keeping its colour, the camera medium and every other
    /// channel.
    #[must_use]
    pub fn without_distance_fog(mut self) -> Self {
        [self.fog_color_start.w, self.fog_end_time.x] = NO_FOG_RANGE;
        self
    }
}

#[cfg(test)]
mod tests {
    use crate::AtmosphereFrame;
    use meshing::CameraMedium;

    #[test]
    fn removed_fog_reaches_no_fragment_and_keeps_every_other_channel() {
        for medium in [
            CameraMedium::Air,
            CameraMedium::Water,
            CameraMedium::Lava,
            CameraMedium::PowderSnow,
        ] {
            let mut foggy =
                AtmosphereFrame::from_bedrock_time(6_000.0, 0.25, 0.5).with_camera_medium(medium);
            let clear = foggy.without_distance_fog();
            assert!(clear.fog_start() >= 1.0e6);
            // Shader packs read fog density as the inverse of this span.
            assert!(clear.fog_end() - clear.fog_start() >= 1.0e6);
            foggy.fog_color_start.w = clear.fog_start();
            foggy.fog_end_time.x = clear.fog_end();
            assert_eq!(clear, foggy, "{medium:?}");
            assert_eq!(clear.camera_medium(), medium);
        }
    }
}
