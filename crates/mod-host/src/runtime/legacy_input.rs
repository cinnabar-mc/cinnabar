//! Old guest record shapes and host-only physical gates; current imports drop these fields.

use super::{State, cinnabar::extension::gameplay};
use anyhow::Result;
use wasmtime::{
    Engine, StoreContextMut,
    component::{
        Component, Linker,
        types::{ComponentItem, Type},
    },
};

/// Host frame observation; the physical attack hold gates requests and never reaches guests.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub session: u64,
    pub dimension: i32,
    pub eye: gameplay::Vector3,
    pub yaw: f32,
    pub pitch: f32,
    pub attack_held: bool,
    pub frame_seconds: f32,
}

/// Host walking observation; the physical jump hold gates pulses and never reaches guests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovementSnapshot {
    pub session: u64,
    pub dimension: i32,
    pub tick: u64,
    pub velocity: gameplay::Vector3,
    pub on_ground: bool,
    pub jump_held: bool,
    pub eligible: bool,
    pub knockback_sequence: u64,
}

impl From<Snapshot> for gameplay::Snapshot {
    fn from(value: Snapshot) -> Self {
        Self {
            session: value.session,
            dimension: value.dimension,
            eye: value.eye,
            yaw: value.yaw,
            pitch: value.pitch,
            frame_seconds: value.frame_seconds,
        }
    }
}
impl From<MovementSnapshot> for gameplay::MovementSnapshot {
    fn from(value: MovementSnapshot) -> Self {
        Self {
            session: value.session,
            dimension: value.dimension,
            tick: value.tick,
            velocity: value.velocity,
            on_ground: value.on_ground,
            eligible: value.eligible,
            knockback_sequence: value.knockback_sequence,
        }
    }
}

/// Supplies both axes, as every guest built before axes became optional did.
impl From<gameplay::MovementInput> for gameplay::MovementOverride {
    fn from(value: gameplay::MovementInput) -> Self {
        Self {
            right: Some(value.right),
            forward: Some(value.forward),
            jump: value.jump,
            sneak: value.sneak,
            sprint: value.sprint,
        }
    }
}

/// Detects a movement override whose axes are not optional.
fn requires_axes(item: Option<ComponentItem>) -> bool {
    let Some(ComponentItem::ComponentFunc(func)) = item else {
        return false;
    };
    let Some((_, Type::Option(option))) = func.params().next() else {
        return false;
    };
    let Type::Record(record) = option.ty() else {
        return false;
    };
    record
        .fields()
        .any(|field| field.name == "right" && matches!(field.ty, Type::Float32))
}

/// Replaces the gameplay imports only for a built component whose movement override requires
/// both axes. Replacing any import drops the rest, so all of them are linked again here.
pub(super) fn link(
    engine: &Engine,
    component: &Component,
    linker: &mut Linker<State>,
) -> Result<()> {
    for (name, item) in component.component_type().imports(engine) {
        if !name.starts_with("cinnabar:extension/gameplay@") {
            continue;
        }
        let ComponentItem::ComponentInstance(instance) = item else {
            continue;
        };
        if !requires_axes(instance.get_export(engine, "set-movement-input")) {
            continue;
        }
        linker.allow_shadowing(true);
        let mut imports = linker.instance(name)?;
        macro_rules! forward {
            ($wire:literal, $method:ident $(, $arg:ident : $ty:ty)*) => {
                imports.func_wrap($wire, |mut store: StoreContextMut<'_, State>, ($($arg,)*): ($($ty,)*)| {
                    Ok((gameplay::Host::$method(store.data_mut(), $($arg,)*)?,))
                })?;
            };
        }
        forward!("read-movement-input", read_movement_input);
        forward!("cancel-jump", cancel_jump);
        forward!("pulse-jump", pulse_jump);
        forward!("set-movement-intents", set_movement_intents, intents: Option<gameplay::MovementIntents>);
        forward!("set-control-modes", set_control_modes, modes: Option<gameplay::ControlModes>);
        forward!("rotate", rotate, yaw: f32, pitch: f32);
        forward!("set-attack-reach", set_attack_reach, reach: Option<f32>);
        forward!("pulse-attack", pulse_attack);
        forward!("set-block-mining", set_block_mining, held: bool);
        forward!("read-block-target", read_block_target);
        forward!("set-block-mining-target", set_block_mining_target, point: Option<gameplay::Vector3>);
        forward!("break-blocks", break_blocks, positions: Vec<gameplay::BlockPosition>);
        forward!("set-packet-delay", set_packet_delay, delay: u32);
        forward!("read-relayed-position", read_relayed_position);
        forward!("read-camera", read_camera);
        forward!("set-camera-rig", set_camera_rig, rig: Option<gameplay::CameraRig>);
        forward!("request-command", request_command, command: String);
        forward!("play-sound", play_sound, name: String, volume: f32, pitch: f32);
        forward!("read-frame", read_frame);
        forward!("read-movement", read_movement);
        imports.func_wrap(
            "set-movement-input",
            |mut store: StoreContextMut<'_, State>,
             (input,): (Option<gameplay::MovementInput>,)| {
                Ok((gameplay::Host::set_movement_input(
                    store.data_mut(),
                    input.map(Into::into),
                )?,))
            },
        )?;
        linker.allow_shadowing(false);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
