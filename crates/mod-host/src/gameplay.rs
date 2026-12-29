use super::{State, cinnabar};
use crate::{
    CameraDelta, GameplayCameraPose, GameplayCameraRig, GameplayControlModes, GameplayFacts,
    GameplayMovementIntents, GameplayMovementSnapshot, GameplayProjection, GameplaySnapshot,
    GameplayVector3, ModCue, ModSound,
};
use anyhow::{Result, bail, ensure};
use mod_api::{
    MAX_CAMERA_DELTA_RADIANS, MAX_COMMAND_BYTES, MAX_COMMANDS_PER_FRAME, MAX_COMMANDS_PER_SECOND,
    MAX_CUE_NAME_BYTES, MAX_CUE_VALUES, MAX_CUES_PER_FRAME, MAX_INCOMING_CUES,
    MAX_PLAYED_SOUND_PITCH, MAX_PLAYED_SOUND_VOLUME, MAX_RIG_BACK_BLOCKS,
    MAX_RIG_FOV_DELTA_DEGREES, MAX_RIG_ROLL_RADIANS, MAX_RIG_SIDE_BLOCKS, MAX_RIG_VERTICAL_BLOCKS,
    MAX_SOUND_NAME_BYTES, MAX_SOUNDS_PER_FRAME, MIN_PLAYED_SOUND_PITCH,
};

/// Retained movement and camera state plus one frame's commands, cues and sounds.
#[derive(Default)]
pub(super) struct WorldState {
    /// Movement override from the last frame callback that completed in its frame.
    pub movement_input: Option<crate::GameplayMovementOverride>,
    pending_movement_input: Option<crate::GameplayMovementOverride>,
    /// Sprint and sneak holds, retained like `movement_input`.
    pub movement_intents: Option<GameplayMovementIntents>,
    pending_movement_intents: Option<GameplayMovementIntents>,
    /// Control modes added to the player's own, retained like `movement_input`.
    pub control_modes: Option<GameplayControlModes>,
    pending_control_modes: Option<GameplayControlModes>,
    /// The next commit cannot renew movement output: its callback started in an earlier frame
    /// or is `init`.
    hold: bool,
    pub rig: Option<GameplayCameraRig>,
    pub commands: Vec<String>,
    pub cues: Vec<ModCue>,
    pub sounds: Vec<ModSound>,
    /// Delivered before a callback and dropped after it.
    pub incoming: Vec<ModCue>,
    polls: u32,
    sound_attempts: usize,
    pending_rig: Option<Option<GameplayCameraRig>>,
    pending_commands: Vec<String>,
    pending_cues: Vec<ModCue>,
    pending_sounds: Vec<ModSound>,
    window_seconds: f32,
    window_sent: usize,
}

impl WorldState {
    /// Freezes import reads and starts empty writes without copying committed output ownership.
    pub(super) fn transaction(&self) -> Self {
        Self {
            movement_input: None,
            pending_movement_input: None,
            movement_intents: None,
            pending_movement_intents: None,
            control_modes: None,
            pending_control_modes: None,
            hold: false,
            rig: None,
            commands: Vec::new(),
            cues: Vec::new(),
            sounds: Vec::new(),
            incoming: self.incoming.clone(),
            polls: 0,
            sound_attempts: 0,
            pending_rig: None,
            pending_commands: Vec::new(),
            pending_cues: Vec::new(),
            pending_sounds: Vec::new(),
            window_sent: self.window_sent,
            window_seconds: 0.,
        }
    }

    /// Keeps rate accounting host-owned and discards actions completed after their frame.
    pub(super) fn accept(&mut self, transaction: Self, current_frame: bool, camera_blocked: bool) {
        self.hold = !current_frame;
        if current_frame {
            self.pending_movement_input = transaction.pending_movement_input;
            self.pending_movement_intents = transaction.pending_movement_intents;
            self.pending_control_modes = transaction.pending_control_modes;
            if !camera_blocked {
                self.pending_rig = transaction.pending_rig;
            }
            self.pending_commands = transaction.pending_commands;
            self.pending_cues = transaction.pending_cues;
            self.sound_attempts = transaction.sound_attempts;
            self.pending_sounds = transaction.pending_sounds;
        }
    }

