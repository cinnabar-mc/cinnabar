use super::*;
use protocol_ids::Attribute;
mod removal;
mod spawn;

mod equipment;
mod interpolation;
mod movement;

impl ActorStore {
    /// Allocates a nonzero render lifetime without changing authority arrival ordering.
    pub(super) fn allocate_render_revision(&mut self) -> NonZeroU64 {
        self.render_spawn_revision = self
            .render_spawn_revision
            .checked_add(1)
            .expect("actor render lifetime counter exhausted");
        NonZeroU64::new(self.render_spawn_revision).expect("render lifetimes start at one")
    }

    pub(crate) fn set_server_animation_compiler(
        &mut self,
        compiler: actor_animation::ServerAnimationCompiler,
    ) {
        self.animation.set_server_animation_compiler(compiler);
    }

    pub(crate) fn new(session_id: u64, dimension: i32) -> Self {
        Self::with_capacity(
            session_id,
            dimension,
            MAX_TRACKED_ACTORS,
            MAX_TRACKED_PLAYERS,
        )
    }
    pub(crate) fn with_capacity(
        session_id: u64,
        dimension: i32,
        max_actors: usize,
        max_players: usize,
    ) -> Self {
        Self::with_limits(
            session_id,
            dimension,
            max_actors,
            max_players,
            MAX_TRACKED_PLAYER_SKIN_BYTES,
        )
    }
    pub(super) fn with_limits(
        session_id: u64,
        dimension: i32,
        max_actors: usize,
        max_players: usize,
        max_player_skin_bytes: usize,
    ) -> Self {
        Self::with_limits_and_animation(
            session_id,
            dimension,
            max_actors,
            max_players,
            max_player_skin_bytes,
            actor_animation::ActorAnimationStore::diagnostic(),
            crate::item::ItemStateStore::diagnostic(),
        )
    }
    pub(crate) fn new_with_entity_assets(
        session_id: u64,
        dimension: i32,
        entity_assets: impl Into<actor_animation::ActorAnimationCatalog>,
    ) -> Self {
        let catalog = entity_assets.into();
        let entity_assets = std::sync::Arc::clone(catalog.assets());
        let mut store = Self::with_limits_and_animation(
            session_id,
            dimension,
            MAX_TRACKED_ACTORS,
            MAX_TRACKED_PLAYERS,
            MAX_TRACKED_PLAYER_SKIN_BYTES,
            actor_animation::ActorAnimationStore::with_assets(catalog),
            crate::item::ItemStateStore::with_assets(std::sync::Arc::clone(&entity_assets)),
        );
        store.facts.entity_assets = Some(entity_assets);
        store
    }
    /// Starts fresh actor state around the caller's prepared evaluator and item storage.
    pub(super) fn with_limits_and_animation(
        session_id: u64,
        dimension: i32,
        max_actors: usize,
        max_players: usize,
        max_player_skin_bytes: usize,
        animation: actor_animation::ActorAnimationStore,
        items: crate::item::ItemStateStore,
    ) -> Self {
        Self {
            session_id,
            dimension,
            latest_sequence: 0,
            max_actors,
            roster: PlayerRoster {
                max_players,
                max_player_skin_bytes,
                retained_player_skin_bytes: 0,
                players: HashMap::new(),
                unlisted_players: HashMap::new(),
                portraits: Default::default(),
                ready_appearances: Default::default(),
            },
            skips: IngestSkips {
                ignored_movement_components: 0,
                actor_identifier_skips: 0,
                painting_motive_fallbacks: 0,
                player_game_mode_skips: 0,
            },
            facts: ActorFacts {
                world_default_game_mode: None,
                entity_assets: None,
                custom_actor_facts: HashMap::new(),
                air_block_network_id: None,
                property_registry: Default::default(),
            },
            actors: Default::default(),
            hitbox_budget: Default::default(),
            effect_members: Default::default(),
            unique_to_runtime: HashMap::new(),
            riding: Riding {
                rider_to_ridden: HashMap::new(),
                vehicle_riders: HashMap::new(),
                tick_links: Default::default(),
                max_actor_links: max_actors.min(MAX_TRACKED_ACTOR_LINKS),
                local_vehicle: Default::default(),
                drawn_mount: Default::default(),
                seat_bindings: HashMap::new(),
                seat_bases: HashMap::new(),
                scratch: Default::default(),
            },
            animation,
            items,
            actions_this_tick: 0,
            remote_state_excluded_runtime_id: None,
            local_unique_id: None,
            local_uuid: None,
            vitals: LocalVitals {
                pending_local_health: None,
                pending_local_damage: None,
                local_health_skips: 0,
                pending_local_death: Vec::new(),
                local_player_spawned: false,
                local_knockback: None,
            },
            local_feed: LocalActorFeed {
                pending_local_actor: None,
                local_actor_revision: 0,
                local_server_swings: Vec::new(),
                local_first_person: false,
                local_view_dirty: false,
                local_view_bobbing: true,
                local_flying: false,
            },
            render_spawn_revision: 0,
            synthetic: SyntheticLocalProfile {
                synthetic_local_uuid: None,
                synthetic_local_skin: None,
                local_skin_fingerprints: Default::default(),
                synthetic_local_skin_pending: false,
                synthetic_local_revision: 0,
            },
            pick_states: Vec::new(),
            picks_ahead: false,
            hands: LocalHands {
                local_hands: [None, None],
                local_equipment_count: 0,
                local_slot_ids: Default::default(),
                local_slot_items: Default::default(),
                local_held_network_ids: [0; 2],
                local_main_metadata: 0,
                local_held_variants: Default::default(),
                local_main_stack_id: None,
                local_main_slot: 0,
                local_item_use: LocalItemUse::Unpredicted,
                local_bedrock_swing_ticks: actor_animation::ACTOR_SWING_TICKS,
                local_java_swing_ticks: actor_animation::ACTOR_SWING_TICKS,
            },
            view: ActorView {
                view_revision: tracked_actors::ViewStamp(tracked_actors::next_revision()),
                camera_rotation: [0.0; 2],
                camera_position: [0.0; 3],
                world_time: None,
                animation_view: None,
                combat_visuals: render_api::DEFAULT_COMBAT_VISUALS,
            },
            notices: ActorNotices {
                status_notices: Vec::new(),
                pickup_visuals: Vec::new(),
                particle_effects: Default::default(),
                synchronized_audio: Default::default(),
            },
        }
    }

