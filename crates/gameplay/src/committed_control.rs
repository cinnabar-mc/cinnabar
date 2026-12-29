//! Applies FIFO-committed server authority to local gameplay before the next physics tick.
//!
//! Notification callbacks run at their original points inside reconciliation. Presentation
//! and evidence adapters can observe the change without owning prediction decisions.

use crate::movement::{
    self, LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocalPhysicsController,
    MovementSpeedUpdate, MovementTicker, PhysicsCorrectionMode, PhysicsCorrectionOutcome,
    ServerTeleportKind, reconcile_candidate_physics_correction, reconcile_committed_correction,
};
use client_world::CommittedControlEvent;
use sim::CollisionWorld;
use tracing::warn;

/// The local interpolation boundary requested by a committed spatial change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialReset {
    Correction,
    Dimension,
}

/// Whether the caller should publish environment state or reset its frame adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlDisposition {
    Handled,
    Environment,
    /// Physics eases or keeps the pose; the caller applies the filtered aim and keeps its
    /// frame and camera history.
    Aim,
    Spatial(SpatialReset),
}

/// Synchronous observations emitted before their corresponding downstream publication.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ControlObservation {
    Hurt {
        source_direction: Option<[f32; 2]>,
    },
    Knockback {
        motion: [f32; 3],
    },
    BeforeSpatial(CommittedControlEvent),
    Correction {
        outcome: PhysicsCorrectionOutcome,
        previous: [f32; 3],
        position: [f32; 3],
    },
    Dimension,
}

/// Mutable gameplay owners for one already committed control, without a second state copy.
pub struct CommittedGameplayState<'a> {
    pub movement: &'a mut MovementTicker,
    pub physics: &'a mut LocalPhysicsController,
    pub effects: &'a mut LocalMovementEffectTimeline,
    pub speed: &'a mut LocalMovementSpeedAuthority,
    pub session_generation: u64,
    pub dimension: i32,
    pub dimension_transfer_active: bool,
}