    /// Drops unconsumed one-frame output. The committed rig and movement output are retained
    /// until a callback completing in its frame replaces them, so a deferred, suspended or
    /// recovering callback does not release controls the guest renews every frame.
    pub fn begin_frame(&mut self) {
        self.pending_movement_input = None;
        self.pending_movement_intents = None;
        self.pending_control_modes = None;
        self.hold = false;
        self.polls = 0;
        self.sound_attempts = 0;
        self.commands.clear();
        self.cues.clear();
        self.sounds.clear();
        self.pending_rig = None;
        self.pending_commands.clear();
        self.pending_cues.clear();
        self.pending_sounds.clear();
    }

    /// Advances the one-second command rate window by host-measured frame time.
    pub fn advance_command_window(&mut self, seconds: f32) {
        self.window_seconds += seconds;
        if self.window_seconds >= 1.0 {
            self.window_seconds = 0.0;
            self.window_sent = 0;
        }
    }

    /// Initialization, including fuel recovery, cannot renew movement or publish frame sounds.
    pub(super) fn prepare_init_commit(&mut self) {
        self.hold = true;
        self.pending_sounds.clear();
    }

    /// Releases retained movement output that the guest could not renew under `controls`,
    /// with the same eligibility its imports check.
    pub(super) fn release_unrenewable(&mut self, controls: &crate::ControlFrame) {
        let gameplay = controls.focused && controls.gameplay;
        if !gameplay || controls.panel_open {
            self.movement_input = None;
        }
        if !gameplay {
            self.movement_intents = None;
            self.control_modes = None;
        }
    }

    /// Releases all retained movement output.
    pub(super) fn release_movement(&mut self) {
        self.movement_input = None;
        self.movement_intents = None;
        self.control_modes = None;
    }

    pub fn commit(&mut self) {
        if !std::mem::take(&mut self.hold) {
            self.movement_input = self.pending_movement_input.take();
            self.movement_intents = self.pending_movement_intents.take();
            self.control_modes = self.pending_control_modes.take();
        }
        if let Some(rig) = self.pending_rig.take() {
            self.rig = rig;
        }
        self.commands = std::mem::take(&mut self.pending_commands);
        self.window_sent += self.commands.len();
        self.cues = std::mem::take(&mut self.pending_cues);
        self.sounds = std::mem::take(&mut self.pending_sounds);
    }
}

fn finite(point: &GameplayVector3) -> bool {
    point.x.is_finite() && point.y.is_finite() && point.z.is_finite()
}

fn rig_valid(rig: &GameplayCameraRig) -> bool {
    let offset = &rig.offset;
    finite(offset)
        && rig.roll.is_finite()
        && rig.fov_delta.is_finite()
        && offset.x.abs() <= MAX_RIG_SIDE_BLOCKS
        && offset.y.abs() <= MAX_RIG_VERTICAL_BLOCKS
        && (0.0..=MAX_RIG_BACK_BLOCKS).contains(&offset.z)
        && rig.roll.abs() <= MAX_RIG_ROLL_RADIANS
        && rig.fov_delta.abs() <= MAX_RIG_FOV_DELTA_DEGREES
}

/// Accepts `/name args` only for a granted bare name, in printable ASCII.
fn command_allowed(command: &str, granted: &[String]) -> bool {
    let Some(body) = command.strip_prefix('/') else {
        return false;
    };
    let name = body.split(' ').next().unwrap_or_default();
    command.len() <= MAX_COMMAND_BYTES
        && command.bytes().all(|byte| (0x20..0x7f).contains(&byte))
        && granted.iter().any(|granted| granted == name)
}

/// Cue and sound names share an alphabet but have separate byte limits.
fn valid_name(name: &str, max_bytes: usize) -> bool {
    !name.is_empty()
        && name.len() <= max_bytes
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
}