    /// Shares the base analysis for independent client-owned actor namespaces.
    pub(crate) fn animation_catalog(&self) -> Option<actor_animation::ActorAnimationCatalog> {
        self.animation.catalog()
    }

    /// Restarts client-owned displays without rebuilding their unchanged catalog or item registry.
    pub(super) fn restart_display(self, session_id: u64, dimension: i32) -> Self {
        let Self {
            max_actors,
            roster:
                PlayerRoster {
                    max_players,
                    max_player_skin_bytes,
                    ..
                },
            animation,
            mut items,
            ..
        } = self;
        items.clear_actor_state();
        drop(items.take_notices());
        Self::with_limits_and_animation(
            session_id,
            dimension,
            max_actors,
            max_players,
            max_player_skin_bytes,
            animation.restart(),
            items,
        )
    }

    /// Arm swings the server sent for the local player since the last call.
    pub(crate) fn take_local_server_swings(&mut self) -> Vec<Option<std::sync::Arc<str>>> {
        std::mem::take(&mut self.local_feed.local_server_swings)
    }

    /// Names the local player before its actor exists, so riding links treat it as a player
    /// already present, as vanilla's local player always is.
    pub(crate) fn set_local_unique_id(&mut self, unique_id: i64) {
        self.local_unique_id = Some(unique_id);
    }

    /// Names the UUID the server lists the local player under; call before its player list.
    pub(crate) fn set_local_uuid(&mut self, uuid: Option<[u8; 16]>) {
        self.local_uuid = uuid;
    }

    /// Records how this session's block metadata encodes air.
    pub(crate) fn set_air_block_network_id(&mut self, network_id: Option<u32>) {
        self.facts.air_block_network_id = network_id;
    }

    pub(crate) fn exclude_remote_state_for(&mut self, runtime_id: u64) {
        self.remote_state_excluded_runtime_id = Some(runtime_id);
        self.items.set_persistent_armor_runtime(runtime_id);
        if let Some(lifetime) = self.lifetime(runtime_id) {
            self.items.remove(lifetime);
        }
    }

    /// Starts an actor's arm swing from a local cause rather than a server action.
    pub(crate) fn start_swing(&mut self, runtime_id: u64, ticks: i32) {
        self.animation.start_swing(runtime_id, ticks, ticks);
    }

