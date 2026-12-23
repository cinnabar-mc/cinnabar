use anyhow::{Context, Result, bail, ensure};
use developer_control::{
    input::{Control, InputPlan, yaw_difference},
    protocol::{InputCommand, Look},
};
use semantic_input::{
    Action, ActionSnapshot, ControlSettings, DeviceFrame, KeyboardMouseFrame, PhysicalControl,
    SemanticInputRouter,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Controls {
    router: SemanticInputRouter,
    keys: BTreeMap<u16, Option<u32>>,
    look: Option<Look>,
    sequence: u64,
}

fn key(control: &Control) -> Result<u16> {
    let Control::Binding(name) = control else {
        bail!("expected a movement binding")
    };
    let action = match name.as_str() {
        "key.forward" => Action::MoveForward,
        "key.back" => Action::MoveBackward,
        "key.left" => Action::MoveLeft,
        "key.right" => Action::MoveRight,
        "key.jump" => Action::Jump,
        "key.sprint" => Action::Sprint,
        "key.sneak" => Action::Sneak,
        _ => bail!("unsupported binding {name}"),
    };
    ControlSettings::builtin()
        .bindings()
        .iter()
        .find_map(|binding| {
            if binding.action == action
                && let PhysicalControl::KeyboardUsage(usage) = binding.chord.control
            {
                Some(usage)
            } else {
                None
            }
        })
        .context("no keyboard binding")
}

impl Controls {
    pub fn driven(&self) -> bool {
        !self.keys.is_empty() || self.look.is_some()
    }

    pub fn apply(&mut self, input: &InputCommand, [pitch, yaw]: [f32; 2]) -> Result<()> {
        let plan = InputPlan::from_command(input).map_err(anyhow::Error::msg)?;
        ensure!(
            plan.text.is_none() && plan.pointer.is_none() && plan.wheel.is_none(),
            "screen input unsupported"
        );
        if plan.release_control {
            self.keys.clear();
            self.look = None;
            return Ok(());
        }
        let mut keys = self.keys.clone();
        if plan.release_all {
            keys.clear();
        }
        for control in &plan.release {
            keys.remove(&key(control)?);
        }
        for control in &plan.hold {
            keys.insert(key(control)?, None);
        }
        for control in &plan.tap {
            keys.insert(key(control)?, Some(plan.tap_frames));
        }
        if let Some(mut look) = plan.look {
            if look.relative {
                look.pitch += pitch;
                look.yaw += yaw;
            }
            ensure!(
                look.yaw.is_finite() && look.pitch.is_finite(),
                "invalid look target"
            );
            look.pitch = look.pitch.clamp(-90., 90.);
            look.frames = look.frames.max(1);
            self.look = Some(look);
        } else if plan.release_all {
            self.look = None;
        }
        self.keys = keys;
        Ok(())
    }

    pub fn frame(&mut self, rotation: &mut [f32; 2]) -> Result<ActionSnapshot> {
        if let Some(look) = &mut self.look {
            rotation[0] += (look.pitch - rotation[0]) / look.frames as f32;
            rotation[1] += yaw_difference(rotation[1], look.yaw) / look.frames as f32;
            look.frames -= 1;
            if look.frames == 0 {
                self.look = None;
            }
        }
        rotation[1] = gameplay::movement::wire_yaw(rotation[1]);
        self.sequence += 1;
        let keyboard = KeyboardMouseFrame {
            keys: self.keys.keys().copied().collect(),
            activity_sequence: self.sequence,
            ..Default::default()
        };
        self.keys.retain(|_, left| match left {
            None => true,
            Some(frames) => {
                *frames -= 1;
                *frames > 0
            }
        });
        self.router
            .route(DeviceFrame {
                keyboard_mouse: Some(keyboard),
                ..Default::default()
            })
            .and_then(|()| self.router.finalize())
            .map_err(|e| anyhow::anyhow!("{e:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_command_cannot_partially_release_movement() -> Result<()> {
        let mut controls = Controls::default();
        let mut rotation = [0., 170.];
        controls.apply(
            &InputCommand {
                hold: vec!["key.forward".into()],
                press: vec!["key.jump".into()],
                look: Some(Look {
                    yaw: -170.,
                    pitch: 40.,
                    relative: false,
                    frames: 2,
                }),
                ..Default::default()
            },
            rotation,
        )?;
        let frame = controls.frame(&mut rotation)?;
        assert_eq!(rotation, [20., -180.]);
        assert!(frame.movement[1] > 0. && frame.phases[Action::Jump as usize].pressed);
        assert!(
            controls
                .apply(
                    &InputCommand {
                        release_all: true,
                        hold: vec!["key.unsupported".into()],
                        ..Default::default()
                    },
                    rotation
                )
                .is_err()
        );
        let next = controls.frame(&mut rotation)?;
        assert_eq!(rotation, [40., -170.]);
        assert!(next.movement[1] > 0. && next.phases[Action::Jump as usize].released);
        controls.apply(
            &InputCommand {
                release_control: true,
                ..Default::default()
            },
            rotation,
        )?;
        assert_eq!(controls.frame(&mut rotation)?.movement, [0.; 2]);
        assert!(!controls.driven());
        Ok(())
    }

    /// Sent yaw stays wrapped across the seam and after an unwrapped server rotation.
    #[test]
    fn yaw_stays_wrapped_across_the_seam() -> Result<()> {
        let mut controls = Controls::default();
        let mut rotation = [0., 170.];
        controls.apply(
            &InputCommand {
                look: Some(Look {
                    yaw: -170.,
                    pitch: 0.,
                    relative: false,
                    frames: 4,
                }),
                ..Default::default()
            },
            rotation,
        )?;
        for expected in [175., -180., -175., -170.] {
            controls.frame(&mut rotation)?;
            assert_eq!(rotation[1], expected);
        }
        rotation[1] = 350.;
        controls.frame(&mut rotation)?;
        assert_eq!(rotation[1], -10.);
        Ok(())
    }

    #[test]
    fn repeated_press_refreshes_frames_and_release_control_is_final() -> Result<()> {
        let mut controls = Controls::default();
        let mut rotation = [0., 0.];
        let mut command = InputCommand {
            press: vec!["key.forward".into()],
            press_frames: Some(2),
            ..Default::default()
        };
        controls.apply(&command, rotation)?;
        controls.frame(&mut rotation)?;
        controls.apply(&command, rotation)?;
        controls.frame(&mut rotation)?;
        assert!(controls.driven());
        command.release_control = true;
        controls.apply(&command, rotation)?;
        assert!(!controls.driven());
        Ok(())
    }
    #[test]
    fn extreme_finite_turn_stays_finite() -> Result<()> {
        let mut controls = Controls::default();
        let mut rotation = [0., -3e38];
        controls.apply(
            &InputCommand {
                look: Some(Look {
                    yaw: 3e38,
                    pitch: 0.,
                    relative: false,
                    frames: 1,
                }),
                ..Default::default()
            },
            rotation,
        )?;
        controls.frame(&mut rotation)?;
        assert!(rotation[1].is_finite());
        Ok(())
    }
}
