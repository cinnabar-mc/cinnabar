use super::{State, cinnabar};
use crate::DamageShake;
use anyhow::{Result, bail};
use mod_api::native_camera::{HandMotion, ViewTilt};

/// Ephemeral output published only after a successful frame callback.
#[derive(Default)]
pub(super) struct CameraPolicy {
    pub pending_yaw_offset: Option<f32>,
    pub committed_yaw_offset: Option<f32>,
    pub pending_perspective: Option<mod_api::native_camera::Perspective>,
    pub committed_perspective: Option<mod_api::native_camera::Perspective>,
    pub pending_view_scale: Option<[f32; 2]>,
    pub committed_view_scale: Option<[f32; 2]>,
    pub pending_view_tilt: Option<ViewTilt>,
    pub committed_view_tilt: Option<ViewTilt>,
    pub pending_hand_motion: Option<HandMotion>,
    pub committed_hand_motion: Option<HandMotion>,
}

impl State {
    /// Derives camera ownership from current transient policy and the retained rig.
    pub(super) fn camera_output(&self) -> bool {
        self.world.rig.is_some()
            || self.camera_delta.is_some()
            || self.camera_policy.committed_yaw_offset.is_some()
            || self.camera_policy.committed_perspective.is_some()
            || self.camera_policy.committed_view_scale.is_some()
            || self.camera_policy.committed_view_tilt.is_some()
    }
}

impl cinnabar::extension::camera::Host for State {
    /// Stages a relative presented heading without changing player look or movement.
    fn set_view_yaw_offset(&mut self, degrees: f32) -> Result<Result<(), String>> {
        self.camera_writes += 1;
        if self.camera_writes > mod_api::MAX_IMPORT_WRITES {
            bail!("camera import budget exhausted");
        }
        if self.exclusive.camera {
            return Ok(Err(self.exclusive.refuse()));
        }
        if !self.grants.camera {
            return Ok(Err("camera capability denied".into()));
        }
        if !degrees.is_finite() || !(-180.0..=180.0).contains(&degrees) {
            return Ok(Err(
                "view yaw offset must be finite and within -180..180 degrees".into(),
            ));
        }
        self.camera_policy.pending_yaw_offset = (degrees != 0.0).then_some(degrees);
        Ok(Ok(()))
    }

    /// Stages an ordinary perspective for this successful gameplay callback only.
    fn set_perspective(
        &mut self,
        view: Option<cinnabar::extension::camera::Perspective>,
    ) -> Result<Result<(), String>> {
        self.camera_writes += 1;
        if self.camera_writes > mod_api::MAX_IMPORT_WRITES {
            bail!("camera import budget exhausted");
        }
        if self.exclusive.camera {
            return Ok(Err(self.exclusive.refuse()));
        }
        if !self.grants.camera {
            return Ok(Err("camera capability denied".into()));
        }
        use cinnabar::extension::camera::Perspective as Guest;
        use mod_api::native_camera::Perspective as Native;
        self.camera_policy.pending_perspective = view.map(|view| match view {
            Guest::FirstPerson => Native::FirstPerson,
            Guest::ThirdPersonBack => Native::ThirdPersonBack,
            Guest::ThirdPersonFront => Native::ThirdPersonFront,
        });
        Ok(Ok(()))
    }

    /// Stages a current-frame tilt, kept even while a menu owns input; none restores the view.
    fn set_view_tilt(
        &mut self,
        tilt: Option<cinnabar::extension::camera::ViewTilt>,
    ) -> Result<Result<(), String>> {
        self.camera_writes += 1;
        if self.camera_writes > mod_api::MAX_IMPORT_WRITES {
            bail!("camera import budget exhausted");
        }
        if self.exclusive.camera {
            return Ok(Err(self.exclusive.refuse()));
        }
        if !self.grants.camera {
            return Ok(Err("camera capability denied".into()));
        }
        let tilt = tilt.map(|tilt| ViewTilt {
            roll: tilt.roll,
            pitch: tilt.pitch,
            suppress_hurt_shake: tilt.suppress_hurt_shake,
        });
        if !tilt.is_none_or(ViewTilt::is_valid) {
            return Ok(Err(
                "view tilt must be finite and within its degree bound".into()
            ));
        }
        self.camera_policy.pending_view_tilt = tilt;
        Ok(Ok(()))
    }