    /// Retains a remote actor's swing and movement effects until the server removes them; the
    /// local player's come from its own feed.
    pub(crate) fn apply_effect(&mut self, event: &protocol::ActorEffectEvent) {
        if event.dimension != self.dimension
            || self.remote_state_excluded_runtime_id == Some(event.actor_runtime_id)
        {
            return;
        }
        let Some(actor) = self.actors.get_mut(&event.actor_runtime_id) else {
            return;
        };
        let amplifier = match event.action {
            protocol::ActorEffectAction::Add | protocol::ActorEffectAction::Update => {
                Some(event.amplifier)
            }
            protocol::ActorEffectAction::Remove => None,
            protocol::ActorEffectAction::Unknown(_) => return,
        };
        actor.status.swing_effects.apply(event.effect_id, amplifier);
        actor
            .status
            .movement_effects
            .apply(event.effect_id, amplifier);
        if let Some((speed, effect)) = actor
            .status
            .movement_speed
            .as_mut()
            .zip(crate::SpeedEffect::from_effect_id(event.effect_id))
        {
            speed.apply_speed_effect(effect, event.action, event.amplifier);
        }
    }

    pub(crate) fn reset_java_equip(&mut self, runtime_id: u64) {
        self.animation.reset_java_equip(runtime_id);
    }

