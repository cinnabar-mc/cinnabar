use super::{MAX_IMPORT_WRITES, State, cinnabar};
use crate::DamageShake;
use anyhow::{Result, bail};
use mod_api::native_camera::ViewTilt;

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
    pub pending_preserve_view_on_teleport: Option<bool>,
    pub committed_preserve_view_on_teleport: bool,
    pub pending_hurt_shake_suppressed: Option<bool>,
    pub committed_hurt_shake_suppressed: bool,
}

impl CameraPolicy {
    /// Starts a transaction preserving committed retained policies for subsequent callbacks.
    pub fn transaction(&self) -> Self {
        Self {
            committed_preserve_view_on_teleport: self.committed_preserve_view_on_teleport,
            committed_hurt_shake_suppressed: self.committed_hurt_shake_suppressed,
            ..Default::default()
        }
    }

    /// Resets per-frame outputs while retaining committed teleport and hurt-shake policies.
    pub fn begin_frame(&mut self) {
        self.pending_yaw_offset = None;
        self.committed_yaw_offset = None;
        self.pending_perspective = None;
        self.committed_perspective = None;
        self.pending_view_scale = None;
        self.committed_view_scale = None;
        self.pending_view_tilt = None;
        self.committed_view_tilt = None;
        self.pending_preserve_view_on_teleport = None;
        self.pending_hurt_shake_suppressed = None;
    }

    /// Drops failed callback stages while leaving previously committed retained policies intact.
    pub fn rollback(&mut self) {
        self.pending_yaw_offset = None;
        self.pending_perspective = None;
        self.pending_view_scale = None;
        self.pending_view_tilt = None;
        self.pending_preserve_view_on_teleport = None;
        self.pending_hurt_shake_suppressed = None;
    }

    /// Adopts retained patcher toggles staged during an off-current-frame callback.
    pub fn accept_retained(&mut self, transaction: &Self) {
        if let Some(enabled) = transaction.pending_preserve_view_on_teleport {
            self.pending_preserve_view_on_teleport = Some(enabled);
        }
        if let Some(enabled) = transaction.pending_hurt_shake_suppressed {
            self.pending_hurt_shake_suppressed = Some(enabled);
        }
    }

    /// Commits staged retained patcher toggles after a successful callback.
    pub fn commit_retained(&mut self) {
        if let Some(enabled) = self.pending_preserve_view_on_teleport.take() {
            self.committed_preserve_view_on_teleport = enabled;
        }
        if let Some(enabled) = self.pending_hurt_shake_suppressed.take() {
            self.committed_hurt_shake_suppressed = enabled;
        }
    }

    /// Releases both transient and retained camera policies on unload or quarantine.
    pub fn revoke(&mut self) {
        *self = Self::default();
    }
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

    /// Validates grant and callback budget before staging a retained camera patcher flag.
    fn stage_retained_camera_policy(
        &mut self,
        stage: impl FnOnce(&mut CameraPolicy),
    ) -> Result<Result<(), String>> {
        self.camera_writes += 1;
        if self.camera_writes > MAX_IMPORT_WRITES {
            bail!("camera import budget exhausted");
        }
        if !self.grants.camera {
            return Ok(Err("camera capability denied".into()));
        }
        stage(&mut self.camera_policy);
        Ok(Ok(()))
    }
}

impl cinnabar::extension::camera::Host for State {
    /// Stages a relative presented heading without changing player look or movement.
    fn set_view_yaw_offset(&mut self, degrees: f32) -> Result<Result<(), String>> {
        self.camera_writes += 1;
        if self.camera_writes > MAX_IMPORT_WRITES {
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
        if self.camera_writes > MAX_IMPORT_WRITES {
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
        if self.camera_writes > MAX_IMPORT_WRITES {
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

    fn set_view_scale(&mut self, fov_scale: f32, look_scale: f32) -> Result<Result<(), String>> {
        self.camera_writes += 1;
        if self.camera_writes > MAX_IMPORT_WRITES {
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
        if self.gameplay_reads > MAX_IMPORT_WRITES {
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
        if self.gameplay_reads > MAX_IMPORT_WRITES {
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

    /// Retains a camera-rotation preservation preference across server teleport resets.
    fn set_preserve_view_on_teleport(&mut self, enabled: bool) -> Result<Result<(), String>> {
        self.stage_retained_camera_policy(|policy| {
            policy.pending_preserve_view_on_teleport = Some(enabled);
        })
    }

    /// Retains native hurt-shake suppression across frames without per-frame tilt polling.
    fn set_hurt_shake_suppressed(&mut self, enabled: bool) -> Result<Result<(), String>> {
        self.stage_retained_camera_policy(|policy| {
            policy.pending_hurt_shake_suppressed = Some(enabled);
        })
    }
}
