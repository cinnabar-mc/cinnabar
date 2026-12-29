use anyhow::{Context, Result, bail, ensure};
use developer_control::{
    input::{Control, InputPlan, MouseButton, yaw_difference},
    protocol::{InputCommand, Look},
};
use semantic_input::{
    Action, ActionSnapshot, ControlSettings, DeviceFrame, KeyboardMouseFrame, PhysicalControl,
    SemanticInputRouter,
};
use std::collections::{BTreeMap, BTreeSet};

/// A physical control the built-in layout binds.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Held {
    Key(u16),
    Mouse(u8),
}

/// How much of the selected stack one drop press throws.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Throw {
    One,
    Stack,
}

#[derive(Default)]
pub struct Controls {
    router: SemanticInputRouter,
    held: BTreeMap<Held, Option<u32>>,
    /// Presses no tick has sampled yet; releasing one still presses it for a tick.
    unsampled: BTreeSet<Held>,
    look: Option<Look>,
    drops: Vec<Throw>,
    /// Whether an odd number of inventory key presses waits for the next tick.
    toggle_inventory: bool,
    inventory_held: bool,
    sequence: u64,
}

const DROP_BINDING: &str = "key.drop";
const INVENTORY_BINDING: &str = "key.inventory";
/// Drop presses kept for the next tick; more than this in one tick are refused.
const MAX_QUEUED_DROPS: usize = 64;

/// The physical control the built-in layout gives a movement, attack or use binding.
fn resolve(control: &Control) -> Result<Held> {
    let action = match control {
        Control::Binding(name) => match name.as_str() {
            "key.forward" => Action::MoveForward,
            "key.back" => Action::MoveBackward,
            "key.left" => Action::MoveLeft,
            "key.right" => Action::MoveRight,
            "key.jump" => Action::Jump,
            "key.sprint" => Action::Sprint,
            "key.sneak" => Action::Sneak,
            "key.attack" => Action::Attack,
            "key.use" => Action::Use,
            _ => bail!("unsupported binding {name}"),
        },
        Control::Mouse(MouseButton::Left) => Action::Attack,
        Control::Mouse(MouseButton::Right) => Action::Use,
        Control::Mouse(_) | Control::Key(_) => bail!("expected a gameplay binding"),
    };
    ControlSettings::builtin()
        .bindings()
        .iter()
        .filter(|binding| binding.action == action)
        .find_map(|binding| match binding.chord.control {
            PhysicalControl::KeyboardUsage(usage) => Some(Held::Key(usage)),
            PhysicalControl::MouseButton(button) => Some(Held::Mouse(button)),
            _ => None,
        })
        .context("no keyboard or mouse binding")
}

/// Takes the drop presses out of `taps`; Control held with them throws whole stacks.
fn take_drops(taps: &mut Vec<Control>) -> Vec<Throw> {
    let is_drop =
        |control: &Control| matches!(control, Control::Binding(name) if name == DROP_BINDING);
    let count = taps.iter().filter(|control| is_drop(control)).count();
    if count == 0 {
        return Vec::new();
    }
    let is_control =
        |control: &Control| matches!(control, Control::Key(name) if name.starts_with("Control"));
    let drop = if taps.iter().any(is_control) {
        Throw::Stack
    } else {
        Throw::One
    };
    taps.retain(|control| !is_drop(control) && !is_control(control));
    vec![drop; count]
}

/// Takes the inventory key out of `controls`, returning whether it was there.
fn take_inventory(controls: &mut Vec<Control>) -> bool {
    let before = controls.len();
    controls
        .retain(|control| !matches!(control, Control::Binding(name) if name == INVENTORY_BINDING));
    controls.len() != before
}

impl Controls {
    pub fn driven(&self) -> bool {
        !self.held.is_empty() || self.look.is_some()
    }