    /// Feeds the client-authored local-player pose into the shared actor rig, spawning the
    /// synthetic actor on the first call so `actor_rigs()` drives its third-person body.
    /// Items and actions stay client-owned via `exclude_remote_state_for`.
    pub(crate) fn sync_local_player(
        &mut self,
        runtime_id: u64,
        unique_id: i64,
        feed: &LocalPlayerFeed,
    ) {
        if runtime_id == 0 {
            return;
        }
        self.local_unique_id = Some(unique_id);
        self.local_feed.local_view_dirty |= self.local_feed.local_first_person != feed.first_person;
        self.local_feed.local_first_person = feed.first_person;
        self.local_feed.local_view_bobbing = feed.view_bobbing;
        self.local_feed.local_flying = feed.flying;
        self.hands.local_hands = [feed.main_hand.clone(), feed.off_hand.clone()];
        self.local_feed.local_view_dirty |=
            self.hands.local_equipment_count != feed.equipment_count;
        self.hands.local_equipment_count = feed.equipment_count;
        if self.hands.local_slot_ids != feed.slot_network_ids {
            self.local_feed.local_view_dirty = true;
            self.hands.local_slot_ids = feed.slot_network_ids;
            self.hands.local_slot_items = None;
        }
        self.hands.local_held_network_ids = feed.held_network_ids;
        self.hands.local_main_metadata = feed.main_hand_metadata;
        self.hands.local_held_variants = feed.held_variants;
        self.hands.local_main_stack_id = feed.main_hand_stack_id.filter(|id| *id > 0);
        self.hands.local_main_slot = feed.main_hand_slot;
        self.local_feed.local_view_dirty |= self.hands.local_item_use != feed.item_use;
        self.hands.local_item_use = feed.item_use;
        self.hands.local_bedrock_swing_ticks = feed.bedrock_swing_ticks;
        self.hands.local_java_swing_ticks = feed.java_swing_ticks;
        let pose = ActorPose {
            y_origin: Default::default(),
            position: feed.position,
            pitch: feed.pitch,
            yaw: feed.yaw,
            head_yaw: feed.head_yaw,
        };
        let (uuid, username) = self.resolve_local_identity(unique_id, feed);
        // A seat that locks rotation draws the body at the facing the caller sampled for this
        // frame rather than easing between ticked headings.
        let locked_facing = self.rider_view_lock(unique_id, 1.0).map(|_| feed.yaw);
        let next_revision = self.synthetic.synthetic_local_revision.saturating_add(1);
        let mut view_dirty = false;
        // An unchanged feed keeps the actor's movement and presentation revisions.
        let synced = self.actors.update(runtime_id, |actor| {
            let mut changed = false;
            write(
                &mut actor.status.predicted_render_yaw,
                locked_facing,
                &mut changed,
            );
            if let Some(mode) = feed.game_mode {
                let mode = Some(protocol::GameModeUpdate::Explicit(mode));
                view_dirty |= actor.player_game_mode != mode;
                write(&mut actor.player_game_mode, mode, &mut changed);
            }
            // Adopt the player-list identity once it arrives so the skin resolves by uuid.
            if let ActorKind::Player {
                uuid: current_uuid,
                username: current_username,
            } = &mut actor.kind
                && *current_uuid != uuid
            {
                self.roster.ready_appearances.changed(*current_uuid);
                self.roster.ready_appearances.changed(uuid);
                *current_uuid = uuid;
                *current_username = std::sync::Arc::clone(&username);
                changed = true;
            }
            write(&mut actor.received_pose, pose, &mut changed);
            write(
                &mut actor.status.movement_interpolation,
                Default::default(),
                &mut changed,
            );
            write(
                &mut actor.velocity,
                velocity_per_second(feed.velocity),
                &mut changed,
            );
            actor.status.motion_idle_ticks = 0;
            write(
                &mut actor.status.native_velocity,
                feed.velocity,
                &mut changed,
            );
            write(
                &mut actor.status.fall_fly_ticks,
                feed.fall_fly_ticks,
                &mut changed,
            );
            write(&mut actor.on_ground, Some(feed.on_ground), &mut changed);
            write(&mut actor.teleported, feed.teleported, &mut changed);
            let flags = actor.local_presentation_flags;
            actor.apply_local_flags(feed);
            changed |= actor.local_presentation_flags != flags;
            // A zero remaining count lands each tick exactly on the fed pose (no server-style
            // easing), so the body tracks local physics without lag.
            write(&mut actor.interpolation_ticks_remaining, 0, &mut changed);
            if feed.teleported {
                actor.previous_pose = pose;
                actor.set_current_pose(pose);
                changed = true;
            }
            if changed {
                actor.movement_revision = next_revision.max(1);
            }
            (changed, changed)
        });
        if let Some(changed) = synced {
            self.local_feed.local_view_dirty |= view_dirty;
            if changed {
                self.synthetic.synthetic_local_revision = next_revision;
            }
            if feed.teleported {
                self.animation.mark_reset(runtime_id);
            }
            if let Some(actor) = self.actors.get(&runtime_id) {
                self.effect_members.collidable.update(actor);
            }
            return;
        }
        self.synthetic.synthetic_local_revision = next_revision;
        let revision = next_revision.max(1);
        let mut actor = ActorSnapshot::local_player(
            unique_id,
            runtime_id,
            (
                self.local_feed.local_actor_revision,
                revision,
                self.allocate_render_revision(),
            ),
            uuid,
            username,
            feed,
            self.local_feed.pending_local_actor.take(),
        );
        actor.player_game_mode = feed.game_mode.map(protocol::GameModeUpdate::Explicit);
        self.unique_to_runtime.insert(unique_id, runtime_id);
        self.effect_members.update(&mut actor);
        self.bind_actor_seat(&actor);
        self.roster.ready_appearances.changed(uuid);
        self.actors.insert(runtime_id, actor);
        self.apply_pending_local_health(runtime_id);
        self.apply_pending_local_death(runtime_id);
        if let Some(actor) = self.actors.get(&runtime_id) {
            self.animation
                .insert(self.session_id, self.dimension, actor);
        }
    }
    /// Retains server appearances while an explicit client preference selects a synthetic profile.
    /// Unchanged default feeds preserve server skin updates between pose samples.
    fn resolve_local_identity(
        &mut self,
        unique_id: i64,
        feed: &LocalPlayerFeed,
    ) -> ([u8; 16], std::sync::Arc<str>) {
        let synthetic = self.synthetic.synthetic_local_uuid;
        if !feed.prefer_client_skin
            && let Some((uuid, username)) = self.listed_local_identity(unique_id)
        {
            if let Some(stale) = self.synthetic.synthetic_local_uuid.take()
                && stale != uuid
            {
                self.remove_profile(&stale);
            }
            self.synthetic.synthetic_local_skin = None;
            self.synthetic.local_skin_fingerprints.clear();
            self.synthetic.synthetic_local_skin_pending = false;
            return (uuid, username);
        }
        let uuid = if feed.prefer_client_skin {
            synthetic.unwrap_or_else(|| self.available_profile_uuid(feed.uuid))
        } else {
            feed.uuid
        };
        let skin_fingerprint = self
            .synthetic
            .local_skin_fingerprints
            .fingerprint(&feed.skin);
        let stale = match self
            .roster
            .players
            .get(&uuid)
            .or_else(|| self.roster.unlisted_players.get(&uuid))
        {
            Some(profile) => {
                profile.unique_id != unique_id
                    || synthetic != Some(uuid)
                    || self.synthetic.synthetic_local_skin != Some(skin_fingerprint)
                    || self.synthetic.synthetic_local_skin_pending
            }
            None => true,
        };
        if stale {
            self.upsert_profile(
                uuid,
                PlayerProfile {
                    unique_id,
                    listed_unique_id: unique_id,
                    username: std::sync::Arc::clone(&feed.username),
                    verified: false,
                    xuid: "".into(),
                    skin: feed.skin.clone(),
                },
                None,
            );
            self.synthetic.synthetic_local_skin_pending = self
                .roster
                .players
                .get(&uuid)
                .or_else(|| self.roster.unlisted_players.get(&uuid))
                .is_none_or(|profile| profile.skin != feed.skin);
        }
        self.synthetic.synthetic_local_uuid = Some(uuid);
        self.synthetic.synthetic_local_skin = Some(skin_fingerprint);
        (uuid, std::sync::Arc::clone(&feed.username))
    }

