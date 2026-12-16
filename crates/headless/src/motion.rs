use crate::controls::Controls;
use anyhow::{Result, ensure};
use client_session::NetworkHandle;
use gameplay::movement::{
    LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocalPhysicsController,
    LocomotionState, MovementTicker, PhysicsAuthorityGate, PhysicsFrameInput,
    PhysicsTickEvidenceContext, ServerTeleportKind, bootstrap::StartGamePhysics,
    flush_player_auth_inputs_guarded,
};
use semantic_input::Action;
use simulation_clock::TICK_DURATION;
use std::time::Duration;

pub struct Motion {
    pub ticker: MovementTicker,
    pub physics: LocalPhysicsController,
    pub rotation: [f32; 2],
    pub sequence: u64,
    locomotion: LocomotionState,
    pub effects: LocalMovementEffectTimeline,
    pub controls: Controls,
    speed: LocalMovementSpeedAuthority,
    time: Duration,
}

impl Motion {
    pub fn new(
        net: &NetworkHandle<usize>,
        start: StartGamePhysics,
        rotation: [f32; 2],
    ) -> Result<Self> {
        let mut ticker = MovementTicker::with_epoch_publisher(net.physics_epoch_publisher());
        let mut physics = LocalPhysicsController::default();
        let mut effects = LocalMovementEffectTimeline::default();
        effects.begin_session(start.session_generation);
        start
            .apply(
                PhysicsAuthorityGate::ProductionEnabled,
                &mut ticker,
                &mut physics,
            )
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        Ok(Self {
            ticker,
            physics,
            rotation,
            sequence: 0,
            locomotion: Default::default(),
            effects,
            controls: Default::default(),
            speed: Default::default(),
            time: Duration::ZERO,
        })
    }
    pub fn anchor(&mut self, position: [f32; 3], grounded: bool, kind: Option<ServerTeleportKind>) {
        let tick = self.ticker.next_tick().saturating_sub(1);
        self.ticker.reanchor_surface_spawn(tick, position);
        self.physics
            .reanchor_network_position(position, tick, grounded);
        if let Some(kind) = kind {
            self.ticker.note_server_teleport(kind)
        } else {
            self.ticker.note_unmarked_local_move_player()
        }
    }
    pub fn step(
        &mut self,
        world: &sim::PaletteWorld<'_>,
        net: &NetworkHandle<usize>,
    ) -> Result<()> {
        let actions = self.controls.frame(&mut self.rotation)?;
        let [pitch, yaw] = self.rotation;
        let v = sim::view_direction(pitch, yaw);
        self.time += TICK_DURATION;
        self.locomotion.decide_frame_ticks(&self.ticker);
        let input = PhysicsFrameInput {
            now: self.time,
            delta: TICK_DURATION,
            active: true,
            input_authority_released: actions.authority_released,
            resolved_movement: false,
            movement_override: false,
            movement: actions.movement,
            raw_movement: actions.raw_movement,
            analogue_movement: actions.analogue_movement,
            movement_buttons: actions.movement_buttons,
            yaw,
            pitch,
            camera_orientation: [v.x as f32, v.y as f32, v.z as f32],
            input_mode: Default::default(),
            jump: actions.phases[Action::Jump as usize],
            sprint: actions.phases[Action::Sprint as usize],
            sneak: actions.phases[Action::Sneak as usize],
            toggle_sprint: false,
            always_sprint: false,
            toggle_sneak: false,
            facts: Default::default(),
            item_use_modifier: None,
            hold: None,
        };
        self.locomotion.advance(
            input,
            &mut self.physics,
            &mut self.ticker,
            &mut self.effects,
            &mut self.speed,
            world,
        );
        ensure!(
            self.ticker.physics_is_authorized(),
            "lost physics authority"
        );
        let context = PhysicsTickEvidenceContext {
            fifo_sequence: self.sequence,
            pose_generation: self.ticker.session_generation(),
            dimension: 0,
            perspective: Default::default(),
            camera_blocked: false,
            camera_fallback: false,
            local_avatar_visible: false,
            look_delta: [0.; 2],
            outbound_authorized: true,
            outbox_depth: self.ticker.pending_count(),
            outbox_drops: self.ticker.dropped_tick_count(),
            free_camera_packet_count: self.ticker.sent_free_camera_packet_count(),
        };
        flush_player_auth_inputs_guarded(
            &mut self.ticker,
            1,
            Some(context),
            |identity, packet, guard, _| net.send_physics_packet(identity, packet, guard),
        )
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let _ = self.ticker.take_tick_evidence();
        Ok(())
    }
}
