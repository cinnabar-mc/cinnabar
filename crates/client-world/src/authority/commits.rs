use super::*;
use protocol_ids::Attribute;

impl WorldAuthority {
    /// Applies a non-terrain event at its current ordered commit position.
    // Keep a routing failure intact without adding an allocation to every commit.
    #[allow(clippy::result_large_err)]
    pub fn apply_ordered_event(
        &mut self,
        event: WorldEvent,
        sequence: Option<u64>,
    ) -> Result<(), WorldEvent> {
        match event {
            WorldEvent::PlayerMovementCorrection(correction) => {
                let sequence =
                    sequence.expect("sequenced movement corrections commit through submit");
                // A vehicle correction names the predicted vehicle's position, so it stays out
                // of the player's position resolution, retention and correction-tick guard.
                if correction.subject.is_vehicle() {
                    self.commit_vehicle_correction(sequence, correction);
                    return Ok(());
                }
                if !correction.subject.is_player() {
                    return Ok(());
                }
                if !self.accept_movement_correction_tick(correction.tick) {
                    return Ok(());
                }
                // A correction names a past tick; retention waits for physics to reconcile it.
                let resolved = self.resolve_position(sequence, correction.position);
                self.push_committed_control(CommittedControlEvent::PlayerMovementCorrection {
                    sequence,
                    correction,
                    resolved,
                });
            }
            WorldEvent::DimensionHeights(heights) => self.apply_dimension_heights(&heights),
            WorldEvent::DimensionChangeAck { .. } => {
                self.push_committed_control(CommittedControlEvent::DimensionChangeAck {
                    sequence: sequence.expect("dimension acknowledgement commits through submit"),
                    dimension_epoch: self.form_dimension_epoch,
                });
            }
            WorldEvent::NetworkStackLatency(creation_time) => {
                let sequence = sequence.expect("latency probes commit through submit");
                self.push_committed_control(CommittedControlEvent::NetworkStackLatency {
                    sequence,
                    creation_time,
                });
            }
            // Vanilla drops a transaction whose actor does not exist. The local player does from
            // the start, before its first pose publishes it.
            WorldEvent::TransactionRequest(request) => {
                if !matches!(request, protocol::TransactionRequestEvent::Actor { actor_runtime_id, .. }
                    if actor_runtime_id != self.local.local_player_runtime_id
                        && self.actors.get(actor_runtime_id).is_none())
                {
                    self.push_committed_control(CommittedControlEvent::TransactionRequest {
                        sequence: sequence.expect("transaction requests commit through submit"),
                        request,
                    });
                }
            }
            WorldEvent::ActorMotion(motion) => {
                let sequence = sequence.expect("sequenced actor motion commits through submit");
                if motion.actor_runtime_id != self.local.local_player_runtime_id {
                    self.actors.apply_motion(sequence, motion);
                    return Ok(());
                }
                self.actors.note_local_knockback(sequence, motion.motion);
                self.push_committed_control(CommittedControlEvent::LocalActorMotion {
                    sequence,
                    event: motion,
                });
            }
            WorldEvent::MovementEffect(event) => {
                let sequence = sequence.expect("sequenced movement effects commit through submit");
                if event.actor_runtime_id == self.local.local_player_runtime_id {
                    self.push_committed_control(CommittedControlEvent::LocalMovementBoost {
                        sequence,
                        event,
                    });
                }
            }
            WorldEvent::WorldSpawn(update) => self.world_spawn = update.position,
            WorldEvent::ServerFog(identifiers) => self.server.server_fog = identifiers,
            WorldEvent::ServerPolicy(mut policy) => {
                // Snapshots arrive in order, but servers behind one proxy each number their
                // own, so count them here: comparing theirs could keep a lifted denial.
                policy.revision = self.server.server_policy.revision + 1;
                self.server
                    .disabled_mods
                    .extend(policy.disabled_mods.iter().cloned());
                self.server.server_policy = policy;
            }
            WorldEvent::SetTime(update) => {
                let sequence = sequence.expect("sequenced SetTime commits through submit");
                self.push_committed_control(CommittedControlEvent::SetTime { sequence, update });
            }
            WorldEvent::WorldClocks(updates) => {
                let sequence = sequence.expect("sequenced world clocks commit through submit");
                if !updates.is_empty() {
                    self.push_control(QueuedControl::Clocks {
                        sequence,
                        updates: updates.into(),
                    });
                }
            }
            WorldEvent::GameRules(rules) => {
                let sequence = sequence.expect("sequenced game rules commit through submit");
                if let Some(update) = rules.daylight_cycle {
                    self.push_committed_control(CommittedControlEvent::DaylightCycle {
                        sequence,
                        update,
                    });
                }
                if let Some(enabled) = rules.weather_cycle {
                    self.push_committed_control(CommittedControlEvent::WeatherCycle {
                        sequence,
                        enabled,
                    });
                }
                if !rules.hud.is_empty() || !rules.death.is_empty() {
                    self.push_committed_ui(CommittedUiEvent::Ui {
                        sequence,
                        event: UiEvent::GameRules {
                            hud: rules.hud,
                            death: rules.death,
                        },
                    });
                }
            }
            WorldEvent::Weather(update) => {
                let sequence = sequence.expect("sequenced weather commits through submit");
                self.push_committed_control(CommittedControlEvent::Weather { sequence, update });
            }
            WorldEvent::Audio(event) => {
                let sequence = sequence.expect("sequenced audio events commit through submit");
                let committed = CommittedAudioEvent {
                    sequence,
                    dimension: self.current_dimension,
                    dimension_epoch: self.form_dimension_epoch,
                    client_generated: false,
                    actor_synchronization: None,
                    event,
                };
                if matches!(&committed.event, AudioEvent::Level(level) if level.fire_at_position.is_some())
                {
                    self.actors.queue_synchronized_audio(committed);
                } else {
                    self.push_committed_audio(committed);
                }
            }
            WorldEvent::PrimitiveShapes(event) => {
                assert!(self.committed.committed_primitive_shapes.len() < WORLD_EVENT_CAPACITY);
                self.committed.committed_primitive_shapes.push_back(event);
            }
            WorldEvent::ItemCooldown(event) => {
                assert!(self.committed.committed_item_cooldowns.len() < WORLD_EVENT_CAPACITY);
                let sequence = sequence.expect("item cooldowns commit through submit");
                self.committed
                    .committed_item_cooldowns
                    .push_back((sequence, event));
            }
            WorldEvent::Camera(protocol::CameraEvent::InputLocks(locks)) => {
                let sequence = sequence.expect("input locks commit through submit");
                self.push_committed_control(CommittedControlEvent::ClientInputLocks {
                    sequence,
                    locks,
                });
            }
            WorldEvent::Camera(event) => {
                let sequence = sequence.expect("sequenced camera events commit through submit");
                self.push_committed_camera(CommittedCameraEvent { sequence, event });
            }
            WorldEvent::Actor(mut event) => {
                let sequence = sequence.expect("sequenced actor events commit through submit");
                if let ActorEvent::Move(movement) = &mut event {
                    self.commit_local_actor_move(sequence, *movement);
                    self.resolve_actor_teleport(movement);
                }
                let (local_health_attributes, local_spawn) = match &event {
                    ActorEvent::Attributes(update)
                        if update.runtime_id == self.local.local_player_runtime_id
                            && update.dimension == self.current_dimension =>
                    {
                        (Some(Arc::clone(&update.attributes)), false)
                    }
                    ActorEvent::Spawn(spawn)
                    | ActorEvent::PlayerSpawn { spawn, .. }
                    | ActorEvent::PaintingSpawn { spawn, .. }
                        if spawn.runtime_id == self.local.local_player_runtime_id
                            && spawn.dimension == self.current_dimension =>
                    {
                        (Some(Arc::clone(&spawn.attributes)), true)
                    }
                    _ => (None, false),
                };
                let local_death_status = matches!(&event, ActorEvent::Status(status)
                    if status.runtime_id == self.local.local_player_runtime_id
                        && status.kind == protocol::ActorStatusKind::Death);
                let local_spawn_alive = matches!(&event, ActorEvent::Status(status)
                    if status.runtime_id == self.local.local_player_runtime_id
                        && status.kind == protocol::ActorStatusKind::SpawnAlive);
                let player_list_changed =
                    matches!(&event, ActorEvent::PlayerList(_) | ActorEvent::Skin { .. });
                let local_removal = matches!(&event, ActorEvent::Remove(remove)
                    if remove.unique_id == self.local.local_player_unique_id && remove.dimension == self.current_dimension);
                let previous_mount = self
                    .actors
                    .linked_unique_id(self.local.local_player_unique_id);
                let local_attributes = if let ActorEvent::Attributes(update) = &event
                    && update.runtime_id == self.local.local_player_runtime_id
                    && update.dimension == self.current_dimension
                {
                    self.push_committed_ui(CommittedUiEvent::LocalAttributes {
                        sequence,
                        server_tick: update.tick,
                        attributes: Arc::clone(&update.attributes),
                    });
                    Some((update.tick, Arc::clone(&update.attributes)))
                } else {
                    None
                };
                let mut local_metadata = None;
                if let ActorEvent::Metadata(update) = &event
                    && update.runtime_id == self.local.local_player_runtime_id
                    && update.dimension == self.current_dimension
                {
                    self.push_committed_ui(CommittedUiEvent::LocalMetadata {
                        sequence,
                        server_tick: update.tick,
                        metadata: Arc::clone(&update.metadata),
                    });
                    self.local.server_offer.observe(&update.metadata);
                    local_metadata = Some((update.tick, Arc::clone(&update.metadata)));
                }
                let local_hurt = matches!(
                    &event,
                    ActorEvent::Status(status)
                        if matches!(
                            status.kind,
                            protocol::ActorStatusKind::Hurt
                                | protocol::ActorStatusKind::HurtWithoutDamage
                        ) && status.runtime_id == self.local.local_player_runtime_id
                );
                let pickup_position = if let ActorEvent::TakeItem(take) = &event {
                    self.actors.pickup_sound_position(take.item_runtime_id)
                } else {
                    None
                };
                if matches!(&event, ActorEvent::Status(status)
                    if status.runtime_id == self.local.local_player_runtime_id
                        && status.kind == protocol::ActorStatusKind::TotemActivate)
                {
                    self.push_committed_ui(CommittedUiEvent::LocalTotemActivation { sequence });
                }
                let combat = match &event {
                    ActorEvent::Status(status)
                        if status.kind == protocol::ActorStatusKind::Hurt =>
                    {
                        Some((status.runtime_id, super::ActorCombatKind::Hurt))
                    }
                    ActorEvent::Status(status)
                        if status.kind == protocol::ActorStatusKind::Death =>
                    {
                        Some((status.runtime_id, super::ActorCombatKind::Death))
                    }
                    ActorEvent::Status(status)
                        if status.kind == protocol::ActorStatusKind::TotemActivate =>
                    {
                        Some((status.runtime_id, super::ActorCombatKind::Totem))
                    }
                    _ => None,
                };
                // A death notice, or attributes that leave the actor dead, end its current life.
                let death = match &event {
                    ActorEvent::Status(status)
                        if status.kind == protocol::ActorStatusKind::Death =>
                    {
                        Some(status.runtime_id)
                    }
                    ActorEvent::Attributes(update) => Some(update.runtime_id),
                    _ => None,
                };
                if let ActorEvent::PlayerList(update) = &event {
                    self.publish_unlisted_player_locations(sequence, update);
                }
                let target_resident = self.player_move_target_resident(&event);
                let result = self.actors.apply_with_player_move_terrain(
                    self.actor_session_id,
                    sequence,
                    event,
                    target_resident,
                );
                if result == crate::actor_store::ActorApplyResult::Updated
                    && let Some(runtime_id) = death
                    && self
                        .actors
                        .get(runtime_id)
                        .is_some_and(|actor| actor.status.dead)
                {
                    self.actors.note_death(runtime_id, sequence);
                }
                if local_removal
                    && matches!(
                        result,
                        crate::actor_store::ActorApplyResult::Removed
                            | crate::actor_store::ActorApplyResult::MissingActor
                    )
                {
                    self.actors.replace_local_actor_lifetime(sequence);
                }
                self.publish_local_actor_replacement(sequence);

                let data_admitted = matches!(
                    result,
                    crate::actor_store::ActorApplyResult::Updated
                        | crate::actor_store::ActorApplyResult::MissingActor
                        | crate::actor_store::ActorApplyResult::CapacityRejected
                );
                if data_admitted && let Some((tick, attributes)) = local_attributes {
                    self.publish_local_attribute_update(sequence, tick, &attributes);
                }
                if data_admitted && let Some((tick, metadata)) = local_metadata {
                    let actor = self
                        .actors
                        .actor_authority(self.local.local_player_runtime_id);
                    let flags = actor.and_then(|actor| {
                        crate::MovementFlagUpdate::from_admitted_metadata(&metadata, actor)
                    });
                    let dimensions =
                        actor
                            .map(|actor| actor.explicit_dimensions)
                            .filter(|dimensions| {
                                [dimensions.width, dimensions.height]
                                    .into_iter()
                                    .flatten()
                                    .any(|write| write.sequence == sequence)
                            });
                    if flags.is_some() || dimensions.is_some() {
                        self.push_committed_control(CommittedControlEvent::LocalMovementFlags {
                            sequence,
                            tick,
                            flags: flags.unwrap_or_default(),
                            replacement: false,
                            dimensions,
                        });
                    }
                }
                if result == crate::actor_store::ActorApplyResult::Updated
                    && let Some((runtime_id, kind)) = combat
                {
                    self.record_combat_evidence(sequence, runtime_id, kind);
                }

                if result == crate::actor_store::ActorApplyResult::Updated
                    && let Some(position) = pickup_position
                {
                    self.push_committed_audio(CommittedAudioEvent {
                        sequence,
                        dimension: self.current_dimension,
                        dimension_epoch: self.form_dimension_epoch,
                        client_generated: false,
                        actor_synchronization: None,
                        event: AudioEvent::Level(protocol::LevelAudioEvent {
                            sound_event: "pop".into(),
                            position,
                            data: -1,
                            actor_identifier: "".into(),
                            is_baby: false,
                            is_global: false,
                            actor_unique_id: -1,
                            fire_at_position: None,
                        }),
                    });
                }
                let mut mount_ui_committed = false;
                let life_accepted = if local_spawn {
                    matches!(
                        result,
                        crate::actor_store::ActorApplyResult::Inserted
                            | crate::actor_store::ActorApplyResult::Replaced
                    ) || (result == crate::actor_store::ActorApplyResult::CapacityRejected
                        && self
                            .actors
                            .get(self.local.local_player_runtime_id)
                            .is_some_and(|actor| actor.spawn_revision == sequence))
                } else {
                    matches!(
                        result,
                        crate::actor_store::ActorApplyResult::Updated
                            | crate::actor_store::ActorApplyResult::MissingActor
                            | crate::actor_store::ActorApplyResult::CapacityRejected
                    )
                };
                if life_accepted {
                    if let Some(attributes) = local_health_attributes {
                        if local_spawn {
                            mount_ui_committed = self.publish_spawn_health(sequence, &attributes);
                        }
                        self.publish_local_life(
                            sequence,
                            attributes
                                .iter()
                                .filter(|attribute| {
                                    attribute.name.as_ref() == Attribute::Health.wire_name()
                                })
                                .filter_map(|attribute| {
                                    crate::LocalPlayerStat::from_attribute(attribute)
                                        .map(|_| attribute.current <= 0.0)
                                }),
                        );
                    } else if local_spawn_alive {
                        let health = self
                            .actors
                            .get(self.local.local_player_runtime_id)
                            .and_then(|actor| actor.attributes.get(Attribute::Health.wire_name()))
                            .filter(|attribute| {
                                attribute.current > 0.0
                                    && crate::LocalPlayerStat::from_attribute(attribute).is_some()
                            })
                            .cloned();
                        if let Some(health) = health {
                            self.publish_local_life(sequence, [false]);
                            mount_ui_committed = self.publish_spawn_health(sequence, &[health]);
                        }
                    } else if local_death_status {
                        self.publish_local_life(sequence, [true]);
                        self.push_committed_ui(CommittedUiEvent::Ui {
                            sequence,
                            event: UiEvent::Hud(protocol::HudEvent::Health { health: 0 }),
                        });
                    }
                }
                if local_hurt {
                    self.push_committed_control(CommittedControlEvent::LocalHurt {
                        sequence,
                        source_direction: self.actors.hurt_source_direction(sequence),
                    });
                }
                if player_list_changed {
                    self.push_committed_control(CommittedControlEvent::PlayerListChanged {
                        sequence,
                    });
                }
                if !mount_ui_committed {
                    self.publish_local_mount_change(sequence, previous_mount);
                }
            }
            WorldEvent::ActorEffect(event) => {
                let sequence = sequence.expect("sequenced effect events commit through submit");
                if event.actor_runtime_id == self.local.local_player_runtime_id
                    && event.dimension == self.current_dimension
                {
                    self.push_committed_control(CommittedControlEvent::LocalMovementEffect {
                        sequence,
                        event,
                    });
                    self.push_committed_ui(CommittedUiEvent::LocalEffect { sequence, event });
                }
                self.actors.apply_effect(&event);
            }
            WorldEvent::Abilities(event) => {
                let sequence = sequence.expect("sequenced abilities commit through submit");
                if event.actor_unique_id == self.local.local_player_unique_id {
                    self.push_committed_ui(CommittedUiEvent::LocalAbilities {
                        sequence,
                        stream_identity: self.biomes.biome_tint_stream_id,
                        event,
                    });
                }
            }
            // The local player's armor is its armor container (window 120);
            // vanilla ignores MobArmorEquipment addressed to itself.
            WorldEvent::ArmorEquipment(event)
                if event.actor_runtime_id != self.local.local_player_runtime_id =>
            {
                let sequence = sequence.expect("sequenced armor events commit through submit");
                let _ = self
                    .actors
                    .apply_armor(self.actor_session_id, sequence, &event);
            }
            WorldEvent::ArmorEquipment(_) => {}
            WorldEvent::ActorPropertySync(event) => {
                let _ = self.actors.apply_property_sync(&event);
            }
            WorldEvent::ActorLink(event) => {
                let sequence = sequence.expect("sequenced link events commit through submit");
                let previous_mount = self
                    .actors
                    .linked_unique_id(self.local.local_player_unique_id);
                let _ = self
                    .actors
                    .apply_link(self.actor_session_id, sequence, event);
                self.publish_local_mount_change(sequence, previous_mount);
            }
            WorldEvent::Experience(event) => {
                let sequence = sequence.expect("extension events commit through submit");
                self.push_committed_ui(CommittedUiEvent::Experience {
                    sequence,
                    dimension_epoch: self.form_dimension_epoch,
                    event,
                });
            }
            WorldEvent::Ui(event) => {
                let sequence = sequence.expect("sequenced UI events commit through submit");
                // A game-mode update changes the UI only when its unique ID matches
                // the local player.
                let event = match event {
                    UiEvent::Hud(protocol::HudEvent::PlayerStatus(
                        protocol::PlayerStatus::PlayerSpawn,
                    )) => {
                        self.actors
                            .mark_local_player_spawned(self.local.local_player_runtime_id);
                        UiEvent::Hud(protocol::HudEvent::PlayerStatus(
                            protocol::PlayerStatus::PlayerSpawn,
                        ))
                    }
                    UiEvent::Hud(protocol::HudEvent::Health { health }) => {
                        self.actors
                            .set_local_health(self.local.local_player_runtime_id, health);
                        if let Ok(health) = u16::try_from(health) {
                            self.publish_local_life(sequence, [health == 0]);
                        }
                        if health <= 0 {
                            self.actors
                                .note_death(self.local.local_player_runtime_id, sequence);
                        }
                        UiEvent::Hud(protocol::HudEvent::Health { health })
                    }
                    UiEvent::ShowCredits(event)
                        if event.runtime_id != self.local.local_player_runtime_id =>
                    {
                        return Ok(());
                    }
                    UiEvent::PlayerGameMode {
                        actor_unique_id,
                        event,
                        ..
                    } => {
                        self.actors
                            .apply_player_game_mode(actor_unique_id, event.update);
                        if actor_unique_id != self.local.local_player_unique_id {
                            return Ok(());
                        }
                        self.push_local_game_mode(sequence, event.update);
                        UiEvent::GameMode(event)
                    }
                    UiEvent::GameMode(event) => {
                        self.push_local_game_mode(sequence, event.update);
                        UiEvent::GameMode(event)
                    }
                    UiEvent::DefaultGameMode(event) => {
                        self.actors.apply_world_game_mode(event.update);
                        // A player following the default takes its new mode.
                        if self.local.local_mode_follows_default
                            && let protocol::GameModeUpdate::Explicit(mode) = event.update
                        {
                            self.push_committed_control(CommittedControlEvent::LocalGameMode {
                                sequence,
                                spectator: mode == protocol::PlayerGameMode::Spectator,
                            });
                        }
                        UiEvent::DefaultGameMode(event)
                    }
                    event => event,
                };
                let committed = match event {
                    UiEvent::Form(event) => CommittedUiEvent::Form {
                        sequence,
                        dimension_epoch: self.form_dimension_epoch,
                        event,
                    },
                    event => CommittedUiEvent::Ui { sequence, event },
                };
                self.push_committed_ui(committed);
            }
            WorldEvent::Equipment(event) => {
                let sequence = sequence.expect("sequenced equipment commits through submit");
                let _ = self
                    .actors
                    .apply_equipment(self.actor_session_id, sequence, event);
            }
            WorldEvent::Inventory(_) => {
                // Inventory normalization lands in Task 10. Task 11's app-owned
                // authoritative store consumes this event, so WorldStream
                // deliberately owns no duplicate inventory state.
            }
            WorldEvent::ItemActor(event) => {
                let sequence = sequence.expect("sequenced item/actor events commit through submit");
                if let protocol::ItemActorEvent::Action(action) = &event
                    && matches!(
                        action.kind,
                        protocol::ActorActionKind::CriticalHit
                            | protocol::ActorActionKind::MagicCriticalHit
                    )
                {
                    let magic = matches!(action.kind, protocol::ActorActionKind::MagicCriticalHit);
                    for &actor_runtime_id in action.actor_runtime_ids.iter() {
                        self.push_committed_particle(CommittedParticleEvent {
                            sequence,
                            dimension: self.current_dimension,
                            actor_origin: None,
                            event: protocol::ParticleEvent::ActorCritical {
                                actor_runtime_id,
                                magic,
                                particle_count: action.data,
                            },
                        });
                    }
                }
                let _ = self
                    .actors
                    .apply_item_actor(self.actor_session_id, sequence, event);
            }
            event => return Err(event),
        }
        Ok(())
    }
    /// Resolves and queues a server move of the local player. A teleport that names no known
    /// vehicle takes the player off its mount at once, ahead of the server's unlink.
    pub fn commit_local_player_move(
        &mut self,
        sequence: u64,
        movement: MovePlayerEvent,
        source_cohort: Option<ViewCohort>,
    ) -> ResolvedServerPosition {
        let riding_actor_resolved =
            movement.riding_runtime_id != 0 && self.actor(movement.riding_runtime_id).is_some();
        if movement.mode.is_teleport() && !riding_actor_resolved {
            self.leave_local_mount();
        }
        let resolved = if movement.mode.is_rotation_only() {
            self.resolved_server_position()
        } else {
            self.resolve_position(sequence, movement.position)
        };
        self.push_committed_control(CommittedControlEvent::MovePlayer {
            sequence,
            movement,
            riding_actor_resolved,
            resolved,
            source_cohort,
        });
        resolved
    }
    /// Orders a local game-mode update with the controls it may supersede.
    /// Only the native spectator mode, explicit or through the world default,
    /// counts; legacy viewer modes are not spectators.
    fn push_local_game_mode(&mut self, sequence: u64, update: protocol::GameModeUpdate) {
        match update {
            protocol::GameModeUpdate::WorldDefault => self.local.local_mode_follows_default = true,
            protocol::GameModeUpdate::Explicit(_) | protocol::GameModeUpdate::LegacyViewer => {
                self.local.local_mode_follows_default = false;
            }
            protocol::GameModeUpdate::Unknown(_) => {}
        }
        let spectator = match update {
            protocol::GameModeUpdate::Explicit(mode) => mode == protocol::PlayerGameMode::Spectator,
            protocol::GameModeUpdate::WorldDefault => {
                self.actors.world_default_game_mode() == Some(protocol::PlayerGameMode::Spectator)
            }
            protocol::GameModeUpdate::LegacyViewer | protocol::GameModeUpdate::Unknown(_) => false,
        };
        self.push_committed_control(CommittedControlEvent::LocalGameMode {
            sequence,
            spectator,
        });
    }

