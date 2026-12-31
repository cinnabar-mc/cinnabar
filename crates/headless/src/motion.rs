use crate::{controls::Controls, interact::Interactions};
use anyhow::{Result, ensure};
use client_session::{NetworkHandle, PacketSendError};
use client_world::{CommittedControlEvent, LocalPlayerFacts, WorldAuthority};
use gameplay::{
    item_use::{ItemUseRuntime, selection::progress_animation},
    movement::{
        LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocalPhysicsController,
        LocomotionState, MovementSendError, MovementTicker, PhysicsAuthorityGate, PhysicsFrameHold,
        PhysicsFrameInput, PhysicsTickEvidenceContext, bootstrap::StartGamePhysics,
        flush_player_auth_inputs_guarded, local_facts, send_movement_prediction_sync_for_actor,
    },
};
use player_state::PlayerState;
use semantic_input::{Action, ActionSnapshot};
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
        dimension: i32,
    ) -> Result<Self> {
        let mut ticker = MovementTicker::with_epoch_publisher(net.physics_epoch_publisher());
        let mut physics = LocalPhysicsController::default();
        let mut effects = LocalMovementEffectTimeline::default();
        effects.begin_session(start.session_generation);
        let mut speed = LocalMovementSpeedAuthority::default();
        speed.begin_session(start.session_generation, dimension);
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
            speed,
            time: Duration::ZERO,
        })
    }

    /// Applies one committed control to the player's facts and movement.
    pub fn apply(
        &mut self,
        control: CommittedControlEvent,
        world: &sim::PaletteWorld<'_>,
        facts: &mut LocalPlayerFacts,
        dimension: i32,
        dimension_transfer_active: bool,
    ) {
        let session = self.ticker.session_generation();
        match control {
            CommittedControlEvent::MovePlayer { movement, .. } => {
                self.rotation = [movement.pitch, movement.yaw]
            }
            CommittedControlEvent::LocalMovementFlags {
                flags, replacement, ..
            } => {
                if replacement {
                    facts.clear_actor_movement_flags(session);
                }
                facts.apply_local_movement_flags(session, flags);
            }
            CommittedControlEvent::LocalMovementSpeed {
                modifiers,
                replacement,
                ..
            } => {
                if replacement {
                    facts.clear_movement_modifiers(session);
                }
                facts.apply_movement_modifiers(session, modifiers);
            }
            CommittedControlEvent::ClientInputLocks { locks, .. } => {
                facts.apply_input_locks(session, locks);
                self.physics.revoke_input_requests(locks);
                self.locomotion.revoke_input_requests(locks);
            }
            _ => {}
        }
        gameplay::committed_control::CommittedGameplayState {
            session_generation: session,
            movement: &mut self.ticker,
            physics: &mut self.physics,
            effects: &mut self.effects,
            speed: &mut self.speed,
            dimension,
            dimension_transfer_active,
        }
        .apply(control, world, |_| {});
    }

    /// Simulates one tick of `actions`; `hold` freezes the player instead.
    pub fn advance(
        &mut self,
        actions: &ActionSnapshot,
        world: &sim::PaletteWorld<'_>,
        authority: &WorldAuthority,
        player: &PlayerState,
        item_use: &ItemUseRuntime,
        hold: Option<PhysicsFrameHold>,
    ) -> Result<()> {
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
            touch_steering: actions.touch_steering,
            yaw,
            pitch,
            camera_orientation: [v.x as f32, v.y as f32, v.z as f32],
            interaction_aim: None, // Nothing is drawn.
            assisted_aim: None,
            input_mode: Default::default(),
            jump: actions.phases[Action::Jump as usize],
            sprint: actions.phases[Action::Sprint as usize],
            sneak: actions.phases[Action::Sneak as usize],
            fly_up_slow: actions.phases[Action::FlyUpSlow as usize],
            keyboard_look: Default::default(),
            fly_down_slow: actions.phases[Action::FlyDownSlow as usize],
            toggle_sprint: false,
            always_sprint: false,
            toggle_sneak: false,
            touch_auto_jump: false,
            facts: local_facts::read(Some(player), authority, item_use.is_using()),
            item_use_modifier: item_use.movement_modifier(),
            hold,
        };
        ensure!(
            self.locomotion.advance(
                input,
                &mut self.physics,
                &mut self.ticker,
                &mut self.effects,
                &mut self.speed,
                world,
            ),
            "lost physics authority"
        );
        Ok(())
    }

    /// Sends the prediction sync due after a simulated tick.
    pub fn sync_prediction(
        &mut self,
        authority: &WorldAuthority,
        player: &PlayerState,
        net: &NetworkHandle<usize>,
    ) {
        let using_item = self.physics.live_using_item();
        send_movement_prediction_sync_for_actor(
            &mut self.physics,
            || Some((authority.local_actor()?, authority.local_player_unique_id())),
            player.facts.movement_modifiers().air_drag,
            self.speed.reported_current(),
            Some(using_item),
            |packet| net.send_movement_packet(packet).is_ok(),
        );
    }

    /// Sends the oldest unsent input, after any eating progress and hover report due on its
    /// tick.
    pub fn flush(
        &mut self,
        net: &NetworkHandle<usize>,
        authority: &mut WorldAuthority,
        player: &PlayerState,
        interactions: &mut Interactions,
    ) -> Result<()> {
        let context = PhysicsTickEvidenceContext {
            fifo_sequence: self.sequence,
            pose_generation: self.ticker.session_generation(),
            dimension: authority.current_dimension(),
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
        let using = interactions.item_use.progress_selection(player);
        let animation = using
            .as_ref()
            .and_then(|using| progress_animation(player, authority, using));
        let Interactions {
            item_use, hover, ..
        } = interactions;
        let runtime_id = authority.local_player_runtime_id();
        match flush_player_auth_inputs_guarded(
            &mut self.ticker,
            1,
            Some(context),
            |identity, packet, guard, _| {
                item_use.send_progress_tick(
                    identity.tick.get(),
                    runtime_id,
                    using.as_ref(),
                    animation,
                    |packet| net.send_inventory_packet(packet),
                )?;
                hover.send_tick(identity, authority, |packet| {
                    net.send_inventory_packet(packet)
                })?;
                net.send_physics_packet(identity, packet, guard)
            },
        ) {
            Ok(_) | Err(MovementSendError::Transport(PacketSendError::Full(_))) => {}
            Err(error) => anyhow::bail!("{error:?}"),
        }
        let _ = self.ticker.take_tick_evidence();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_actor_accepts_speed_updates() -> Result<()> {
        let start = StartGamePhysics {
            session_generation: 7,
            position: [0.5, 1.62, 0.5],
            rewind_history_size: 0,
            base_game_version: Default::default(),
            auto_fly: false,
            collision_registry_complete: true,
        };
        let mut motion = Motion::new(&NetworkHandle::disconnected(), start, [0.; 2], 0)?;
        motion.speed.apply(
            7,
            1,
            0,
            client_world::MovementSpeedAttribute::unmodified(0.25),
        );
        assert_eq!(motion.speed.reported_current(), Some(0.25));
        Ok(())
    }
}