impl CommittedGameplayState<'_> {
    /// Applies authority and reports observations in the existing per-control order.
    /// The caller drains transport latency controls before entering this method.
    pub fn apply(
        &mut self,
        control: CommittedControlEvent,
        world: &impl CollisionWorld,
        observe: impl FnMut(ControlObservation),
    ) -> ControlDisposition {
        self.physics.publish_replayed_movement_speed(self.speed);
        let disposition = self.apply_control(control, world, observe);
        self.physics.publish_replayed_movement_speed(self.speed);
        disposition
    }

    /// Applies one control before publishing any resulting replayed speed.
    fn apply_control(
        &mut self,
        control: CommittedControlEvent,
        world: &impl CollisionWorld,
        mut observe: impl FnMut(ControlObservation),
    ) -> ControlDisposition {
        if let CommittedControlEvent::LocalActorMove { movement, .. } = control
            && movement.dimension != self.dimension
        {
            return ControlDisposition::Handled;
        }
        if let CommittedControlEvent::LocalHurt {
            source_direction, ..
        } = control
        {
            observe(ControlObservation::Hurt { source_direction });
            return ControlDisposition::Handled;
        }
        if matches!(
            control,
            CommittedControlEvent::LocalDeath { .. }
                | CommittedControlEvent::PlayerListChanged { .. }
                | CommittedControlEvent::DimensionChangeAck { .. }
                | CommittedControlEvent::ClientInputLocks { .. }
        ) {
            return ControlDisposition::Handled;
        }
        if let CommittedControlEvent::LocalMovementEffect { sequence, event } = control {
            let previous = self.effects.strength(event.effect_id);
            self.effects.apply(self.session_generation, sequence, event);
            if !LocalMovementEffectTimeline::takes(&event) {
                return ControlDisposition::Handled;
            }
            let speed = self
                .speed
                .apply_effect(self.session_generation, sequence, event);
            if self.movement.physics_is_authorized() && event.tick != 0 {
                self.physics.retime_effect(
                    event.tick,
                    event.effect_id,
                    self.effects.current_snapshot(),
                );
                if let Some(edit) = speed {
                    self.physics.retime_movement_speed(event.tick, edit);
                    if self.physics.rewrites_history(event.tick) {
                        self.speed.note_recorded();
                    }
                }
                // Only an effect that starts, ends or changes strength asks for a rewind.
                let edit = if self.effects.strength(event.effect_id) == previous {
                    movement::Edit::Noted
                } else {
                    movement::Edit::Rewinds
                };
                self.physics.note_clamped_edit(event.tick, edit);
            }
            return ControlDisposition::Handled;
        }
        if let CommittedControlEvent::LocalMovementSpeed {
            sequence,
            dimension,
            movement,
            movement_received,
            replacement,
            underwater,
            lava,
            modifiers,
            tick,
        } = control
        {
            if replacement {
                self.speed.replace_actor(self.session_generation, dimension);
            }
            let mut edited = false;
            if movement_received && movement.is_none() {
                self.speed
                    .invalidate_reported(self.session_generation, sequence, dimension);
            }
            let authorized = self.movement.physics_is_authorized();
            let live = self.speed.attribute();
            if let Some(attribute) = movement {
                if authorized && self.physics.recorded_speed_matches(tick, &attribute) {
                    self.speed
                        .note_repeated(self.session_generation, sequence, dimension);
                } else if self
                    .speed
                    .apply(self.session_generation, sequence, dimension, attribute)
                    && authorized
                    && let Some(attribute) = self.speed.attribute()
                {
                    edited |= self
                        .physics
                        .retime_movement_speed(tick, MovementSpeedUpdate::Attribute(attribute))
                        .is_some();
                    if self.physics.rewrites_history(tick) {
                        self.speed.note_recorded();
                    } else if !self.physics.names_a_frame(tick) {
                        self.speed.note_unstamped();
                    } else if !live.is_some_and(|live| live.same_value(&attribute)) {
                        // The tick about to run keeps it, so the next rewind starts there even
                        // if one before that tick overtakes it.
                        self.physics.note_live_speed(tick);
                        edited = true;
                    }
                }
            }
            if (underwater.is_some() || lava.is_some())
                && let Some(speeds) = self.speed.apply_liquid(
                    self.session_generation,
                    sequence,
                    dimension,
                    underwater,
                    lava,
                )
                && authorized
            {
                edited |= self
                    .physics
                    .retime_liquid_movement_speeds(tick, speeds)
                    .is_some();
            }
            if authorized {
                edited |= self
                    .physics
                    .retime_movement_modifiers(tick, modifiers)
                    .is_some();
            }
            if edited {
                self.physics.note_edit(tick, movement::Edit::Noted);
            }
            return ControlDisposition::Handled;
        }
        if let CommittedControlEvent::LocalGameMode { spectator, .. } = control {
            if spectator {
                self.physics.stop_item_use_for_game_mode();
            }
            return ControlDisposition::Handled;
        }
        if let CommittedControlEvent::LocalMovementFlags {
            tick,
            flags,
            dimensions,
            replacement,
            ..
        } = control
        {
            if replacement {
                self.physics
                    .replace_actor_authority(flags, dimensions.expect("replacement dimensions"));
                return ControlDisposition::Handled;
            }
            if self.movement.physics_is_authorized() {
                self.physics.defer_actor_data(tick, flags, dimensions);
            }
            return ControlDisposition::Handled;
        }
        if matches!(
            control,
            CommittedControlEvent::SetTime { .. }
                | CommittedControlEvent::WorldClocks { .. }
                | CommittedControlEvent::WeatherCycle { .. }
                | CommittedControlEvent::DaylightCycle { .. }
                | CommittedControlEvent::Weather { .. }
        ) {
            return ControlDisposition::Environment;
        }
        if let CommittedControlEvent::LocalMovementBoost { event, .. } = control {
            // Vanilla applies a boost from the tick the server stamped, and only one that
            // starts or ends asks for a rewind.
            if let Some(boost) = movement::MovementBoost::from_kind(event.kind) {
                let span = movement::BoostSpan::from_wire(event.duration_ticks);
                let previous = self.physics.boosted_now(boost);
                self.physics.record_server_boost(boost, event.tick, span);
                if event.tick != 0 && self.movement.physics_is_authorized() {
                    let edit = if self.physics.boosted_now(boost) == previous {
                        movement::Edit::Noted
                    } else {
                        movement::Edit::Rewinds
                    };
                    self.physics.note_clamped_edit(event.tick, edit);
                }
            }
            return ControlDisposition::Handled;
        }
        if let CommittedControlEvent::VehicleMovementCorrection {
            correction,
            vehicle_runtime_id,
            vehicle_revision,
            ..
        } = control
        {
            if !self.movement.physics_is_authorized() {
                return ControlDisposition::Handled;
            }
            let previous = self.physics.network_position();
            let Some(corrected) = movement::reconcile_vehicle_correction(
                self.movement,
                self.physics,
                &movement::vehicle::VehicleCorrection {
                    runtime_id: vehicle_runtime_id,
                    revision: vehicle_revision,
                    tick: correction.tick,
                    position: correction.position,
                    velocity: correction.delta,
                    rotation: [correction.pitch, correction.yaw],
                    angular_velocity: correction.vehicle_angular_velocity,
                    on_ground: correction.on_ground,
                },
                world,
            ) else {
                return ControlDisposition::Handled;
            };
            return match corrected {
                Ok((outcome, position)) => {
                    observe(ControlObservation::Correction {
                        outcome,
                        previous: previous.unwrap_or(position),
                        position,
                    });
                    ControlDisposition::Spatial(SpatialReset::Correction)
                }
                Err(fault) => {
                    warn!(
                        ?fault,
                        "local physics authority failed while applying a vehicle correction"
                    );
                    ControlDisposition::Handled
                }
            };
        }
        if let CommittedControlEvent::LocalActorMotion { event, .. } = control {
            // A server-driven impulse (knockback, explosion) must enter the
            // prediction timeline; without it the client keeps its pre-hit
            // trajectory and fights corrections after every hit. It needs no
            // spatial reconciliation and does not reset interpolation frames.
            observe(ControlObservation::Knockback {
                motion: event.motion,
            });
            if self.movement.physics_is_authorized() {
                movement::note_motion(event.tick, event.motion);
                self.physics.queue_server_motion(event.motion, event.tick);
            }
            return ControlDisposition::Handled;
        }
        if let CommittedControlEvent::MovePlayer {
            movement,
            riding_actor_resolved,
            resolved,
            ..
        } = control
            && let Some(disposition) = self.apply_in_place_move_player(
                &movement,
                riding_actor_resolved,
                resolved.position,
                world,
            )
        {
            if matches!(disposition, ControlDisposition::Spatial(_)) {
                observe(ControlObservation::BeforeSpatial(control));
                self.physics
                    .apply_server_actor_position(resolved.position, Some(movement.on_ground));
            }
            return disposition;
        }
        if let CommittedControlEvent::LocalActorMove {
            movement, resolved, ..
        } = control
            && self.ease_actor_move(&movement, resolved.position, world)
        {
            return ControlDisposition::Aim;
        }
        observe(ControlObservation::BeforeSpatial(control));
        let reset = match &control {
            CommittedControlEvent::PlayerMovementCorrection {
                correction,
                resolved,
                ..
            } => {
                if self.movement.physics_is_authorized() {
                    let previous = self.physics.network_position().unwrap_or(resolved.position);
                    // The rewind waits for the next tick, so it takes the rest of the batch
                    // with it. A confirming correction changes nothing.
                    match movement::record_prediction_correction(
                        self.movement,
                        self.physics,
                        movement::PhysicsAnchor {
                            network_position: resolved.position,
                            tick: correction.tick,
                            on_ground: correction.on_ground,
                            velocity: Some(correction.delta),
                        },
                    ) {
                        Ok(true) => {
                            let newest = self.movement.completed_tick();
                            observe(ControlObservation::Correction {
                                outcome: PhysicsCorrectionOutcome::Replayed {
                                    corrected_tick: correction.tick,
                                    replayed_ticks: newest.saturating_sub(correction.tick) as usize,
                                },
                                previous,
                                position: resolved.position,
                            });
                        }
                        Ok(false) => {}
                        Err(fault) => warn!(
                            ?fault,
                            correction_tick = correction.tick,
                            "local physics authority failed while applying a server correction"
                        ),
                    }
                } else {
                    self.movement
                        .snap_non_authoritative_anchor(correction.tick, resolved.position);
                    self.physics.reanchor_network_position_before_advance(
                        resolved.position,
                        correction.tick,
                        correction.on_ground,
                    );
                }
                SpatialReset::Correction
            }
            CommittedControlEvent::MovePlayer {
                movement: correction,
                riding_actor_resolved,
                resolved,
                ..
            } => {
                let tick = if self.dimension_transfer_active {
                    self.movement.completed_tick()
                } else {
                    correction.source_tick
                };
                if self.movement.physics_is_authorized() {
                    let previous = self.physics.network_position().unwrap_or(resolved.position);
                    // An unmarked Normal move that cannot ease is classified like a correction
                    // (Cinnabar policy). HandledTeleport arms on the teleport path only.
                    let outcome = if correction.teleported {
                        self.movement
                            .note_server_teleport(ServerTeleportKind::MovePlayer);
                        movement::note_correction(
                            movement::CorrectionKind::Teleport,
                            tick,
                            resolved.position,
                            correction.on_ground,
                            self.physics.sample_at(tick),
                        );
                        movement::reconcile_move_player_teleport(
                            self.movement,
                            self.physics,
                            resolved.position,
                            tick,
                            correction.on_ground,
                            world,
                        )
                        .ok()
                        .inspect(|_| {
                            let view = [correction.yaw, correction.pitch];
                            if view.into_iter().all(f32::is_finite) {
                                self.physics.note_teleport_view(view, tick);
                            }
                        })
                    } else if correction.mode == protocol::MovePlayerMode::Reset
                        && !riding_actor_resolved
                    {
                        self.movement.note_unmarked_local_move_player();
                        movement::reconcile_move_player_reset(
                            self.movement,
                            self.physics,
                            resolved.position,
                            tick,
                            correction.on_ground,
                            world,
                        )
                        .ok()
                    } else {
                        self.movement.note_unmarked_local_move_player();
                        if self.physics.supersede_server_ground(tick) {
                            reconcile_candidate_physics_correction(
                                self.movement,
                                self.physics,
                                resolved.position,
                                tick,
                                correction.on_ground,
                                PhysicsCorrectionMode::ReplayIfRetained,
                                world,
                            )
                            .ok()
                        } else {
                            reconcile_committed_correction(
                                self.movement,
                                self.physics,
                                resolved.position,
                                tick,
                                correction.on_ground,
                                None,
                                world,
                            )
                            .ok()
                            .flatten()
                        }
                    };
                    if let Some(outcome) = outcome {
                        observe(ControlObservation::Correction {
                            outcome,
                            previous,
                            position: resolved.position,
                        });
                    }
                } else {
                    self.movement
                        .snap_non_authoritative_anchor(tick, resolved.position);
                    self.physics.reanchor_network_position_before_advance(
                        resolved.position,
                        tick,
                        correction.on_ground,
                    );
                }
                SpatialReset::Correction
            }
            CommittedControlEvent::LocalActorMove {
                movement: correction,
                resolved,
                ..
            } => {
                self.movement.move_tick_end(resolved.position);
                self.physics
                    .apply_server_actor_position(resolved.position, correction.on_ground);
                SpatialReset::Correction
            }
            CommittedControlEvent::ChangeDimension {
                resolved, change, ..
            } => {
                let tick = self.movement.completed_tick();
                // Not a server teleport for HandledTeleport acknowledgement:
                // drop any armed assertion instead of leaking it across the
                // boundary.
                self.movement.clear_pending_teleport_ack();
                // The player crosses with the flags that arrived before the change, while item
                // use and boats stay behind.
                self.physics.carry_server_flag_writes();
                self.physics.end_vehicle_prediction();
                // One batch can pass through several dimensions, each with its own speed updates.
                self.speed
                    .replace_dimension(self.session_generation, change.dimension);
                // The player is the same actor, which nothing moves until the client is loaded.
                let on_ground = self.physics.state().is_some_and(|state| state.on_ground);
                observe(ControlObservation::Dimension);
                if self.movement.physics_is_authorized() {
                    let previous = self.physics.network_position().unwrap_or(resolved.position);
                    if let Ok(outcome) = reconcile_candidate_physics_correction(
                        self.movement,
                        self.physics,
                        resolved.position,
                        tick,
                        on_ground,
                        PhysicsCorrectionMode::Snap,
                        world,
                    ) {
                        observe(ControlObservation::Correction {
                            outcome,
                            previous,
                            position: resolved.position,
                        });
                    }
                } else {
                    self.movement
                        .snap_non_authoritative_anchor(tick, resolved.position);
                    self.physics.reanchor_network_position_before_advance(
                        resolved.position,
                        tick,
                        on_ground,
                    );
                }
                SpatialReset::Dimension
            }
            CommittedControlEvent::Respawn {
                respawn, resolved, ..
            } => {
                if !respawn.ready_to_spawn() {
                    return ControlDisposition::Handled;
                }
                self.movement.discard_respawn_actions(self.physics);
                let tick = self.movement.completed_tick();
                if self.movement.physics_is_authorized() {
                    // Opt-in HandledTeleport acknowledgement: a committed
                    // respawn is a server-driven anchor, marked on admission
                    // under authority like the other qualifying sites (see
                    // the movement `teleport_ack` module).
                    self.movement
                        .note_server_teleport(ServerTeleportKind::Respawn);
                    let previous = self.physics.network_position().unwrap_or(resolved.position);
                    let movement = &mut *self.movement;
                    if let Ok(outcome) = self.physics.respawn_keeping_sprint_origin(|physics| {
                        reconcile_candidate_physics_correction(
                            movement,
                            physics,
                            resolved.position,
                            tick,
                            false,
                            PhysicsCorrectionMode::Snap,
                            world,
                        )
                    }) {
                        observe(ControlObservation::Correction {
                            outcome,
                            previous,
                            position: resolved.position,
                        });
                    }
                } else {
                    self.movement
                        .snap_non_authoritative_anchor(tick, resolved.position);
                    self.physics.reanchor_network_position_before_advance(
                        resolved.position,
                        tick,
                        false,
                    );
                }
                SpatialReset::Correction
            }
            CommittedControlEvent::SetTime { .. }
            | CommittedControlEvent::ClientInputLocks { .. }
            | CommittedControlEvent::DimensionChangeAck { .. }
            | CommittedControlEvent::WorldClocks { .. }
            | CommittedControlEvent::WeatherCycle { .. }
            | CommittedControlEvent::DaylightCycle { .. }
            | CommittedControlEvent::Weather { .. }
            | CommittedControlEvent::LocalMovementEffect { .. }
            | CommittedControlEvent::LocalMovementSpeed { .. }
            | CommittedControlEvent::LocalMovementFlags { .. }
            | CommittedControlEvent::LocalGameMode { .. }
            | CommittedControlEvent::NetworkStackLatency { .. }
            | CommittedControlEvent::TransactionRequest { .. }
            | CommittedControlEvent::LocalActorMotion { .. }
            | CommittedControlEvent::VehicleMovementCorrection { .. }
            | CommittedControlEvent::LocalMovementBoost { .. }
            | CommittedControlEvent::LocalDeath { .. }
            | CommittedControlEvent::LocalHurt { .. }
            | CommittedControlEvent::PlayerListChanged { .. } => {
                unreachable!(
                    "environment-only and impulse controls return before spatial reconciliation"
                )
            }
        };
        self.movement.enforce_local_physics_authority(self.physics);
        ControlDisposition::Spatial(reset)
    }

    /// Eases toward a marked actor move, returning `false` for one that must be placed: a
    /// teleport of at least half a block, or a target in unloaded terrain.
    fn ease_actor_move(
        &mut self,
        movement: &protocol::ActorMoveEvent,
        position: [f32; 3],
        world: &impl CollisionWorld,
    ) -> bool {
        const PLACED_TELEPORT_DISTANCE_SQUARED: f32 = 0.25;
        if !self.movement.physics_is_authorized() || !self.physics.is_active() {
            return false;
        }
        let Some(current) = self.physics.network_position() else {
            return false;
        };
        if movement.teleported {
            let [x, y, z]: [f32; 3] = std::array::from_fn(|axis| position[axis] - current[axis]);
            if z * z + (x * x + y * y) >= PLACED_TELEPORT_DISTANCE_SQUARED {
                return false;
            }
        }
        let on_ground = movement
            .on_ground
            .unwrap_or_else(|| self.physics.state().is_some_and(|state| state.on_ground));
        self.physics
            .start_server_movement_lerp(position, on_ground, movement.interpolation, world)
    }

    /// Keeps the position on rotation-only moves, eases resident Normal targets and places
    /// unloaded targets without replacing an ease.
    fn apply_in_place_move_player(
        &mut self,
        movement: &protocol::MovePlayerEvent,
        riding_actor_resolved: bool,
        position: [f32; 3],
        world: &impl CollisionWorld,
    ) -> Option<ControlDisposition> {
        if movement.mode.is_rotation_only() {
            self.movement.note_unmarked_local_move_player();
            if !riding_actor_resolved && self.movement.physics_is_authorized() {
                self.physics.adopt_server_move_offset(position);
                self.physics.apply_server_ground(movement.on_ground);
            }
            return Some(ControlDisposition::Aim);
        }
        if movement.teleported
            || movement.mode != protocol::MovePlayerMode::Normal
            || riding_actor_resolved
            || !self.movement.physics_is_authorized()
            || !self.physics.is_active()
            || !position.into_iter().all(f32::is_finite)
        {
            return None;
        }
        self.movement.note_unmarked_local_move_player();
        self.physics.adopt_server_move_offset(position);
        if self.physics.start_server_movement_lerp(
            position,
            movement.on_ground,
            protocol::ActorInterpolation::default(),
            world,
        ) {
            Some(ControlDisposition::Aim)
        } else {
            Some(ControlDisposition::Spatial(SpatialReset::Correction))
        }
    }
}

#[cfg(test)]
mod tests;