impl cinnabar::extension::events::Host for State {
    fn emit(&mut self, name: String, values: Vec<f32>) -> Result<Result<(), String>> {
        if self.world.pending_cues.len() >= MAX_CUES_PER_FRAME {
            bail!("cue budget exhausted");
        }
        if !cue_valid(&name, &values) {
            return Ok(Err(
                "cue must be a short name with a few finite values".into()
            ));
        }
        self.world.pending_cues.push(ModCue { name, values });
        Ok(Ok(()))
    }

    fn poll(&mut self) -> Result<Vec<ModCue>> {
        self.world.polls += 1;
        if self.world.polls > mod_api::MAX_IMPORT_WRITES {
            bail!("cue poll budget exhausted");
        }
        Ok(self.world.incoming.clone())
    }
}

fn cue_valid(name: &str, values: &[f32]) -> bool {
    valid_name(name, MAX_CUE_NAME_BYTES)
        && values.len() <= MAX_CUE_VALUES
        && values.iter().all(|v| v.is_finite())
}

/// Keeps only cues a guest could have emitted, up to the per-callback bound.
pub(super) fn incoming(cues: Vec<ModCue>) -> Vec<ModCue> {
    cues.into_iter()
        .filter(|cue| cue_valid(&cue.name, &cue.values))
        .take(MAX_INCOMING_CUES)
        .collect()
}

/// Rejects malformed host frames before granting a guest any access to them.
pub(super) fn validate_snapshot(snapshot: Option<&GameplaySnapshot>) -> Result<()> {
    let Some(frame) = snapshot else { return Ok(()) };
    ensure!(
        finite(&frame.eye)
            && frame.yaw.is_finite()
            && frame.pitch.is_finite()
            && frame.frame_seconds.is_finite()
            && (0.0..=1.0).contains(&frame.frame_seconds),
        "invalid gameplay pose or frame duration"
    );
    Ok(())
}

/// Rejects non-finite client facts before any guest can read them.
pub(super) fn validate_facts(facts: &GameplayFacts) -> Result<()> {
    ensure!(
        facts
            .movement_input
            .is_none_or(|input| valid_axis(input.right) && valid_axis(input.forward)),
        "invalid movement input axes"
    );
    ensure!(
        facts
            .camera
            .is_none_or(|(camera, projection)| finite(&camera.position)
                && camera.yaw.is_finite()
                && camera.pitch.is_finite()
                && projection.vertical_fov.is_finite()
                && projection.vertical_fov > 0.0
                && projection.aspect_ratio.is_finite()
                && projection.aspect_ratio > 0.0
                && projection.hud_origin.0.is_finite()
                && projection.hud_origin.1.is_finite()
                && projection.hud_size.0.is_finite()
                && projection.hud_size.0 > 0.
                && projection.hud_size.1.is_finite()
                && projection.hud_size.1 > 0.
                && [projection.x, projection.y, projection.z, projection.w]
                    .into_iter()
                    .flat_map(<[f32; 4]>::from)
                    .all(f32::is_finite))
            && facts
                .damage_shake
                .is_none_or(|shake| shake.roll.is_finite() && shake.pitch.is_finite()),
        "invalid gameplay facts"
    );
    Ok(())
}

/// Movement and pose must refer to the same captured input authority.
pub(super) fn validate_movement(
    snapshot: Option<&GameplaySnapshot>,
    movement: Option<&GameplayMovementSnapshot>,
) -> Result<()> {
    let Some(movement) = movement else {
        return Ok(());
    };
    let Some(snapshot) = snapshot else {
        bail!("movement requires a gameplay frame")
    };
    ensure!(
        movement.session == snapshot.session && movement.dimension == snapshot.dimension,
        "movement authority does not match the gameplay frame"
    );
    ensure!(finite(&movement.velocity), "invalid movement velocity");
    Ok(())
}

impl State {
    /// Charge even denied reads against the shared callback allowance.
    pub(super) fn charge_gameplay_read(&mut self) -> Result<()> {
        self.gameplay_reads += 1;
        ensure!(
            self.gameplay_reads <= mod_api::MAX_GAMEPLAY_READS,
            "gameplay read budget exhausted"
        );
        Ok(())
    }

