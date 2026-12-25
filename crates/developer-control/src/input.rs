//! Input commands reduced to held, released and tapped controls.

use crate::protocol::{InputCommand, Look, Pointer, Wheel, WheelUnit};

/// Hotbar slots reachable through `key.hotbar.N`.
pub const HOTBAR_SLOTS: u8 = 9;
/// Default tap length: one rendered frame down, released on the next.
pub const DEFAULT_PRESS_FRAMES: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Control {
    /// A vanilla binding name resolved through the player's current key layout.
    Binding(String),
    /// A Bevy `KeyCode` debug name, as local mods bind keys.
    Key(String),
    Mouse(MouseButton),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl Control {
    pub fn parse(name: &str) -> Result<Self, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("empty control name".into());
        }
        if name.starts_with("key.") {
            return Ok(Self::Binding(name.to_owned()));
        }
        Ok(match name {
            "MouseLeft" => Self::Mouse(MouseButton::Left),
            "MouseRight" => Self::Mouse(MouseButton::Right),
            "MouseMiddle" => Self::Mouse(MouseButton::Middle),
            "MouseBack" => Self::Mouse(MouseButton::Back),
            "MouseForward" => Self::Mouse(MouseButton::Forward),
            _ if name.chars().all(|c| c.is_ascii_alphanumeric()) => Self::Key(name.to_owned()),
            _ => return Err(format!("unknown control `{name}`")),
        })
    }

    fn binding(name: &str) -> Self {
        Self::Binding(name.to_owned())
    }
}

/// What one input command changes, in application order: releases, then holds, then taps.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InputPlan {
    pub release_all: bool,
    pub release: Vec<Control>,
    pub hold: Vec<Control>,
    pub tap: Vec<Control>,
    pub tap_frames: u32,
    pub look: Option<Look>,
    pub text: Option<String>,
    pub pointer: Option<Pointer>,
    pub wheel: Option<Wheel>,
    pub release_control: bool,
}

impl InputPlan {
    pub fn from_command(command: &InputCommand) -> Result<Self, String> {
        let parse = |names: &[String]| -> Result<Vec<Control>, String> {
            names.iter().map(|name| Control::parse(name)).collect()
        };
        let mut plan = Self {
            release_all: command.release_all || command.release_control,
            release: parse(&command.release)?,
            hold: parse(&command.hold)?,
            tap: parse(&command.press)?,
            tap_frames: command.press_frames.unwrap_or(DEFAULT_PRESS_FRAMES).max(1),
            look: command.look,
            text: command.text.clone(),
            pointer: command
                .pointer
                .or_else(|| command.cursor.map(|[x, y]| Pointer { x, y })),
            wheel: command.wheel.or_else(|| {
                command.scroll.as_ref().map(|scroll| Wheel {
                    x: scroll.x,
                    y: scroll.y,
                    unit: if scroll.pixels {
                        WheelUnit::Pixel
                    } else {
                        WheelUnit::Line
                    },
                })
            }),
            release_control: command.release_control,
        };
        if let Some(look) = &command.look
            && !(look.yaw.is_finite() && look.pitch.is_finite())
        {
            return Err("look angles must be finite".into());
        }
        if command
            .cursor
            .is_some_and(|point| !point.into_iter().all(f32::is_finite))
        {
            return Err("cursor coordinates must be finite".into());
        }
        if let Some(pointer) = command.pointer
            && !(pointer.x.is_finite() && pointer.y.is_finite())
        {
            return Err("pointer coordinates must be finite".into());
        }
        if let Some(wheel) = command.wheel
            && !(wheel.x.is_finite() && wheel.y.is_finite())
        {
            return Err("wheel distances must be finite".into());
        }
        if let Some(movement) = command.movement {
            plan.axis(movement.forward, "key.forward", "key.back")?;
            plan.axis(movement.strafe, "key.right", "key.left")?;
        }
        if command.scroll.as_ref().is_some_and(|scroll| {
            ![scroll.x, scroll.y]
                .iter()
                .all(|value| value.is_finite() && value.abs() <= 4096.0)
        }) {
            return Err("scroll deltas must be finite and within 4096 units".into());
        }
        for (state, name) in [
            (command.jump, "key.jump"),
            (command.sneak, "key.sneak"),
            (command.sprint, "key.sprint"),
        ] {
            match state {
                Some(true) => plan.hold.push(Control::binding(name)),
                Some(false) => plan.release.push(Control::binding(name)),
                None => {}
            }
        }
        if let Some(slot) = command.hotbar {
            if !(1..=HOTBAR_SLOTS).contains(&slot) {
                return Err(format!(
                    "hotbar slot must be 1..={HOTBAR_SLOTS}, got {slot}"
                ));
            }
            plan.tap
                .push(Control::Binding(format!("key.hotbar.{slot}")));
        }
        Ok(plan)
    }