    pub fn apply(&mut self, input: &InputCommand, [pitch, yaw]: [f32; 2]) -> Result<()> {
        let mut plan = InputPlan::from_command(input).map_err(anyhow::Error::msg)?;
        ensure!(
            plan.text.is_none() && plan.pointer.is_none() && plan.wheel.is_none(),
            "screen input unsupported"
        );
        if plan.release_control {
            self.held.clear();
            self.unsampled.clear();
            self.look = None;
            self.drops.clear();
            self.toggle_inventory = false;
            self.inventory_held = false;
            return Ok(());
        }
        let drops = take_drops(&mut plan.tap);
        ensure!(
            self.drops.len() + drops.len() <= MAX_QUEUED_DROPS,
            "too many drops in one tick"
        );
        // The key acts when it goes down; holding it on does nothing more.
        let released_inventory = take_inventory(&mut plan.release) || plan.release_all;
        let inventory_was_held = self.inventory_held && !released_inventory;
        let hold_inventory = take_inventory(&mut plan.hold);
        let pressed_inventory =
            (take_inventory(&mut plan.tap) | hold_inventory) && !inventory_was_held;
        let mut held = self.held.clone();
        let mut unsampled = self.unsampled.clone();
        if plan.release_all {
            held.clear();
            unsampled.clear();
        }
        for control in &plan.release {
            let control = resolve(control)?;
            if unsampled.contains(&control) {
                held.insert(control, Some(1));
            } else {
                held.remove(&control);
            }
        }
        for control in &plan.hold {
            let control = resolve(control)?;
            if held.insert(control, None).is_none() {
                unsampled.insert(control);
            }
        }
        for control in &plan.tap {
            let control = resolve(control)?;
            if held.insert(control, Some(plan.tap_frames)).is_none() {
                unsampled.insert(control);
            }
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
        self.held = held;
        self.unsampled = unsampled;
        self.drops.extend(drops);
        self.toggle_inventory ^= pressed_inventory;
        self.inventory_held = inventory_was_held || hold_inventory;
        Ok(())
    }

    /// Takes whether the inventory key was pressed since the last tick.
    pub fn take_inventory_toggle(&mut self) -> bool {
        std::mem::take(&mut self.toggle_inventory)
    }

    /// Takes the drop presses made since the last tick.
    pub fn take_drops(&mut self) -> Vec<Throw> {
        std::mem::take(&mut self.drops)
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
        rotation[1] = sim::wrap_degrees(rotation[1]);
        self.sequence += 1;
        let mut keyboard = KeyboardMouseFrame {
            activity_sequence: self.sequence,
            ..Default::default()
        };
        for control in self.held.keys() {
            match *control {
                Held::Key(usage) => keyboard.keys.push(usage),
                Held::Mouse(button) => keyboard.mouse_buttons.push(button),
            }
        }
        self.unsampled.clear();
        self.held.retain(|_, left| match left {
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

    /// Attack and use reach the router from their bindings and from the mouse buttons.
    #[test]
    fn attack_and_use_route_from_bindings_and_mouse_buttons() -> Result<()> {
        for (press, action) in [
            ("key.attack", Action::Attack),
            ("MouseLeft", Action::Attack),
            ("key.use", Action::Use),
            ("MouseRight", Action::Use),
        ] {
            let mut controls = Controls::default();
            let mut rotation = [0.; 2];
            controls.apply(
                &InputCommand {
                    press: vec![press.into()],
                    ..Default::default()
                },
                rotation,
            )?;
            assert!(controls.frame(&mut rotation)?.phases[action as usize].pressed);
            let next = controls.frame(&mut rotation)?;
            assert!(next.phases[action as usize].released, "{press}");
        }
        Ok(())
    }

    /// Drops are one-shot, and Control with them throws the stack without being held.
    #[test]
    fn drop_presses_queue_for_one_tick() -> Result<()> {
        let mut controls = Controls::default();
        for press in [vec!["key.drop"], vec!["ControlLeft", "key.drop"]] {
            controls.apply(
                &InputCommand {
                    press: press.into_iter().map(Into::into).collect(),
                    ..Default::default()
                },
                [0.; 2],
            )?;
        }
        assert!(!controls.driven());
        assert_eq!(controls.take_drops(), [Throw::One, Throw::Stack]);
        assert!(controls.take_drops().is_empty());
        let held = controls.apply(
            &InputCommand {
                hold: vec!["key.drop".into()],
                ..Default::default()
            },
            [0.; 2],
        );
        assert!(held.is_err());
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

    fn hold(control: &str) -> InputCommand {
        InputCommand {
            hold: vec![control.into()],
            ..Default::default()
        }
    }

    fn press(control: &str) -> InputCommand {
        InputCommand {
            press: vec![control.into()],
            ..Default::default()
        }
    }

    fn release(control: &str) -> InputCommand {
        InputCommand {
            release: vec![control.into()],
            ..Default::default()
        }
    }

    /// A press and release that both land between two ticks still reach the game once.
    #[test]
    fn a_release_before_the_next_tick_still_presses_for_one() -> Result<()> {
        let mut rotation = [0.; 2];
        for down in [hold("key.attack"), press("key.attack")] {
            let mut controls = Controls::default();
            for command in [&down, &release("key.attack"), &release("key.attack")] {
                controls.apply(command, rotation)?;
            }
            assert!(controls.frame(&mut rotation)?.phases[Action::Attack as usize].pressed);
            assert!(!controls.frame(&mut rotation)?.phases[Action::Attack as usize].held);
            assert!(!controls.driven());
        }
        Ok(())
    }

    #[test]
    fn the_inventory_key_toggles_only_when_it_goes_down() -> Result<()> {
        let mut controls = Controls::default();
        for (command, toggles) in [
            (hold("key.inventory"), true),
            (hold("key.inventory"), false),
            (press("key.inventory"), false),
            (release("key.inventory"), false),
            (release("key.inventory"), false),
            (press("key.inventory"), true),
            (hold("key.inventory"), true),
        ] {
            controls.apply(&command, [0.; 2])?;
            assert_eq!(controls.take_inventory_toggle(), toggles, "{command:?}");
        }
        assert!(!controls.driven());
        Ok(())
    }
}