    #[cfg(test)]
    pub(crate) fn begin_session(&mut self, session_id: u64, dimension: i32) {
        self.session_id = session_id;
        self.vitals.pending_local_health = None;
        self.vitals.pending_local_death.clear();
        self.vitals.pending_local_damage = None;
        self.vitals.local_health_skips = 0;
        self.vitals.local_player_spawned = false;
        self.local_feed.local_flying = false;
        self.picks_ahead = false;
        self.dimension = dimension;
        self.latest_sequence = 0;
        self.facts.custom_actor_facts.clear();
        self.facts.property_registry = Default::default();
        self.skips.actor_identifier_skips = 0;
        self.skips.player_game_mode_skips = 0;
        self.facts.world_default_game_mode = None;
        self.actors.clear();
        self.local_feed.pending_local_actor = None;
        self.local_feed.local_actor_revision = 0;
        self.riding.seat_bindings.clear();
        self.riding.seat_bases.clear();
        self.effect_members = Default::default();
        self.unique_to_runtime.clear();
        self.clear_links();
        self.roster.players.clear();
        self.roster.unlisted_players.clear();
        self.roster.portraits = Default::default();
        self.synthetic.synthetic_local_uuid = None;
        self.synthetic.synthetic_local_skin = None;
        self.synthetic.local_skin_fingerprints.clear();
        self.synthetic.synthetic_local_skin_pending = false;
        self.roster.retained_player_skin_bytes = 0;
        self.animation.clear();
        self.roster.ready_appearances.clear();
        self.items.clear();
        self.actions_this_tick = 0;
        self.local_feed.local_server_swings.clear();
        self.notices.status_notices.clear();
        self.notices.pickup_visuals.clear();
        self.notices.particle_effects.clear();
        self.notices.synchronized_audio.clear();
    }
    pub(crate) fn reset_dimension(
        &mut self,
        session_id: u64,
        sequence: u64,
        dimension: i32,
    ) -> ActorApplyResult {
        let guard = self.guard(session_id, sequence);
        if guard != ActorApplyResult::Updated {
            return guard;
        }
        self.dimension = dimension;
        self.local_feed.local_server_swings.clear();
        self.local_feed.local_flying = false;
        self.retain_local_death();
        self.vitals.pending_local_health = self
            .remote_state_excluded_runtime_id
            .and_then(|runtime_id| self.actors.get(&runtime_id))
            .and_then(|actor| actor.attributes.get(Attribute::Health.wire_name()))
            .cloned()
            .or_else(|| self.vitals.pending_local_health.take());
        self.vitals.pending_local_damage = self
            .remote_state_excluded_runtime_id
            .and_then(|runtime_id| self.actors.get(&runtime_id))
            .map(|actor| super::local_health::PendingLocalDamage {
                damage: actor.status.damage,
                hurt_time: actor.status.hurt_time,
            })
            .or_else(|| self.vitals.pending_local_damage.take());
        self.carry_local_flags(sequence);
        self.actors.clear();
        self.riding.seat_bindings.clear();
        self.effect_members = Default::default();
        self.unique_to_runtime.clear();
        self.clear_links();
        // The real player list survives a dimension change, but the synthetic local profile is
        // tied to the cleared actor and is re-inserted on the next pose feed.
        if let Some(uuid) = self.synthetic.synthetic_local_uuid.take() {
            self.remove_profile(&uuid);
        }
        self.synthetic.synthetic_local_skin = None;
        self.synthetic.local_skin_fingerprints.clear();
        self.synthetic.synthetic_local_skin_pending = false;
        self.prune_unlisted_players();
        self.animation.clear();
        self.roster.ready_appearances.clear();
        self.items.clear_actor_state();
        self.actions_this_tick = 0;
        self.notices.status_notices.clear();
        self.notices.pickup_visuals.clear();
        self.notices.particle_effects.clear();
        self.notices.synchronized_audio.clear();
        ActorApplyResult::Reset
    }
    /// Applies an event when the caller has no terrain admission constraint.
    pub(crate) fn apply(
        &mut self,
        session_id: u64,
        sequence: u64,
        event: ActorEvent,
    ) -> ActorApplyResult {
        self.apply_with_player_move_terrain(session_id, sequence, event, true)
    }