    /// Holds `positive` or `negative` by the sign of `value`, releasing the other.
    fn axis(&mut self, value: f32, positive: &str, negative: &str) -> Result<(), String> {
        if !value.is_finite() {
            return Err("movement axes must be finite".into());
        }
        let (held, released): (&[&str], &[&str]) = if value > 0.0 {
            (&[positive], &[negative])
        } else if value < 0.0 {
            (&[negative], &[positive])
        } else {
            (&[], &[positive, negative])
        };
        self.hold
            .extend(held.iter().map(|name| Control::binding(name)));
        self.release
            .extend(released.iter().map(|name| Control::binding(name)));
        Ok(())
    }
}

/// Shortest signed turn from `from` to `to`, in degrees.
pub fn yaw_difference(from: f32, to: f32) -> f32 {
    (to % 360.0 - from % 360.0 + 180.0).rem_euclid(360.0) - 180.0
}

/// Magnitude of the Bedrock pitch clamp, in degrees, matching the client camera limit.
pub const BEDROCK_PITCH_LIMIT: f32 = 89.9;

/// Forward unit vector for Bedrock view degrees. Yaw 0 faces +Z, yaw 90 faces -X;
/// a positive pitch points the vector down, so a target above the eye gives negative `y`.
pub fn bedrock_forward(yaw_degrees: f32, pitch_degrees: f32) -> [f32; 3] {
    let yaw = yaw_degrees.to_radians();
    let pitch = pitch_degrees.to_radians();
    let horizontal = pitch.cos();
    [
        -yaw.sin() * horizontal,
        -pitch.sin(),
        yaw.cos() * horizontal,
    ]
}