    /// Retains a committed control within its admission-backed queue bound.
    pub fn push_committed_control(&mut self, event: CommittedControlEvent) {
        self.push_control(QueuedControl::Single(event));
    }

    /// Each entry holds one control or one complete clock packet.
    fn push_control(&mut self, event: QueuedControl) {
        assert!(
            self.committed.committed_controls.len() < COMMITTED_CONTROL_CAPACITY,
            "control admission invariant exceeded bounded commit-delta capacity"
        );
        self.committed.committed_controls.push_back(event);
    }
    /// Retains a committed UI event within its admission-backed queue bound.
    pub fn push_committed_ui(&mut self, event: CommittedUiEvent) {
        assert!(
            self.committed.committed_ui.len() < COMMITTED_UI_CAPACITY,
            "UI admission invariant exceeded bounded commit-delta capacity"
        );
        self.committed.committed_ui.push_back(event);
    }
    /// Retains committed audio within its admission-backed queue bound.
    pub fn push_committed_audio(&mut self, event: CommittedAudioEvent) {
        assert!(
            self.committed.committed_audio.len() < COMMITTED_AUDIO_CAPACITY,
            "audio admission invariant exceeded bounded commit-delta capacity"
        );
        self.committed.committed_audio.push_back(event);
    }
    /// Particle triggers are visual-only: under backpressure the oldest is dropped.
    pub fn push_committed_particle(&mut self, event: CommittedParticleEvent) {
        self.committed.committed_particles.push(event);
    }
    /// Retains a committed camera event within its admission-backed queue bound.
    pub fn push_committed_camera(&mut self, event: CommittedCameraEvent) {
        assert!(
            self.committed.committed_camera.len() < COMMITTED_CAMERA_CAPACITY,
            "camera admission invariant exceeded bounded commit-delta capacity"
        );
        self.committed.committed_camera.push_back(event);
    }

