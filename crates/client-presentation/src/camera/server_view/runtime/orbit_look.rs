//! Device turns for the server's follow-orbit camera.

use super::{ServerCameraView, Target};
use crate::camera::PITCH_LIMIT;
use crate::local_player::bedrock_aim;
use bevy::prelude::{EulerRot, Quat, Vec2};
use semantic_input::KeyboardLook;

impl ServerCameraView {
    /// Follow-orbit consumes routed yaw/pitch deltas; fixed-boom retains its instructed direction.
    pub fn apply_look_delta(&mut self, delta_radians: Vec2) -> Option<Quat> {
        let rotation = self.turned_orbit(self.follow_orbit_rotation()?, delta_radians)?;
        self.set_follow_orbit_rotation(rotation)
    }

    /// Previews a fixed tick's keyboard look in Bedrock degrees. A server ease takes
    /// precedence over the retained heading, and the current turn only bounds the axes it moves.
    pub fn preview_keyboard_look(
        &self,
        look: KeyboardLook,
        eased: Option<[f32; 2]>,
    ) -> Option<[f32; 2]> {
        let rotation = self.follow_orbit_rotation()?;
        let [yaw, pitch] = eased.unwrap_or_else(|| bedrock_aim(rotation));
        match look {
            KeyboardLook::Idle => None,
            KeyboardLook::Center => Some([yaw, 0.0]),
            KeyboardLook::Turn { yaw: dx, pitch: dy } if dx.is_finite() && dy.is_finite() => {
                let yaw = if dx == 0.0 {
                    yaw
                } else {
                    let rig_yaw = self.limit_orbit_yaw((180.0 - (yaw + dx)).to_radians());
                    sim::wrap_degrees(180.0 - rig_yaw.to_degrees())
                };
                let pitch = if dy == 0.0 {
                    pitch
                } else {
                    (pitch + dy).clamp(-PITCH_LIMIT.to_degrees(), PITCH_LIMIT.to_degrees())
                };
                Some([yaw, pitch])
            }
            KeyboardLook::Turn { .. } => None,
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
        Some(Quat::from_euler(
            EulerRot::YXZ,
            self.limit_orbit_yaw(yaw + delta_radians.x),
            (pitch + delta_radians.y).clamp(-PITCH_LIMIT, PITCH_LIMIT),
            0.0,
        ))
    }

    /// Bounds the rig's yaw in its preset's native angle range.
    fn limit_orbit_yaw(&self, yaw: f32) -> f32 {
        if let Some([low, high]) = self.yaw_limits {
            let native_yaw = (std::f32::consts::PI - yaw + std::f32::consts::PI)
                .rem_euclid(std::f32::consts::TAU)
                - std::f32::consts::PI;
            return std::f32::consts::PI - native_yaw.clamp(low, high);
        }
        yaw
    }
}
