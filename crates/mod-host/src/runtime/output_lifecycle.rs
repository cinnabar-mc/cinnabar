//! Pending outputs and retained values follow the lifecycle of their owning subsystem.

#[derive(Default)]
pub(super) struct Environment {
    pub surface_rules: Vec<mod_api::terrain_surface::Rule>,
    pub pending_surface_rules: Option<Vec<mod_api::terrain_surface::Rule>>,
    pub time_override: Option<u32>,
    pub pending_time: Option<Option<u32>>,
    pub weather_override: Option<super::cinnabar::extension::environment::Weather>,
    pub pending_weather: Option<Option<super::cinnabar::extension::environment::Weather>>,
    pub fullbright: bool,
    pub pending_fullbright: Option<bool>,
    pub fog_suppression: mod_render::FogSuppression,
    pub pending_fog_suppression: Option<mod_render::FogSuppression>,
    pub hidden_visuals: mod_api::presentation::HiddenVisuals,
    pub pending_hidden_visuals: Option<mod_api::presentation::HiddenVisuals>,
    pub writes: u32,
}

#[derive(Default)]
pub(super) struct Movement {
    pub snapshot: Option<crate::GameplayMovementSnapshot>,
    pub pending_jump: bool,
    pub pending_jump_cancel: bool,
    pub jump_cancel: bool,
    pub jump_pulse: bool,
    pub writes: u32,
}

impl Environment {
    /// Revalidates exclusive presentation ownership at the publication boundary.
    pub(super) fn accept(&mut self, transaction: Self, blocked: bool) {
        self.pending_surface_rules = transaction.pending_surface_rules;
        self.pending_fullbright = transaction.pending_fullbright;
        self.pending_fog_suppression = transaction.pending_fog_suppression;
        self.pending_hidden_visuals = transaction.pending_hidden_visuals;
        if !blocked {
            self.pending_time = transaction.pending_time;
            self.pending_weather = transaction.pending_weather;
        }
    }

    /// Drops failed override writes without revoking the last committed environment.
    pub fn rollback(&mut self) {
        let Self {
            surface_rules: _,
            pending_surface_rules,
            time_override: _,
            pending_time,
            weather_override: _,
            pending_weather,
            fullbright: _,
            pending_fullbright,
            fog_suppression: _,
            pending_fog_suppression,
            hidden_visuals: _,
            pending_hidden_visuals,
            writes,
        } = self;
        *pending_surface_rules = None;
        *pending_time = None;
        *pending_weather = None;
        *pending_fullbright = None;
        *pending_fog_suppression = None;
        *pending_hidden_visuals = None;
        *writes = 0;
    }

    /// Stages the mediums whose distance fog the mod skips, replacing its previous request.
    pub fn stage_fog_suppression(
        &mut self,
        mediums: super::cinnabar::extension::environment::FogMediums,
    ) {
        use super::cinnabar::extension::environment::FogMediums;
        self.pending_fog_suppression = Some(mod_render::FogSuppression {
            air: mediums.contains(FogMediums::AIR),
            water: mediums.contains(FogMediums::WATER),
            lava: mediums.contains(FogMediums::LAVA),
            powder_snow: mediums.contains(FogMediums::POWDER_SNOW),
        });
    }

    /// Charges all environment imports against their shared callback allowance.
    pub fn write(&mut self) -> anyhow::Result<()> {
        self.writes += 1;
        anyhow::ensure!(
            self.writes <= mod_api::MAX_IMPORT_WRITES,
            "environment import budget exhausted"
        );
        Ok(())
    }
    /// Drops frame-only staging while retaining successfully published overrides.
    pub fn begin_frame(&mut self) {
        self.pending_fullbright = None;
        self.pending_fog_suppression = None;
        self.pending_hidden_visuals = None;
    }
    /// Starts the shared environment import budget for one guest callback.
    pub fn begin_callback(&mut self) {
        self.pending_surface_rules = None;
        self.writes = 0;
    }
    /// Publishes staged retained values only after a successful frame or event.
    pub fn commit(&mut self) {
        if let Some(rules) = self.pending_surface_rules.take() {
            self.surface_rules = rules;
        }
        if let Some(enabled) = self.pending_fullbright.take() {
            self.fullbright = enabled;
        }
        if let Some(hidden) = self.pending_hidden_visuals.take() {
            self.hidden_visuals = hidden;
        }
        if let Some(fog) = self.pending_fog_suppression.take() {
            self.fog_suppression = fog;
        }
        if let Some(value) = self.pending_weather.take() {
            self.weather_override = value;
        }
        if let Some(ticks) = self.pending_time.take() {
            self.time_override = ticks;
        }
    }
    /// Discards all staged and committed authority after revocation or a trap.
    pub fn revoke(&mut self) {
        *self = Self::default();
    }
}

impl Movement {
    /// Charges movement requests against their callback allowance.
    pub fn write(&mut self) -> anyhow::Result<()> {
        self.writes += 1;
        anyhow::ensure!(
            self.writes <= mod_api::MAX_IMPORT_WRITES,
            "movement import budget exhausted"
        );
        Ok(())
    }
    /// Every movement output and observation belongs to one frame.
    pub fn begin_frame(&mut self) {
        *self = Self::default();
    }
    /// Resets the movement import allowance for one guest callback.
    pub fn begin_callback(&mut self) {
        self.writes = 0;
    }
    /// Releases callback observations without erasing the successful frame output.
    pub fn finish_frame(&mut self) {
        self.snapshot = None;
    }
    /// A cancellation takes precedence over a jump requested in the same frame.
    pub fn commit_frame(&mut self) {
        self.jump_cancel = std::mem::take(&mut self.pending_jump_cancel);
        self.jump_pulse = std::mem::take(&mut self.pending_jump) && !self.jump_cancel;
    }
    /// Revocation removes staged and published movement output together.
    pub fn revoke(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests;