    /// Applies an event with the Normal MovePlayer target's current terrain residency.
    pub(crate) fn apply_with_player_move_terrain(
        &mut self,
        session_id: u64,
        sequence: u64,
        event: ActorEvent,
        player_target_resident: bool,
    ) -> ActorApplyResult {
        let guard = self.guard(session_id, sequence);
        if guard != ActorApplyResult::Updated {
            return guard;
        }
        if event_dimension(&event).is_some_and(|dimension| dimension != self.dimension) {
            return ActorApplyResult::StaleDimension;
        }
        match event {
            ActorEvent::Identifiers(registry) => {
                self.apply_seat_bases(&registry);
                self.apply_actor_interactions(registry)
            }
            ActorEvent::Spawn(spawn) => self.apply_spawn(sequence, spawn),
            ActorEvent::PaintingSpawn { spawn, painting } => {
                self.apply_painting_spawn(sequence, spawn, painting)
            }
            ActorEvent::PlayerSpawn { spawn, game_mode } => {
                let unique_id = spawn.unique_id;
                let result = self.apply_spawn(sequence, spawn);
                if matches!(
                    result,
                    ActorApplyResult::Inserted | ActorApplyResult::Replaced
                ) {
                    self.apply_player_game_mode(unique_id, game_mode);
                }
                result
            }
            ActorEvent::Remove(remove) => self.remove_unique(sequence, remove.unique_id),
            ActorEvent::Move(movement) => {
                self.apply_movement(sequence, movement, player_target_resident)
            }
            ActorEvent::Metadata(update) => {
                let Some(actor) = self.actors.get_mut(&update.runtime_id) else {
                    if self.remote_state_excluded_runtime_id == Some(update.runtime_id) {
                        self.merge_pending_local_death(&update.metadata);
                        self.update_unspawned_local_actor(
                            update.runtime_id,
                            |actor, budget, registry| {
                                actor.apply_metadata(&update.metadata, sequence, budget);
                                actor.apply_properties(registry, &update.properties);
                            },
                        );
                    }
                    return ActorApplyResult::MissingActor;
                };
                let incompatible = update.metadata.iter().any(|metadata| {
                    actor.metadata.get(&metadata.key).is_some_and(|previous| {
                        std::mem::discriminant(previous) != std::mem::discriminant(&metadata.value)
                    })
                });
                actor.metadata_revision = sequence;
                let rejected =
                    actor.apply_metadata(&update.metadata, sequence, &mut self.hitbox_budget)
                        | actor.apply_properties(&self.facts.property_registry, &update.properties);
                self.effect_members.update(actor);
                if incompatible {
                    self.animation.mark_reset(update.runtime_id);
                }
                if rejected {
                    ActorApplyResult::CapacityRejected
                } else {
                    ActorApplyResult::Updated
                }
            }
            ActorEvent::Attributes(update) => {
                self.retain_unspawned_local_health(update.runtime_id, &update.attributes);
                let Some(actor) = self.actors.get_mut(&update.runtime_id) else {
                    self.update_unspawned_local_actor(update.runtime_id, |actor, _, _| {
                        actor.apply_attributes(&update.attributes);
                        actor.sync_status_from_health();
                    });
                    return ActorApplyResult::MissingActor;
                };
                if self.local_unique_id != Some(actor.unique_id)
                    && let Some(health) = update
                        .attributes
                        .iter()
                        .find(|a| a.name.as_ref() == Attribute::Health.wire_name())
                    && let Some(old) = actor.attributes.get(Attribute::Health.wire_name())
                    && old.current.is_finite()
                    && health.current.is_finite()
                    && health.current < old.current
                {
                    actor.status.damage.previous_health = old.current.ceil();
                }
                let rejected = actor.apply_attributes(&update.attributes);
                actor.sync_status_from_health();
                if rejected {
                    ActorApplyResult::CapacityRejected
                } else {
                    ActorApplyResult::Updated
                }
            }
            ActorEvent::Status(status) => self.apply_status(status),
            ActorEvent::TakeItem(take) => self.apply_take_item(take),
            ActorEvent::Skin { uuid, skin } => self.apply_skin_update(uuid, skin),
            ActorEvent::PlayerList(update) => {
                let mut capacity_rejected = false;
                // Several additions share one actor pass; upserts never change the actors.
                let spawned = update
                    .entries
                    .iter()
                    .filter(|entry| matches!(entry, PlayerListEntry::Add { .. }))
                    .nth(1)
                    .is_some()
                    .then(|| self.spawned_player_unique_ids());
                for entry in update.entries.iter() {
                    match entry {
                        PlayerListEntry::Add {
                            uuid,
                            unique_id,
                            username,
                            verified,
                            xuid,
                            skin,
                        } => {
                            let admitted = self.upsert_profile(
                                *uuid,
                                PlayerProfile {
                                    unique_id: *unique_id,
                                    listed_unique_id: *unique_id,
                                    username: username.clone(),
                                    verified: *verified,
                                    xuid: xuid.clone(),
                                    skin: skin.clone(),
                                },
                                spawned.as_ref(),
                            );
                            capacity_rejected |= !admitted;
                            if admitted && self.synthetic.synthetic_local_uuid == Some(*uuid) {
                                self.synthetic.synthetic_local_uuid = None;
                            }
                        }
                        PlayerListEntry::Remove { uuid } => {
                            self.unlist_player(uuid);
                        }
                    }
                }
                if capacity_rejected {
                    tracing::debug!(
                        players = self.roster.players.len(),
                        "Cinnabar world roster capacity rejected"
                    );
                    ActorApplyResult::CapacityRejected
                } else {
                    tracing::debug!(
                        players = self.roster.players.len(),
                        identities = self
                            .roster
                            .players
                            .values()
                            .filter(|profile| !profile.xuid.is_empty())
                            .count(),
                        "Cinnabar world roster committed"
                    );
                    ActorApplyResult::Updated
                }
            }
        }
    }

