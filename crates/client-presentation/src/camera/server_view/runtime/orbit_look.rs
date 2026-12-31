//! Device turns for the server's follow-orbit camera.

use super::{ServerCameraView, Target};
use crate::camera::PITCH_LIMIT;
use bevy::prelude::{EulerRot, Quat, Vec2};
use semantic_input::KeyboardLook;

impl ServerCameraView {
    /// Follow-orbit consumes routed yaw/pitch deltas; fixed-boom retains its instructed direction.
    pub fn apply_look_delta(&mut self, delta_radians: Vec2) -> Option<Quat> {
        let rotation = self.turned_orbit(self.follow_orbit_rotation()?, delta_radians)?;
        self.set_follow_orbit_rotation(rotation)
    }

    /// Previews a fixed tick's keyboard look from the follow-orbit rig's own heading.
    pub fn preview_keyboard_look(&self, look: KeyboardLook) -> Option<Quat> {
        let rotation = self.follow_orbit_rotation()?;
        match look {
            KeyboardLook::Idle => None,
            KeyboardLook::Center => Some(Quat::from_rotation_y(rotation.to_euler(EulerRot::YXZ).0)),
            KeyboardLook::Turn { yaw, pitch } => {
                self.turned_orbit(rotation, Vec2::new(-yaw.to_radians(), -pitch.to_radians()))
            }
        }
    }

    /// Reads the commanded heading, before presentation easing and target tracking.
    fn follow_orbit_rotation(&self) -> Option<Quat> {
        if self.active_base_preset_name.as_deref() != Some("minecraft:follow_orbit") {
            return None;
        }
        match self.pose.as_ref()?.to {
            Target::Orbit { rotation, .. } => rotation,
            _ => None,
        }
    }

    /// Updates the follow-orbit pose and the preset's retained heading together.
    pub fn set_follow_orbit_rotation(&mut self, aim: Quat) -> Option<Quat> {
        if self.active_base_preset_name.as_deref() != Some("minecraft:follow_orbit")
            || !aim.is_finite()
        {
            return None;
        }
        let Target::Orbit {
            rotation: Some(rotation),
            ..
        } = &mut self.pose.as_mut()?.to
        else {
            return None;
        };
        *rotation = aim;
        self.overrides
            .get_mut(self.active_preset_index?)?
            .orbit_rotation = Some(aim);
        Some(aim)
    }

    /// Applies the follow-orbit rig's yaw and pitch bounds to a routed turn.
    fn turned_orbit(&self, rotation: Quat, delta_radians: Vec2) -> Option<Quat> {
        if !delta_radians.is_finite() {
            return None;
        }
        let (yaw, pitch, _) = rotation.to_euler(EulerRot::YXZ);
        let mut yaw = yaw + delta_radians.x;
        if let Some([low, high]) = self.yaw_limits {
            let native_yaw = (std::f32::consts::PI - yaw + std::f32::consts::PI)
                .rem_euclid(std::f32::consts::TAU)
                - std::f32::consts::PI;
            yaw = std::f32::consts::PI - native_yaw.clamp(low, high);
        }
        Some(Quat::from_euler(
            EulerRot::YXZ,
            yaw,
            (pitch + delta_radians.y).clamp(-PITCH_LIMIT, PITCH_LIMIT),
            0.0,
        ))
    }
}
