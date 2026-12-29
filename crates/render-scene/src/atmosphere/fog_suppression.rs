//! Local removal of distance fog.

use super::AtmosphereFrame;

/// Fog start and end, in blocks, of a frame without fog: beyond any view distance, and far enough
/// apart that the density shader packs derive from them is nearly zero.
const NO_FOG_RANGE: [f32; 2] = [1.0e6, 2.0e6];

impl AtmosphereFrame {
    /// Moves only the start of ordinary air fog. Water and hazardous media use their
    /// own visibility ranges. Suppressed fog must stay out of reach.
    #[must_use]
    pub fn with_air_fog_start(mut self, fraction: f32) -> Self {
        if self.camera_medium() == meshing::CameraMedium::Air
            && (0.0..1.0).contains(&fraction)
            && self.fog_end() > 0.0
            && self.fog_end() < NO_FOG_RANGE[0]
        {
            self.fog_color_start.w = self.fog_end() * fraction;
        }
        self
    }

    /// Hides the star field without changing daylight, celestial time or weather.
    #[must_use]
    pub fn without_stars(mut self) -> Self {
        self.sky_extra.x = 0.0;
        self.liquid_distance.y = 1.0;
        self
    }

    /// Packs compute their own night brightness, so they also need the explicit switch.
    #[must_use]
    pub fn stars_enabled(self) -> bool {
        self.liquid_distance.y == 0.0
    }

    /// The celestial sprites can be hidden without changing sunlight or the moon phase.
    #[must_use]
    pub fn without_sun_and_moon(mut self) -> Self {
        self.liquid_distance.z = 1.0;
        self
    }

    #[must_use]
    pub fn sun_and_moon_enabled(self) -> bool {
        self.liquid_distance.z == 0.0
    }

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
    fn sky_detail_options_only_touch_their_own_channels() {
        let night = AtmosphereFrame::from_bedrock_time(18_000.0, 0.0, 0.0);
        assert!(night.star_brightness() > 0.0);
        let mut hidden = night.without_stars();
        assert_eq!(hidden.star_brightness(), 0.0);
        assert!(!hidden.stars_enabled() && hidden.sun_and_moon_enabled());
        hidden.liquid_distance.y = 0.0;
        hidden.sky_extra.x = night.star_brightness();
        assert_eq!(hidden, night);
        let mut hidden = night.without_sun_and_moon();
        assert!(hidden.stars_enabled() && !hidden.sun_and_moon_enabled());
        hidden.liquid_distance.z = 0.0;
        assert_eq!(hidden, night);
        for fraction in [0.2, 0.4, 0.6, 0.8] {
            let mut changed = night.with_air_fog_start(fraction);
            assert_eq!(changed.fog_start(), night.fog_end() * fraction);
            changed.fog_color_start.w = night.fog_start();
            assert_eq!(changed, night);
        }
        for medium in [
            CameraMedium::Water,
            CameraMedium::Lava,
            CameraMedium::PowderSnow,
        ] {
            let immersed = night.with_camera_medium(medium);
            assert_eq!(immersed.with_air_fog_start(0.8), immersed);
        }
        let off = night.without_distance_fog();
        assert_eq!(off.with_air_fog_start(0.8), off);
        assert_eq!(night.with_air_fog_start(f32::NAN), night);
    }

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