    pub(crate) fn apply_link(
        &mut self,
        session_id: u64,
        sequence: u64,
        event: ActorLinkEvent,
    ) -> ActorApplyResult {
        let guard = self.guard(session_id, sequence);
        if guard != ActorApplyResult::Updated {
            return guard;
        }
        if event.dimension != self.dimension {
            return ActorApplyResult::StaleDimension;
        }
        self.apply_link_inner(event)
    }
    pub(crate) fn apply_player_move(
        &mut self,
        session_id: u64,
        sequence: u64,
        dimension: i32,
        movement: MovePlayerEvent,
    ) -> ActorApplyResult {
        // As in vanilla, Reset sets the position directly and
        // Rotation turns the player without any position request.
        let rotation_only = movement.mode == protocol::MovePlayerMode::Rotation;
        self.apply(
            session_id,
            sequence,
            ActorEvent::Move(ActorMoveEvent {
                dimension,
                runtime_id: movement.runtime_id,
                position: if rotation_only {
                    [None; 3]
                } else {
                    movement.position.map(Some)
                },
                position_origin: ActorPositionOrigin::NetworkOffset,
                pitch: Some(movement.pitch),
                yaw: Some(movement.yaw),
                head_yaw: Some(movement.head_yaw),
                on_ground: Some(movement.on_ground),
                teleported: movement.teleported,
                force_local_move: false,
                player_mode: Some(movement.mode),
                source_tick: Some(movement.source_tick),
                interpolation: Default::default(),
            }),
        )
    }
    fn guard(&mut self, session_id: u64, sequence: u64) -> ActorApplyResult {
        if session_id != self.session_id {
            return ActorApplyResult::StaleSession;
        }
        if sequence <= self.latest_sequence {
            return ActorApplyResult::StaleSequence;
        }
        self.latest_sequence = sequence;
        ActorApplyResult::Updated
    }
    /// Layers a session's server-pack entity catalog over the vanilla one.
    pub(crate) fn set_pack_entities(
        &mut self,
        assets: Option<(std::sync::Arc<assets::RuntimeEntityAssets>, Vec<u32>)>,
    ) {
        self.animation.set_pack(assets);
        // Cinnabar live reload also rebinds actors already present in the world.
        for actor in self.actors.values() {
            if let ActorKind::Player { uuid, .. } = &actor.kind {
                self.roster.ready_appearances.changed(*uuid);
            }
            self.animation
                .insert(self.session_id, self.dimension, actor);
        }
    }

