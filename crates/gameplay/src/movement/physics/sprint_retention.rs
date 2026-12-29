use super::*;

impl LocalPhysicsController {
    /// Runs `respawn`, which replaces the prediction but not the last move and its start, by which
    /// the next sprint is judged.
    pub(crate) fn respawn_keeping_sprint_origin<T>(
        &mut self,
        respawn: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let modes = self.modes;
        let requested = self.state.as_ref().map(|state| state.requested_movement);
        let result = respawn(self);
        self.modes.keep_sprint_origin(&modes);
        if let (Some(state), Some(requested)) = (self.state.as_mut(), requested) {
            state.requested_movement = requested;
        }
        result
    }

    /// Vanilla skips the sprint stop while the preceding swimming flag and this
    /// tick's body-water sensing are set.
    pub(crate) fn retains_swim_sprint(
        &self,
        world: &impl CollisionWorld,
    ) -> Result<bool, sim::WorldQueryError> {
        let Some(state) = self.state.as_ref() else {
            return Ok(false);
        };
        if self.modes.mode() != sim::MovementMode::Swimming {
            return Ok(false);
        }
        Ok(self
            .simulator
            .movement_environment_with_liquid_contact(
                state.position,
                self.modes.mode(),
                false,
                self.modes.sneak_profile(),
                Some(
                    self.modes
                        .spin_aware_contact_height(state.spin_attack_ticks.is_some()),
                ),
                world,
            )?
            .value
            .in_water)
    }
}