    /// Stages current-frame hand presentation, kept while a menu owns input.
    fn set_hand_motion(
        &mut self,
        motion: Option<cinnabar::extension::camera::HandMotion>,
    ) -> Result<Result<(), String>> {
        self.camera_writes += 1;
        if self.camera_writes > mod_api::MAX_IMPORT_WRITES {
            bail!("camera import budget exhausted");
        }
        if !self.grants.camera {
            return Ok(Err("camera capability denied".into()));
        }
        let motion = motion.map(|motion| HandMotion {
            sway: motion.sway,
            bob: motion.bob,
            swing_speed: motion.swing_speed,
        });
        if !motion.is_none_or(HandMotion::is_valid) {
            return Ok(Err(
                "hand sway and bob must be within 0..1 and swing speed within its bounds".into(),
            ));
        }
        self.camera_policy.pending_hand_motion = motion;
        Ok(Ok(()))
    }

    fn set_view_scale(&mut self, fov_scale: f32, look_scale: f32) -> Result<Result<(), String>> {
        self.camera_writes += 1;
        if self.camera_writes > mod_api::MAX_IMPORT_WRITES {
            bail!("camera import budget exhausted");
        }
        if self.exclusive.camera {
            return Ok(Err(self.exclusive.refuse()));
        }
        if !self.grants.camera {
            return Ok(Err("camera capability denied".into()));
        }
        if !fov_scale.is_finite()
            || !look_scale.is_finite()
            || !(mod_api::MIN_VIEW_FOV_SCALE..=1.0).contains(&fov_scale)
            || !(mod_api::MIN_VIEW_LOOK_SCALE..=1.0).contains(&look_scale)
        {
            return Ok(Err("view scales are outside their finite bounds".into()));
        }
        self.camera_policy.pending_view_scale =
            ([fov_scale, look_scale] != [1.0, 1.0]).then_some([fov_scale, look_scale]);
        Ok(Ok(()))
    }

    /// The delivered damage shake, with the camera grant; it shares the gameplay read budget
    /// and, like a tilt, stays readable while a menu owns input.
    fn read_damage_shake(&mut self) -> Result<Result<Option<DamageShake>, String>> {
        self.gameplay_reads += 1;
        if self.gameplay_reads > mod_api::MAX_IMPORT_WRITES {
            bail!("gameplay read budget exhausted");
        }
        if !self.grants.camera {
            return Ok(Err("camera capability denied".into()));
        }
        Ok(Ok(self.gameplay_facts.damage_shake))
    }

    /// The player's own perspective, with the camera grant; it shares the gameplay read budget
    /// and stays readable while a menu owns input.
    fn read_perspective(
        &mut self,
    ) -> Result<Result<Option<cinnabar::extension::camera::Perspective>, String>> {
        self.gameplay_reads += 1;
        if self.gameplay_reads > mod_api::MAX_IMPORT_WRITES {
            bail!("gameplay read budget exhausted");
        }
        if !self.grants.camera {
            return Ok(Err("camera capability denied".into()));
        }
        use cinnabar::extension::camera::Perspective as Guest;
        use mod_api::native_camera::Perspective as Native;
        Ok(Ok(self.gameplay_facts.perspective.map(|view| match view {
            Native::FirstPerson => Guest::FirstPerson,
            Native::ThirdPersonBack => Guest::ThirdPersonBack,
            Native::ThirdPersonFront => Guest::ThirdPersonFront,
        })))
    }
}
