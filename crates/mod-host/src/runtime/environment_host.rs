//! The `environment` imports: local time, weather, lighting and fog, staged until the callback
//! succeeds.

use super::{State, cinnabar};
use anyhow::Result;

impl cinnabar::extension::environment::Host for State {
    /// Stages presentation weather under the same authority and budget as visual time.
    fn set_weather_override(
        &mut self,
        value: Option<cinnabar::extension::environment::Weather>,
    ) -> Result<Result<(), String>> {
        self.environment.write()?;
        if self.exclusive.environment {
            return Ok(Err(self.exclusive.refuse()));
        }
        if !self.grants.environment {
            return Ok(Err("environment capability denied".into()));
        }
        self.environment.pending_weather = Some(value);
        Ok(Ok(()))
    }

    fn set_fullbright(&mut self, enabled: bool) -> Result<Result<(), String>> {
        self.environment.write()?;
        if !self.grants.fullbright {
            return Ok(Err("fullbright capability denied".into()));
        }
        self.environment.pending_fullbright = Some(enabled);
        Ok(Ok(()))
    }

    /// Stages fog suppression under the environment grant and the shared import budget.
    ///
    /// Suppression is a set the loaded mods combine, so it takes no part in the exclusive
    /// ownership that time and weather use.
    fn set_fog_suppression(
        &mut self,
        mediums: cinnabar::extension::environment::FogMediums,
    ) -> Result<Result<(), String>> {
        self.environment.write()?;
        if !self.grants.environment {
            return Ok(Err("environment capability denied".into()));
        }
        self.environment.stage_fog_suppression(mediums);
        Ok(Ok(()))
    }

    /// Validate the entire replacement before touching a previous staged request.
    fn set_hidden_visuals(&mut self, names: Vec<String>) -> Result<Result<(), String>> {
        use mod_api::presentation::{HiddenVisuals, MAX_HIDDEN_VISUALS, MAX_VISUAL_NAME_BYTES};

        self.environment.write()?;
        if !self.grants.environment {
            return Ok(Err("environment capability denied".into()));
        }
        if names.len() > MAX_HIDDEN_VISUALS {
            return Ok(Err("too many visual names".into()));
        }
        let mut hidden = HiddenVisuals::default();
        for name in names {
            if name.len() > MAX_VISUAL_NAME_BYTES {
                return Ok(Err("visual name too long".into()));
            }
            match name.as_str() {
                "nausea" => hidden.nausea = true,
                "blindness" => hidden.blindness = true,
                "darkness" => hidden.darkness = true,
                "night-vision" => hidden.night_vision = true,
                "movement-speed-fov" => hidden.movement_speed_fov = true,
                _ => return Ok(Err("unknown visual name".into())),
            }
        }
        self.environment.pending_hidden_visuals = Some(hidden);
        Ok(Ok(()))
    }

    /// Stages a fixed visual clock only with explicit authority and a valid tick.
    fn set_time_override(&mut self, ticks: Option<u32>) -> Result<Result<(), String>> {
        self.environment.write()?;
        if self.exclusive.environment {
            return Ok(Err(self.exclusive.refuse()));
        }
        if !self.grants.environment {
            return Ok(Err("environment capability denied".into()));
        }
        if ticks.is_some_and(|tick| tick >= mod_api::BEDROCK_DAY_TICKS) {
            return Ok(Err("time override must be within one Bedrock day".into()));
        }
        self.environment.pending_time = Some(ticks);
        Ok(Ok(()))
    }
}