    /// Both camera imports see one frozen pair for the lifetime of the callback.
    fn presented_camera<T>(
        &mut self,
        select: impl FnOnce((GameplayCameraPose, GameplayProjection)) -> T,
    ) -> Result<Result<Option<T>, String>> {
        self.charge_gameplay_read()?;
        if !(self.grants.players || self.grants.terrain) {
            return Ok(Err("local pose capability denied".into()));
        }
        Ok(Ok(self
            .snapshot
            .as_ref()
            .and(self.gameplay_facts.camera)
            .map(select)))
    }
}

impl cinnabar::extension::gameplay::Host for State {
    /// Reads only the admitted input captured before mod output is applied.
    fn read_movement_input(
        &mut self,
    ) -> Result<Result<Option<crate::GameplayMovementInput>, String>> {
        if !self.grants.movement {
            return Ok(Err("movement capability denied".into()));
        }
        let owned = self.controls.frame.focused
            && self.controls.frame.gameplay
            && !self.controls.frame.panel_open;
        Ok(Ok(self.gameplay_facts.movement_input.filter(|_| owned)))
    }

    /// Stages bounded axis replacements and button holds; omission restores ordinary input.
    fn set_movement_input(
        &mut self,
        input: Option<crate::GameplayMovementOverride>,
    ) -> Result<Result<(), String>> {
        self.motion.write()?;
        if !self.grants.movement {
            return Ok(Err("movement capability denied".into()));
        }
        if input.is_some()
            && !(self.controls.frame.focused
                && self.controls.frame.gameplay
                && !self.controls.frame.panel_open)
        {
            return Ok(Err("movement input requires focused gameplay".into()));
        }
        if input.is_some_and(|input| {
            ![input.right, input.forward]
                .into_iter()
                .flatten()
                .all(valid_axis)
        }) {
            return Ok(Err("movement axes must be finite and within -1..1".into()));
        }
        self.world.pending_movement_input = input;
        Ok(Ok(()))
    }

    /// Stages sprint and sneak holds for this focused gameplay frame; none releases both.
    fn set_movement_intents(
        &mut self,
        intents: Option<GameplayMovementIntents>,
    ) -> Result<Result<(), String>> {
        self.motion.write()?;
        if !self.grants.movement {
            return Ok(Err("movement capability denied".into()));
        }
        if intents.is_some() && !(self.controls.frame.focused && self.controls.frame.gameplay) {
            return Ok(Err("movement intents require focused gameplay".into()));
        }
        self.world.pending_movement_intents = intents;
        Ok(Ok(()))
    }
    /// Stages control modes for this focused gameplay frame; none restores the player's own.
    fn set_control_modes(
        &mut self,
        modes: Option<GameplayControlModes>,
    ) -> Result<Result<(), String>> {
        self.motion.write()?;
        if !self.grants.movement {
            return Ok(Err("movement capability denied".into()));
        }
        if modes.is_some() && !(self.controls.frame.focused && self.controls.frame.gameplay) {
            return Ok(Err("control modes require focused gameplay".into()));
        }
        self.world.pending_control_modes = modes;
        Ok(Ok(()))
    }
    fn read_movement(
        &mut self,
    ) -> Result<Result<Option<cinnabar::extension::gameplay::MovementSnapshot>, String>> {
        self.charge_gameplay_read()?;
        if !self.grants.movement {
            return Ok(Err("movement capability denied".into()));
        }
        Ok(Ok(self.motion.snapshot.map(Into::into)))
    }

    fn cancel_jump(&mut self) -> Result<Result<(), String>> {
        self.motion.write()?;
        if !self.grants.movement {
            return Ok(Err("movement capability denied".into()));
        }
        self.motion.pending_jump_cancel = true;
        Ok(Ok(()))
    }