    /// Hides the locations of players `update` removes. Runs before the roster applies it, while
    /// their UUIDs still resolve, and uses the UI queue to stay ordered with received locations.
    /// An ID added earlier in the same update takes precedence over the roster's.
    fn publish_unlisted_player_locations(
        &mut self,
        sequence: u64,
        update: &protocol::PlayerListUpdateEvent,
    ) {
        let mut added = hashbrown::HashMap::new();
        let hidden: Vec<_> = update
            .entries
            .iter()
            .filter_map(|entry| match entry {
                protocol::PlayerListEntry::Add {
                    uuid, unique_id, ..
                } => {
                    added.insert(uuid, *unique_id);
                    None
                }
                protocol::PlayerListEntry::Remove { uuid } => added
                    .get(uuid)
                    .copied()
                    .or_else(|| self.actors.listed_unique_id(uuid)),
            })
            .map(|actor_unique_id| protocol::LocatorEvent::Player {
                actor_unique_id,
                position: None,
                dimension: self.current_dimension,
            })
            .collect();
        if !hidden.is_empty() {
            self.push_committed_ui(CommittedUiEvent::Ui {
                sequence,
                event: UiEvent::Locator(hidden),
            });
        }
    }

    /// Publishes a local mount change after the actor mutation that caused it.
    pub fn publish_local_mount_change(&mut self, sequence: u64, previous: Option<i64>) {
        let current = self
            .actors
            .linked_unique_id(self.local.local_player_unique_id);
        if current != previous {
            self.push_committed_ui(CommittedUiEvent::LocalMount {
                sequence,
                ridden_unique_id: current,
            });
        }
    }
}