    /// Installs compiled item-use overlays before numerical admission.
    pub(crate) fn set_item_use_overlays(
        &mut self,
        overlays: std::sync::Arc<
            std::collections::BTreeMap<Box<str>, assets::equipment::CompiledItemUseOverlay>,
        >,
    ) {
        self.items.set_use_overlays(overlays)
    }

    pub(crate) fn set_item_use_durations(
        &mut self,
        durations: std::sync::Arc<std::collections::BTreeMap<Box<str>, u32>>,
    ) {
        self.items.set_use_durations(durations);
    }

    /// Installs effective item-directed attack and kinetic presentation facts.
    pub(crate) fn set_item_attack_timings(
        &mut self,
        timings: std::sync::Arc<std::collections::BTreeMap<Box<str>, protocol::ItemAttackTiming>>,
    ) {
        self.items.set_attack_timings(timings);
    }

    pub(crate) fn apply_item_actor(
        &mut self,
        session_id: u64,
        sequence: u64,
        event: ItemActorEvent,
    ) -> ActorApplyResult {
        let guard = self.guard(session_id, sequence);
        if guard != ActorApplyResult::Updated {
            return guard;
        }
        match event {
            ItemActorEvent::Registry(registry) => {
                if self.items.apply_registry(registry) {
                    ActorApplyResult::Updated
                } else {
                    ActorApplyResult::CapacityRejected
                }
            }
            ItemActorEvent::Action(action) => {
                if action.actor_runtime_ids.len() > MAX_ACTION_EVENTS_PER_TICK {
                    return ActorApplyResult::CapacityRejected;
                }
                if matches!(action.kind, protocol::ActorActionKind::Ignored { .. }) {
                    return ActorApplyResult::MissingActor;
                }
                let mut seen = HashSet::with_capacity(action.actor_runtime_ids.len());
                let mut targets = Vec::with_capacity(action.actor_runtime_ids.len());
                for runtime_id in action.actor_runtime_ids.iter().copied() {
                    // The native handler swings whichever mob the packet names, the local player
                    // included; its swing plays through the local swing tracker.
                    if self.remote_state_excluded_runtime_id == Some(runtime_id)
                        && matches!(action.kind, protocol::ActorActionKind::SwingArm)
                    {
                        self.local_feed
                            .local_server_swings
                            .push(action.swing_source.clone());
                    }
                    if (self.remote_state_excluded_runtime_id == Some(runtime_id)
                        && !matches!(action.kind, protocol::ActorActionKind::Custom { .. }))
                        || !seen.insert(runtime_id)
                    {
                        continue;
                    }
                    let Some(actor) = self.actors.get(&runtime_id) else {
                        continue;
                    };
                    targets.push((runtime_id, actor.status.swing_effects));
                }
                if targets.is_empty() {
                    return ActorApplyResult::MissingActor;
                }
                let admitted = self.actions_this_tick + targets.len();
                if admitted > MAX_ACTION_EVENTS_PER_TICK {
                    return ActorApplyResult::CapacityRejected;
                }
                if !action.data.is_finite() {
                    return ActorApplyResult::MissingActor;
                }
                self.actions_this_tick = admitted;
                let prepared = self.animation.prepare_server_animation(&action);
                for (runtime_id, effects) in targets {
                    if matches!(action.kind, protocol::ActorActionKind::SwingArm) {
                        self.animation.start_swing(
                            runtime_id,
                            effects.bedrock_ticks(self.view.combat_visuals),
                            effects.ticks(),
                        );
                    }
                    if let Some(request) = prepared.as_ref() {
                        self.animation
                            .start_server_animation(runtime_id, std::sync::Arc::clone(request));
                    }
                }
                ActorApplyResult::Updated
            }
        }
    }

    /// Resolves the full identity of the actor currently using this runtime ID.
    pub(crate) fn lifetime(&self, runtime_id: u64) -> Option<ActorLifetimeId> {
        self.actors
            .get(&runtime_id)
            .map(|actor| self.lifetime_for(actor))
    }

    pub(super) const fn lifetime_for(&self, actor: &ActorSnapshot) -> ActorLifetimeId {
        ActorLifetimeId {
            session_id: self.session_id,
            dimension: self.dimension,
            runtime_id: actor.runtime_id,
            spawn_revision: actor.spawn_revision,
        }
    }
}

/// Stores `value` in `slot`, noting whether it differed.
fn write<T: PartialEq>(slot: &mut T, value: T, changed: &mut bool) {
    if *slot != value {
        *slot = value;
        *changed = true;
    }
}