/// Bedrock angles that aim an eye at a world target, clamped to the camera pitch limit.
/// The pitch sign follows the wire convention: positive looks down. Agents pass a target,
/// never a sign.
pub fn look_at_angles(eye: [f32; 3], target: [f32; 3]) -> Result<Look, String> {
    let delta = [0, 1, 2].map(|axis| target[axis] - eye[axis]);
    if !delta.into_iter().all(f32::is_finite) {
        return Err("look_at coordinates must be finite".into());
    }
    let horizontal = delta[0].hypot(delta[2]);
    let yaw = (-delta[0]).atan2(delta[2]).to_degrees().rem_euclid(360.0);
    let pitch = (-delta[1]).atan2(horizontal).to_degrees();
    Ok(Look {
        yaw,
        pitch: pitch.clamp(-BEDROCK_PITCH_LIMIT, BEDROCK_PITCH_LIMIT),
        relative: false,
        frames: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Move, Scroll};

    #[test]
    fn wheel_commands_keep_units_and_reject_invalid_deltas() {
        let command: InputCommand =
            serde_json::from_str(r#"{"pointer":[50,60],"scroll":{"y":-2,"pixels":true}}"#).unwrap();
        let plan = InputPlan::from_command(&command).unwrap();
        assert_eq!(plan.wheel.unwrap().y, -2.0);
        assert_eq!(plan.wheel.unwrap().unit, WheelUnit::Pixel);
        assert_eq!(plan.pointer, Some(Pointer { x: 50.0, y: 60.0 }));
        for invalid in [f32::NAN, f32::INFINITY, 4097.0] {
            assert!(
                InputPlan::from_command(&InputCommand {
                    scroll: Some(Scroll {
                        y: invalid,
                        ..Default::default()
                    }),
                    ..Default::default()
                })
                .is_err()
            );
        }
    }

    #[test]
    fn pointer_and_wheel_wire_formats_share_a_single_input_plan() {
        let legacy: InputCommand = serde_json::from_str(
            r#"{"pointer":[125.5,240],"scroll":{"x":1,"y":-2,"pixels":true}}"#,
        )
        .unwrap();
        let canonical: InputCommand = serde_json::from_str(
            r#"{"pointer":{"x":125.5,"y":240},"wheel":{"x":1,"y":-2,"unit":"pixel"}}"#,
        )
        .unwrap();
        assert_eq!(
            InputPlan::from_command(&legacy),
            InputPlan::from_command(&canonical)
        );
        let both = InputCommand {
            scroll: legacy.scroll,
            wheel: Some(Wheel {
                y: 3.0,
                ..Wheel::default()
            }),
            ..Default::default()
        };
        assert_eq!(InputPlan::from_command(&both).unwrap().wheel, both.wheel);
        for wire in [
            r#"{"pointer":[1,2,3]}"#,
            r#"{"pointer":{"x":1,"y":2,"z":3}}"#,
        ] {
            assert!(serde_json::from_str::<InputCommand>(wire).is_err());
        }
    }

    #[test]
    fn controls_parse_by_kind() {
        assert_eq!(
            Control::parse("key.jump").unwrap(),
            Control::Binding("key.jump".into())
        );
        assert_eq!(
            Control::parse("Digit1").unwrap(),
            Control::Key("Digit1".into())
        );
        assert_eq!(
            Control::parse("MouseLeft").unwrap(),
            Control::Mouse(MouseButton::Left)
        );
        assert!(Control::parse("").is_err());
        assert!(Control::parse("Digit 1").is_err());
    }

    #[test]
    fn sugar_expands_to_bindings() {
        let command = InputCommand {
            movement: Some(Move {
                forward: 1.0,
                strafe: 0.0,
            }),
            jump: Some(true),
            sneak: Some(false),
            hotbar: Some(3),
            ..InputCommand::default()
        };
        let plan = InputPlan::from_command(&command).unwrap();
        let names = |controls: &[Control]| -> Vec<String> {
            controls
                .iter()
                .map(|control| match control {
                    Control::Binding(name) | Control::Key(name) => name.clone(),
                    Control::Mouse(button) => format!("{button:?}"),
                })
                .collect()
        };
        assert_eq!(names(&plan.hold), ["key.forward", "key.jump"]);
        assert_eq!(
            names(&plan.release),
            ["key.back", "key.right", "key.left", "key.sneak"]
        );
        assert_eq!(names(&plan.tap), ["key.hotbar.3"]);
        assert_eq!(plan.tap_frames, DEFAULT_PRESS_FRAMES);
    }

    #[test]
    fn invalid_input_is_rejected() {
        let slot = InputCommand {
            hotbar: Some(10),
            ..InputCommand::default()
        };
        assert!(InputPlan::from_command(&slot).is_err());
        let axis = InputCommand {
            movement: Some(Move {
                forward: f32::NAN,
                strafe: 0.0,
            }),
            ..InputCommand::default()
        };
        assert!(InputPlan::from_command(&axis).is_err());
        let control = InputCommand {
            press: vec!["not a key!".into()],
            ..InputCommand::default()
        };
        assert!(InputPlan::from_command(&control).is_err());
        let cursor = InputCommand {
            cursor: Some([f32::NAN, 10.0]),
            ..InputCommand::default()
        };
        assert!(InputPlan::from_command(&cursor).is_err());
    }

    #[test]
    fn release_control_releases_everything() {
        let plan = InputPlan::from_command(&InputCommand {
            release_control: true,
            ..InputCommand::default()
        })
        .unwrap();
        assert!(plan.release_all && plan.release_control);
    }

    #[test]
    fn pointer_and_wheel_validate_before_input_is_applied() {
        let mut command = InputCommand {
            cursor: Some([10.0, 20.0]),
            pointer: Some(Pointer { x: 32.5, y: 64.0 }),
            wheel: Some(Wheel {
                y: -3.0,
                ..Wheel::default()
            }),
            press: vec!["MouseLeft".into()],
            ..InputCommand::default()
        };
        let plan = InputPlan::from_command(&command).unwrap();
        assert_eq!(plan.pointer, command.pointer);
        assert_eq!(plan.wheel, command.wheel);
        assert_eq!(plan.tap, [Control::Mouse(MouseButton::Left)]);
        command.pointer.as_mut().unwrap().x = f32::NAN;
        assert!(InputPlan::from_command(&command).is_err());
        command.pointer = None;
        assert_eq!(
            InputPlan::from_command(&command).unwrap().pointer,
            Some(Pointer { x: 10.0, y: 20.0 })
        );
        command.wheel.as_mut().unwrap().y = f32::INFINITY;
        assert!(InputPlan::from_command(&command).is_err());
    }

    #[test]
    fn yaw_turns_the_short_way() {
        assert_eq!(yaw_difference(350.0, 10.0), 20.0);
        assert_eq!(yaw_difference(10.0, 350.0), -20.0);
        assert_eq!(yaw_difference(0.0, 90.0), 90.0);
    }

    #[test]
    fn look_at_recovers_bedrock_angles_from_a_target_point() {
        let eye = [10.0, 64.0, -5.0];
        for yaw in [0.0, 60.0, 90.0, 180.0, 270.0] {
            for pitch in [-60.0, 0.0, 60.0] {
                let forward = bedrock_forward(yaw, pitch);
                let target = [0, 1, 2].map(|axis| eye[axis] + forward[axis] * 12.0);
                let look = look_at_angles(eye, target).unwrap();
                assert!(
                    yaw_difference(yaw, look.yaw).abs() < 0.01,
                    "yaw {yaw} -> {} at pitch {pitch}",
                    look.yaw
                );
                assert!(
                    (pitch - look.pitch).abs() < 0.01,
                    "pitch {pitch} -> {}",
                    look.pitch
                );
                assert_eq!(look.frames, 0);
                assert!(!look.relative);
            }
        }
    }

    #[test]
    fn aim_forward_y_follows_bedrock_pitch_sign() {
        let down = bedrock_forward(0.0, 60.0);
        let level = bedrock_forward(0.0, 0.0);
        let up = bedrock_forward(0.0, -60.0);
        assert!(down[1] < level[1] && level[1] < up[1]);
        assert!(down[1] < 0.0 && up[1] > 0.0);
        let eye = [0.0, 0.0, 0.0];
        assert!(look_at_angles(eye, [0.0, -10.0, 10.0]).unwrap().pitch > 0.0);
        assert!(look_at_angles(eye, [0.0, 10.0, 10.0]).unwrap().pitch < 0.0);
    }

    #[test]
    fn look_at_round_trips_bedrock_pitch_limits() {
        let eye = [0.0; 3];
        for pitch in [-89.9, -60.0, 0.0, 60.0, 89.9] {
            let target = [0, 1, 2].map(|axis| bedrock_forward(0.0, pitch)[axis] * 8.0);
            let look = look_at_angles(eye, target).unwrap();
            assert!(
                (look.pitch - pitch).abs() < 0.001,
                "{pitch} -> {}",
                look.pitch
            );
        }
        let above = look_at_angles(eye, [0.0, 1000.0, 0.001]).unwrap();
        assert_eq!(above.pitch, -BEDROCK_PITCH_LIMIT);
        let below = look_at_angles(eye, [0.0, -1000.0, 0.001]).unwrap();
        assert_eq!(below.pitch, BEDROCK_PITCH_LIMIT);
        assert!(look_at_angles(eye, [f32::NAN, 1.0, 1.0]).is_err());
    }

    #[test]
    fn raw_look_stays_available_for_angle_tests() {
        let command: InputCommand =
            serde_json::from_str(r#"{"look":{"yaw":90,"pitch":-60}}"#).unwrap();
        let plan = InputPlan::from_command(&command).unwrap();
        let look = plan.look.unwrap();
        assert_eq!((look.yaw, look.pitch), (90.0, -60.0));
        assert_eq!(
            bedrock_forward(90.0, look.pitch)[0],
            -look.pitch.to_radians().cos()
        );
    }
}