    fn pulse_jump(&mut self) -> Result<Result<(), String>> {
        self.motion.write()?;
        if !self.grants.movement {
            return Ok(Err("movement capability denied".into()));
        }
        if !self
            .motion
            .snapshot
            .as_ref()
            .is_some_and(|movement| movement.eligible && !movement.jump_held)
        {
            return Ok(Err(
                "jump requires eligible captured gameplay without held jump".into(),
            ));
        }
        self.motion.pending_jump = true;
        Ok(Ok(()))
    }

    fn set_attack_reach(&mut self, blocks: Option<f32>) -> Result<Result<(), String>> {
        self.set_reach(blocks)
    }

    fn pulse_attack(&mut self) -> Result<Result<(), String>> {
        State::pulse_attack(self)
    }

    fn set_block_mining(&mut self, held: bool) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !self.grants.interaction {
            return Ok(Err("interaction capability denied".into()));
        }
        if held
            && (self.snapshot.is_none()
                || !self.controls.frame.focused
                || !self.controls.frame.gameplay
                || self.controls.frame.panel_open)
        {
            return Ok(Err("block mining requires focused gameplay".into()));
        }
        self.controls.pending_interaction.block_mining = held;
        Ok(Ok(()))
    }

    fn read_block_target(&mut self) -> Result<Result<Option<GameplayVector3>, String>> {
        self.controls.budget(false)?;
        if !self.grants.terrain {
            return Ok(Err("terrain capability denied".into()));
        }
        Ok(Ok(self.gameplay_facts.block_target.filter(|_| {
            self.snapshot.is_some()
                && self.controls.frame.focused
                && self.controls.frame.gameplay
                && !self.controls.frame.panel_open
        })))
    }

    fn break_blocks(
        &mut self,
        positions: Vec<crate::GameplayBlockPosition>,
    ) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !(self.grants.interaction && self.grants.terrain) {
            return Ok(Err("interaction and terrain capabilities required".into()));
        }
        let Some(frame) = self.snapshot.as_ref().filter(|_| {
            self.controls.frame.focused
                && self.controls.frame.gameplay
                && !self.controls.frame.panel_open
        }) else {
            return Ok(Err("block destruction requires focused gameplay".into()));
        };
        let pending = &mut self.controls.pending_interaction.block_breaks;
        if positions.len() > mod_api::MAX_BLOCK_BREAKS.saturating_sub(pending.len()) {
            return Ok(Err("too many block destruction requests".into()));
        }
        if positions.iter().any(|p| {
            [p.x, p.y, p.z]
                .into_iter()
                .zip([frame.eye.x, frame.eye.y, frame.eye.z])
                .map(|(v, eye)| (f64::from(v) + 0.5 - f64::from(eye)).powi(2))
                .sum::<f64>()
                > f64::from(mod_api::MAX_BLOCK_BREAK_DISTANCE).powi(2)
        }) {
            return Ok(Err("block destruction request out of range".into()));
        }
        pending.extend(positions);
        pending.sort_unstable_by_key(|p| (p.x, p.y, p.z));
        pending.dedup_by_key(|p| (p.x, p.y, p.z));
        Ok(Ok(()))
    }

    fn set_block_mining_target(
        &mut self,
        point: Option<GameplayVector3>,
    ) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !(self.grants.interaction && self.grants.terrain) {
            return Ok(Err("interaction and terrain capabilities required".into()));
        }
        if let Some(point) = point {
            if self.snapshot.is_none()
                || !self.controls.frame.focused
                || !self.controls.frame.gameplay
                || self.controls.frame.panel_open
                || !self.gameplay_facts.attack_held
            {
                return Ok(Err(
                    "mining target requires physical attack in focused gameplay".into(),
                ));
            }
            if ![point.x, point.y, point.z]
                .iter()
                .all(|v| v.is_finite() && v.abs() < (i32::MAX - 16) as f32)
            {
                return Ok(Err("invalid mining point".into()));
            }
        }
        self.controls.pending_interaction.block_mining_target = point;
        Ok(Ok(()))
    }

    /// The presented camera, available with the same grants and frame as `read-frame`.
    fn read_camera(&mut self) -> Result<Result<Option<GameplayCameraPose>, String>> {
        self.presented_camera(|(pose, _)| pose)
    }

    fn read_projection(&mut self) -> Result<Result<Option<GameplayProjection>, String>> {
        self.presented_camera(|(_, projection)| projection)
    }

    /// The current input-owned eye pose and frame duration, under players or terrain authority.
    fn read_frame(
        &mut self,
    ) -> Result<Result<Option<cinnabar::extension::gameplay::Snapshot>, String>> {
        self.charge_gameplay_read()?;
        if !(self.grants.players || self.grants.terrain) {
            return Ok(Err("local pose capability denied".into()));
        }
        Ok(Ok(self.snapshot.clone().map(Into::into)))
    }

    fn set_camera_rig(&mut self, rig: Option<GameplayCameraRig>) -> Result<Result<(), String>> {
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
        if let Some(rig) = &rig {
            if self.snapshot.is_none() {
                return Ok(Err("camera rig requires a current gameplay frame".into()));
            }
            if !rig_valid(rig) {
                return Ok(Err("camera rig must be finite and within its bounds".into()));
            }
        }
        self.world.pending_rig = Some(rig);
        Ok(Ok(()))
    }

    fn request_command(&mut self, command: String) -> Result<Result<(), String>> {
        if self.world.pending_commands.len() >= MAX_COMMANDS_PER_FRAME {
            bail!("command budget exhausted");
        }
        if self.grants.commands.is_empty() {
            return Ok(Err("commands capability denied".into()));
        }
        if self.snapshot.is_none() {
            return Ok(Err("commands require a current gameplay frame".into()));
        }
        if !command_allowed(&command, &self.grants.commands) {
            return Ok(Err(
                "command is not granted or not short printable text".into()
            ));
        }
        if self.world.window_sent + self.world.pending_commands.len() >= MAX_COMMANDS_PER_SECOND {
            return Ok(Err("command rate limit reached".into()));
        }
        self.world.pending_commands.push(command);
        Ok(Ok(()))
    }

    fn play_sound(&mut self, name: String, volume: f32, pitch: f32) -> Result<Result<(), String>> {
        self.world.sound_attempts += 1;
        if self.world.sound_attempts > MAX_SOUNDS_PER_FRAME {
            bail!("sound budget exhausted");
        }
        if !self.grants.audio {
            return Ok(Err("audio capability denied".into()));
        }
        if !valid_name(&name, MAX_SOUND_NAME_BYTES) {
            return Ok(Err("invalid sound definition name".into()));
        }
        if !(0.0..=MAX_PLAYED_SOUND_VOLUME).contains(&volume)
            || !(MIN_PLAYED_SOUND_PITCH..=MAX_PLAYED_SOUND_PITCH).contains(&pitch)
        {
            return Ok(Err("sound volume or pitch out of range".into()));
        }
        self.world.pending_sounds.push(ModSound {
            name,
            volume,
            pitch,
        });
        Ok(Ok(()))
    }

    fn rotate(&mut self, yaw_delta: f32, pitch_delta: f32) -> Result<Result<(), String>> {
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
        if self.snapshot.is_none() {
            return Ok(Err("camera requires a current gameplay frame".into()));
        }
        let current = self.pending_camera.unwrap_or_default();
        let next = CameraDelta {
            yaw: current.yaw + yaw_delta,
            pitch: current.pitch + pitch_delta,
        };
        if !yaw_delta.is_finite()
            || !pitch_delta.is_finite()
            || !next.yaw.is_finite()
            || !next.pitch.is_finite()
            || next.yaw.abs() > MAX_CAMERA_DELTA_RADIANS
            || next.pitch.abs() > MAX_CAMERA_DELTA_RADIANS
        {
            return Ok(Err(
                "camera delta must be finite and within the per-frame limit".into(),
            ));
        }
        self.pending_camera = Some(next);
        Ok(Ok(()))
    }
}

#[cfg(test)]
#[path = "gameplay_tests.rs"]
mod tests;

/// Accepts only a finite walking axis within -1..1.
fn valid_axis(axis: f32) -> bool {
    axis.is_finite() && (-1.0..=1.0).contains(&axis)
}
