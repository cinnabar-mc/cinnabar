//! Current posture for correction syncs, independent of uncompleted local input.

use super::*;

/// Block-climber flags that vanilla rewrites locally every movement tick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::movement) struct ClimberFlags {
    pub in_scaffolding: bool,
    pub over_scaffolding: bool,
    pub descending_through_block: bool,
    pub in_ascending_block: bool,
    pub over_descending_block: bool,
}

impl ClimberFlags {
    /// Associates each owned flag with its wire identity in one place.
    fn fields_mut(&mut self) -> [(protocol_ids::ActorFlag, &mut bool); 5] {
        use protocol_ids::ActorFlag;
        [
            (ActorFlag::InScaffolding, &mut self.in_scaffolding),
            (ActorFlag::OverScaffolding, &mut self.over_scaffolding),
            (
                ActorFlag::DescendThroughBlock,
                &mut self.descending_through_block,
            ),
            (ActorFlag::InAscendingBlock, &mut self.in_ascending_block),
            (
                ActorFlag::OverDescendingBlock,
                &mut self.over_descending_block,
            ),
        ]
    }

    /// Encodes only the five climber flags in the second actor flag word.
    pub(in crate::movement) fn word(mut self) -> u64 {
        self.fields_mut()
            .into_iter()
            .fold(0, |word, (flag, value)| {
                word | (u64::from(*value) << (flag.wire_value() % u64::BITS))
            })
    }

    /// Returns the second-word mask owned by the climber and descent action.
    pub(in crate::movement) fn mask() -> u64 {
        Self::default()
            .fields_mut()
            .into_iter()
            .fold(0, |mask, (flag, _)| {
                assert_eq!(flag.wire_value() / u64::BITS, 1);
                mask | (1_u64 << (flag.wire_value() % u64::BITS))
            })
    }

    /// Decodes the climber flags without adopting unrelated actor flags.
    pub(super) fn from_word(word: u64) -> Self {
        let mut flags = Self::default();
        for (flag, value) in flags.fields_mut() {
            *value = word & (1_u64 << (flag.wire_value() % u64::BITS)) != 0;
        }
        flags
    }

    /// Makes accepted contact available to the next descent and climb-jump actions.
    pub(super) fn apply(self, state: &mut PlayerState, mask: u64) {
        let mask = Self::from_word(mask);
        state.update_climber_contact(
            mask.in_scaffolding.then_some(self.in_scaffolding),
            mask.over_scaffolding.then_some(self.over_scaffolding),
            mask.in_ascending_block.then_some(self.in_ascending_block),
            mask.over_descending_block
                .then_some(self.over_descending_block),
        );
    }

    /// Climber flags after one completed tick. Spectator flags stay the
    /// server's. A tick that published contact (measured, or retained by the
    /// simulator) reports it; one with no contact known keeps the contact of
    /// `previous`, the accepted flags at tick entry, with this tick's descent.
    pub(in crate::movement) fn after_tick(
        input: &sim::MovementInput,
        environment: &sim::MovementEnvironment,
        previous: Option<Self>,
    ) -> Option<Self> {
        if input.spectator {
            None
        } else if environment.climber_unsampled {
            // Unmeasured contact stays as before, but the descent action still
            // reads this tick's request; in place, it reads the kept contact.
            previous.map(|previous| Self {
                descending_through_block: if input.immobile {
                    sim::descends_through_block(input, previous.over_descending_block)
                } else {
                    environment.descending_through_block
                },
                ..previous
            })
        } else {
            Some(Self::from(environment))
        }
    }
}

impl From<&sim::MovementEnvironment> for ClimberFlags {
    /// Copies the climber flags a completed tick published.
    fn from(environment: &sim::MovementEnvironment) -> Self {
        Self {
            in_scaffolding: environment.in_scaffolding,
            over_scaffolding: environment.over_scaffolding,
            descending_through_block: environment.descending_through_block,
            in_ascending_block: environment.in_ascending_block,
            over_descending_block: environment.over_descending_block,
        }
    }
}

/// Minimum squared displacement that marks the completed actor tick as moving.
const MOVING_FLAG_DISTANCE_SQUARED: f32 = 0.001;

/// The poses that size a body. An action that starts or ends any of them sizes it anew.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct BodyPoses {
    sneaking: bool,
    lying: super::super::PoseFlags,
    spinning: bool,
}

impl BodyPoses {
    fn height(self, profile: sim::SneakProfile) -> f64 {
        if self.spinning || self.lying.horizontal() {
            sim::PLAYER_WIDTH
        } else {
            sim::MovementMode::Walking.hitbox_height(self.sneaking, profile)
        }
    }
}

/// Accepted flag writes and size, independent of replay history and travel-mode selection.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct SyncState {
    pub flags: client_world::MovementFlagUpdate,
    /// Size the client reports. A server write that a rewind repeats changes only this one.
    pub size: Option<[f32; 2]>,
    /// Size of the collision box. Pose actions of the player and arriving server writes set it.
    body: Option<[f32; 2]>,
    dimensions: client_world::ExplicitDimensions,
    last_poses: BodyPoses,
    previous_mode: sim::MovementMode,
    sneak_profile: sim::SneakProfile,
}

/// One accepted server edit retained in arrival order between completed ticks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ServerWrite {
    Replacement(
        client_world::MovementFlagUpdate,
        client_world::ExplicitDimensions,
    ),
    Flags(client_world::MovementFlagUpdate),
    /// A live pose whose flag bits replay copy-back can supersede.
    LivePose(server_flags::FlagCorrection),
    PoseCorrection(server_flags::FlagCorrection),
    Controls(client_world::MovementFlagUpdate),
    Dimensions(client_world::ExplicitDimensions),
}

/// Replays the control actions actually adopted between completed movement ticks.
pub(super) fn replay_actor_modes(writes: &[ServerWrite], modes: &mut ModeTracker) {
    for write in writes {
        match *write {
            ServerWrite::Controls(flags) => {
                modes.adopt_actor_flags(flags);
            }
            ServerWrite::Replacement(..)
            | ServerWrite::Flags(_)
            | ServerWrite::LivePose(_)
            | ServerWrite::PoseCorrection(_)
            | ServerWrite::Dimensions(_) => {}
        }
    }
}

/// Whether sneaking lowers the body in `mode`.
const fn crouches(mode: sim::MovementMode) -> bool {
    matches!(mode, sim::MovementMode::Walking | sim::MovementMode::Flying)
}

impl SyncState {
    /// Clears runtime state while retaining the level's dimension profile.
    pub(super) fn reset(&mut self) {
        *self = Self {
            sneak_profile: self.sneak_profile,
            ..Default::default()
        };
    }

    /// Replaces every lifetime-owned field before accepting the new actor's state.
    fn replace_actor(
        &mut self,
        flags: client_world::MovementFlagUpdate,
        dimensions: client_world::ExplicitDimensions,
    ) {
        *self = Self {
            flags,
            size: None,
            body: None,
            dimensions: Default::default(),
            last_poses: BodyPoses::default(),
            previous_mode: sim::MovementMode::Walking,
            sneak_profile: self.sneak_profile,
        };
        self.resize();
        self.apply_dimensions(dimensions);
        self.body = self.size;
    }

    /// Updates flag and pose ownership without recording another replay edit.
    pub(super) fn apply_flags(&mut self, update: client_world::MovementFlagUpdate) {
        self.flags.merge(update);
        self.last_poses = self.poses();
    }

    /// Applies a size write to the reported size and returns whether it is a new write or lifetime.
    pub(super) fn apply_dimensions(
        &mut self,
        dimensions: client_world::ExplicitDimensions,
    ) -> bool {
        let mut changed = false;
        if let Some(revision) = dimensions.spawn_revision
            && self.dimensions.spawn_revision != Some(revision)
        {
            if self
                .dimensions
                .spawn_revision
                .is_some_and(|current| revision < current)
            {
                return false;
            }
            if self.dimensions.spawn_revision.is_some() {
                self.size = None;
                self.body = None;
            }
            self.dimensions = client_world::ExplicitDimensions::for_spawn(revision);
            changed = true;
        }
        let mut size = self
            .size
            .unwrap_or([sim::PLAYER_WIDTH as f32, sim::PLAYER_HEIGHT as f32]);
        let mut resized = false;
        for ((previous, received), value) in
            [&mut self.dimensions.width, &mut self.dimensions.height]
                .into_iter()
                .zip([dimensions.width, dimensions.height])
                .zip(&mut size)
        {
            if let Some(write) = received.filter(|write| Some(*write) != *previous) {
                *previous = Some(write);
                *value = write.value;
                resized = true;
            }
        }
        if resized {
            self.size = Some(size);
        }
        changed || resized
    }

    /// Replays accepted flag and dimension writes in their original order. The tick a rewind
    /// starts from had its writes before vanilla captured it, so there a size also sizes the
    /// body. Later ticks repeat the reported size alone.
    pub(super) fn replay_server<'a>(
        &mut self,
        writes: impl IntoIterator<Item = &'a ServerWrite>,
        starts: bool,
    ) {
        for write in writes {
            match *write {
                ServerWrite::Replacement(flags, dimensions) => {
                    self.replace_actor(flags, dimensions)
                }
                ServerWrite::Flags(flags) => self.apply_flags(flags),
                ServerWrite::LivePose(write) | ServerWrite::PoseCorrection(write) => {
                    self.apply_flags(write.flags());
                }
                ServerWrite::Dimensions(dimensions) if starts => {
                    self.receive_dimensions(dimensions);
                }
                ServerWrite::Dimensions(dimensions) => {
                    self.apply_dimensions(dimensions);
                }
                ServerWrite::Controls(_) => {}
            }
        }
    }

    /// Repeats the pending writes, except for poses the replayed pose word replaced.
    pub(super) fn replay_pending(&mut self, writes: &mut [ServerWrite]) {
        for write in writes {
            match write {
                ServerWrite::LivePose(pose) => {
                    *pose = Default::default();
                    self.last_poses = self.poses();
                }
                ServerWrite::PoseCorrection(_) => self.last_poses = self.poses(),
                _ => self.replay_server(std::iter::once(&*write), true),
            }
        }
    }

    /// Applies a size write as it arrives, which sizes the body even when it repeats the
    /// reported size.
    fn receive_dimensions(&mut self, dimensions: client_world::ExplicitDimensions) {
        self.apply_dimensions(dimensions);
        self.body = self.size;
    }

    /// Records producer writes after a successful movement tick.
    pub(super) fn complete_tick(&mut self, frame: &ControllerFrame, state: &PlayerState) {
        self.sneak_profile = frame.input.sneak_profile;
        self.flags.sneaking = Some(frame.input.sneaking);
        self.flags.sprinting = Some(frame.input.sprinting);
        self.flags.has_collision = Some(!frame.input.no_clip);
        if !frame.intent.vehicle_controlled_locally || frame.input.mode != sim::MovementMode::Riding
        {
            self.flags.moving = Some(moving_between(frame.position_before_tick, state.position));
        }
        self.previous_mode = frame.input.mode;
        self.accept_poses(frame.modes.pose_flags(), state.spin_attack_ticks.is_some());
    }

    /// Adopts the poses the player's own actions left, sizing the body for a changed one.
    pub(super) fn accept_poses(&mut self, poses: super::super::PoseFlags, spinning: bool) {
        self.set_poses(poses, spinning);
        self.resize();
    }

    /// Adopts poses the server wrote, which never size the body.
    pub(super) fn accept_server_poses(&mut self, poses: super::super::PoseFlags, spinning: bool) {
        self.set_poses(poses, spinning);
        self.last_poses = self.poses();
    }

    fn set_poses(&mut self, poses: super::super::PoseFlags, spinning: bool) {
        self.flags.gliding = Some(poses.gliding);
        self.flags.swimming = Some(poses.swimming);
        self.flags.crawling = Some(poses.crawling);
        self.flags.spinning = Some(spinning);
    }

    /// The height of the body.
    pub(super) fn body_height(&self) -> Option<f64> {
        self.body.map(|[_, height]| f64::from(height))
    }

    /// The body size a tick with `input` and the poses `lying` keeps, or `None` when an action
    /// of the tick sizes the body.
    pub(super) fn kept_body(
        &self,
        input: &MovementInput,
        lying: super::super::PoseFlags,
        spinning: bool,
    ) -> Option<sim::KeptBody> {
        let poses = BodyPoses {
            sneaking: input.sneaking && crouches(input.mode),
            lying,
            spinning,
        };
        self.body_height()
            .filter(|_| self.last_poses == poses)
            .map(|height| sim::KeptBody { height, spinning })
    }

    /// Whether the accepted sneak bit requests a crouching upright size.
    fn sneaking_pose(&self) -> bool {
        crouches(self.previous_mode) && self.flags.sneaking.unwrap_or(false)
    }

    fn poses(&self) -> BodyPoses {
        BodyPoses {
            sneaking: self.sneaking_pose(),
            lying: super::super::PoseFlags {
                gliding: self.flags.gliding == Some(true),
                swimming: self.flags.swimming == Some(true),
                crawling: self.flags.crawling == Some(true),
            },
            spinning: self.flags.spinning == Some(true),
        }
    }

    /// Sizes the body for its poses once one changed. Unchanged poses keep any size, and a body
    /// that already fits leaves the reported size alone.
    fn resize(&mut self) {
        let poses = self.poses();
        if poses != self.last_poses || self.body.is_none() {
            let height = poses.height(self.sneak_profile);
            let fitting = Some([sim::PLAYER_WIDTH, height].map(|side| side as f32));
            if self.body != fitting {
                self.body = fitting;
                self.size = fitting;
            }
        }
        self.last_poses = poses;
    }
}

impl LocalPhysicsController {
    /// Returns the live contact flags after accepted writes and completed local producers.
    pub(in crate::movement) fn prediction_sync_climber(&self) -> Option<ClimberFlags> {
        self.posture.live_climber
    }

    /// Returns accepted pose flags independently of flight and mount travel.
    pub(in crate::movement) fn pose_flags(&self) -> super::super::PoseFlags {
        self.modes.pose_flags()
    }

    /// Starts accepted sync and control state for a replacement actor without rewinding old inputs.
    pub(crate) fn replace_actor_authority(
        &mut self,
        flags: client_world::MovementFlagUpdate,
        dimensions: client_world::ExplicitDimensions,
    ) {
        self.discard_actor_data();
        self.posture.sync_state.replace_actor(flags, dimensions);
        self.replace_climber_authority(flags);
        self.posture
            .sync_pending
            .push(ServerWrite::Replacement(flags, dimensions));
        self.posture.live_posture = Default::default();
        self.posture.server_control_flags = None;
        self.posture.server_flags.replace_actor();
        self.write_server_using_item(flags.using_item.unwrap_or(false));
        if let Some(state) = self.state.as_mut() {
            state.spin_attack_ticks = flags.spinning.unwrap_or(false).then_some(0);
            state.swim_pose_active = [flags.swimming, flags.crawling].contains(&Some(true));
        }
        self.modes.adopt_actor_flags(flags);
        let stamp = self.state.as_ref().map_or(0, |state| state.tick);
        self.adopt_live_flags(flags, stamp, false);
    }

    /// Records one sparse server flag write without replacing prior replay actions.
    pub(super) fn note_server_flags(&mut self, flags: client_world::MovementFlagUpdate) {
        if flags != client_world::MovementFlagUpdate::default() {
            self.posture.sync_state.apply_flags(flags);
            self.posture.sync_pending.push(ServerWrite::Flags(flags));
        }
    }

    /// Returns effective flight independently of the current travel mode.
    pub(in crate::movement) fn prediction_sync_flying(&self) -> bool {
        self.modes.flying()
    }

    /// Overlays server posture accepted after the latest completed movement sample.
    #[cfg(test)]
    pub(in crate::movement) fn prediction_sync_posture(&self) -> Option<(bool, bool)> {
        let (sneaking, sprinting) = self.latest_sneak_sprint()?;
        Some((
            self.posture.live_posture.sneaking.unwrap_or(sneaking),
            self.posture.live_posture.sprinting.unwrap_or(sprinting),
        ))
    }

    /// Returns the current accepted writes, including newer server changes.
    pub(in crate::movement) fn prediction_sync_flags(&self) -> client_world::MovementFlagUpdate {
        let mut flags = self.posture.sync_state.flags;
        flags.extended_flags = self.prediction_sync_climber().map(ClimberFlags::word);
        if let Some(state) = self.state.as_ref() {
            let poses = self.pose_flags();
            flags.gliding = Some(poses.gliding);
            flags.swimming = Some(poses.swimming);
            flags.crawling = Some(poses.crawling);
            flags.spinning = Some(state.spin_attack_ticks.is_some());
        }
        flags
    }

    /// Records a server dimension write before any later local resize is evaluated.
    pub(crate) fn note_server_dimensions(&mut self, dimensions: client_world::ExplicitDimensions) {
        if self.posture.sync_state.apply_dimensions(dimensions) {
            self.posture.sync_state.receive_dimensions(dimensions);
            if let (Some(state), Some(height)) =
                (self.state.as_mut(), self.posture.sync_state.body_height())
            {
                state.resize_body(height);
            }
            self.posture
                .sync_pending
                .push(ServerWrite::Dimensions(dimensions));
        }
    }

    /// Unscaled size of the collision box.
    pub(in crate::movement) fn collision_size(&self) -> Option<[f32; 2]> {
        self.posture.sync_state.body
    }

    /// Returns the unscaled size the client reports.
    pub(in crate::movement) fn prediction_sync_size(&self) -> Option<[f32; 2]> {
        self.posture.sync_state.size
    }

    /// Uses the current accepted local size for walking posture observations.
    #[cfg(test)]
    pub(in crate::movement) fn prediction_sync_walking_height(&self) -> Option<f32> {
        self.posture.sync_state.size.map(|size| size[1])
    }
}

/// Tests completed position displacement with the actor flag's f32 threshold.
fn moving_between(before: Vec3, after: Vec3) -> bool {
    let dx = after.x as f32 - before.x as f32;
    let dy = after.y as f32 - before.y as f32;
    let dz = after.z as f32 - before.z as f32;
    dz * dz + (dy * dy + dx * dx) > MOVING_FLAG_DISTANCE_SQUARED
}

impl LocalPhysicsController {
    /// Sets the level's pose rules until the next StartGame replaces it.
    pub fn set_base_game_version(&mut self, version: protocol::BaseGameVersion) {
        self.modes.set_base_game_version(version.version());
        let profile = self.modes.sneak_profile();
        if self.posture.sync_state.sneak_profile != profile {
            // Another level sizes the body anew.
            self.posture.sync_state.size = None;
            self.posture.sync_state.body = None;
        }
        self.posture.sync_state.sneak_profile = profile;
    }

    /// Returns the level's sneaking dimensions for queries outside the tick.
    #[must_use]
    pub const fn sneak_profile(&self) -> sim::SneakProfile {
        self.modes.sneak_profile()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OpenWorld;

    impl CollisionWorld for OpenWorld {
        /// Supplies empty terrain for the local pose and correction ticks.
        fn collision_boxes(
            &self,
            _: sim::Aabb,
        ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
            Ok(sim::CollisionQuery::synthetic(Vec::new()))
        }
    }

    /// Starts and immediately stops a glide, applying its stamped start live or by replay.
    fn stopped_glide(replay: bool) -> LocalPhysicsController {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, 72.0, 0.5], 100, false);
        let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
        dimensions.record(
            &protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::Height.wire_value(),
                value: protocol::ActorMetadataValue::Float(0.7),
            },
            1,
        );
        physics.note_server_dimensions(dimensions);
        let anchor = physics
            .advance(
                simulation_clock::TICK_DURATION,
                MovementInput::default(),
                &OpenWorld,
            )
            .samples
            .remove(0);
        assert_eq!(
            physics.posture.sync_state.body_height(),
            Some(0.7_f32.into())
        );
        let start = client_world::MovementFlagUpdate {
            gliding: Some(true),
            ..Default::default()
        };
        if !replay {
            assert_eq!(
                physics.apply_server_movement_flags(anchor.tick, start),
                None
            );
        }
        let sample = physics
            .advance(
                simulation_clock::TICK_DURATION,
                MovementInput::default(),
                &OpenWorld,
            )
            .samples
            .remove(0);
        assert_eq!(sample.processed.mode, sim::MovementMode::Walking);
        if replay {
            assert_eq!(
                physics.apply_server_movement_flags(anchor.tick, start),
                Some(anchor.tick)
            );
            let plan = physics
                .apply_correction(
                    crate::movement::PhysicsAnchor {
                        network_position: anchor.position,
                        tick: anchor.tick,
                        on_ground: false,
                        velocity: Some(anchor.velocity),
                    },
                    crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                    &OpenWorld,
                )
                .unwrap();
            assert_eq!(plan.replayed_samples.len(), 1);
            assert_eq!(
                plan.replayed_samples[0].processed.mode,
                sim::MovementMode::Walking
            );
        }
        physics
    }

    #[test]
    fn replayed_glide_start_and_immediate_stop_report_standing_height() {
        let physics = stopped_glide(true);
        assert_eq!(
            physics.prediction_sync_size(),
            Some([sim::PLAYER_WIDTH as f32, sim::PLAYER_HEIGHT as f32])
        );
    }

    #[test]
    fn replayed_glide_start_and_immediate_stop_match_live_sync_state() {
        assert_eq!(
            stopped_glide(true).posture.sync_state,
            stopped_glide(false).posture.sync_state
        );
    }

    #[test]
    fn a_future_server_pose_keeps_the_size_of_the_intervening_local_stop() {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.5, 72.0, 0.5], 100, false);
        let anchor = physics
            .advance(
                simulation_clock::TICK_DURATION,
                MovementInput::default(),
                &OpenWorld,
            )
            .samples
            .remove(0);
        physics.apply_server_movement_flags(
            anchor.tick,
            client_world::MovementFlagUpdate {
                gliding: Some(true),
                ..Default::default()
            },
        );
        let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
        dimensions.record(
            &protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::Height.wire_value(),
                value: protocol::ActorMetadataValue::Float(0.7),
            },
            1,
        );
        physics.note_server_dimensions(dimensions);
        physics.advance(
            simulation_clock::TICK_DURATION,
            MovementInput::default(),
            &OpenWorld,
        );
        assert_eq!(
            physics.prediction_sync_size().unwrap()[1],
            sim::PLAYER_HEIGHT as f32
        );
        physics.apply_server_movement_flags(
            physics.state().unwrap().tick + 1,
            client_world::MovementFlagUpdate {
                spinning: Some(true),
                ..Default::default()
            },
        );
        let live = physics.posture.sync_state;
        assert_eq!(live.body_height(), Some((sim::PLAYER_HEIGHT as f32).into()));
        // The replayed tick meets the spin, so its glide stop sizes the body lying down.
        let replayed = SyncState {
            size: Some([sim::PLAYER_WIDTH as f32; 2]),
            body: Some([sim::PLAYER_WIDTH as f32; 2]),
            ..live
        };
        physics
            .apply_correction(
                crate::movement::PhysicsAnchor {
                    network_position: anchor.position,
                    tick: anchor.tick,
                    on_ground: false,
                    velocity: Some(anchor.velocity),
                },
                crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                &OpenWorld,
            )
            .unwrap();
        assert_eq!(physics.posture.sync_state, replayed);
    }

    #[test]
    fn pending_dimensions_keep_their_order_with_retained_and_future_resizes() {
        for retained in [false, true] {
            for dimensions_first in [false, true] {
                let mut physics = stopped_glide(false);
                let anchor = physics.sample_at(101).unwrap().clone();
                let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
                dimensions.record(
                    &protocol::ActorMetadata {
                        key: protocol_ids::ActorDataKey::Height.wire_value(),
                        value: protocol::ActorMetadataValue::Float(0.7),
                    },
                    2,
                );
                if dimensions_first {
                    physics.note_server_dimensions(dimensions);
                }
                physics.apply_server_movement_flags(
                    if retained {
                        anchor.tick
                    } else {
                        physics.state().unwrap().tick + 1
                    },
                    client_world::MovementFlagUpdate {
                        spinning: Some(true),
                        ..Default::default()
                    },
                );
                if !dimensions_first {
                    physics.note_server_dimensions(dimensions);
                }
                let live = physics.posture.sync_state;
                for _ in 0..2 {
                    physics
                        .apply_correction(
                            crate::movement::PhysicsAnchor {
                                network_position: anchor.position,
                                tick: anchor.tick,
                                on_ground: false,
                                velocity: Some(anchor.velocity),
                            },
                            crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                            &OpenWorld,
                        )
                        .unwrap();
                    assert_eq!(
                        physics.posture.sync_state, live,
                        "retained {retained}, dimensions first {dimensions_first}"
                    );
                }
            }
        }
    }

    #[test]
    fn pending_pose_sizes_follow_replay_copy_back_and_newer_dimensions() {
        for stamped in [false, true] {
            for spinning in [false, true] {
                let mut physics = stopped_glide(false);
                let anchor = physics.sample_at(101).unwrap().clone();
                physics.apply_server_movement_flags(
                    if stamped {
                        physics.state().unwrap().tick
                    } else {
                        0
                    },
                    client_world::MovementFlagUpdate {
                        gliding: (!spinning).then_some(true),
                        spinning: spinning.then_some(true),
                        ..Default::default()
                    },
                );
                let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
                dimensions.record(
                    &protocol::ActorMetadata {
                        key: protocol_ids::ActorDataKey::Width.wire_value(),
                        value: protocol::ActorMetadataValue::Float(0.8),
                    },
                    2,
                );
                physics.note_server_dimensions(dimensions);
                physics
                    .apply_correction(
                        crate::movement::PhysicsAnchor {
                            network_position: anchor.position,
                            tick: anchor.tick,
                            on_ground: false,
                            velocity: Some(anchor.velocity),
                        },
                        crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                        &OpenWorld,
                    )
                    .unwrap();
                assert_eq!(physics.prediction_sync_flags().gliding, Some(false));
                assert_eq!(physics.prediction_sync_flags().spinning, Some(false));
                assert_eq!(
                    physics.prediction_sync_size(),
                    Some([0.8, sim::PLAYER_HEIGHT as f32])
                );
                if !stamped {
                    let anchor = physics.sample_at(102).unwrap().clone();
                    physics.advance(
                        simulation_clock::TICK_DURATION,
                        MovementInput::default(),
                        &OpenWorld,
                    );
                    let live = physics.posture.sync_state;
                    physics
                        .apply_correction(
                            crate::movement::PhysicsAnchor {
                                network_position: anchor.position,
                                tick: anchor.tick,
                                on_ground: false,
                                velocity: Some(anchor.velocity),
                            },
                            crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                            &OpenWorld,
                        )
                        .unwrap();
                    assert_eq!(physics.posture.sync_state, live);
                }
            }
        }
    }

    #[test]
    fn pose_correction_and_dimension_order_survives_replay() {
        for dimensions_first in [false, true] {
            let mut physics = LocalPhysicsController::default();
            physics.reanchor_network_position([0.5, 72.0, 0.5], 100, false);
            let anchor = physics
                .advance(
                    simulation_clock::TICK_DURATION,
                    MovementInput::default(),
                    &OpenWorld,
                )
                .samples
                .remove(0);
            let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
            dimensions.record(
                &protocol::ActorMetadata {
                    key: protocol_ids::ActorDataKey::Width.wire_value(),
                    value: protocol::ActorMetadataValue::Float(0.8),
                },
                1,
            );
            if dimensions_first {
                physics.note_server_dimensions(dimensions);
            }
            physics.apply_server_movement_flags(
                0,
                client_world::MovementFlagUpdate {
                    gliding: Some(true),
                    ..Default::default()
                },
            );
            if !dimensions_first {
                physics.note_server_dimensions(dimensions);
            }
            physics.advance_with_context(
                simulation_clock::TICK_DURATION,
                MovementInput::default(),
                PhysicsSampleContext {
                    mode_intent: ModeIntent {
                        elytra_ready: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                &OpenWorld,
            );
            let live = physics.posture.sync_state;
            assert_eq!(
                live.size,
                Some([0.8, sim::PLAYER_HEIGHT as f32]),
                "a glide the server started keeps the size"
            );
            physics
                .apply_correction(
                    crate::movement::PhysicsAnchor {
                        network_position: anchor.position,
                        tick: anchor.tick,
                        on_ground: false,
                        velocity: Some(anchor.velocity),
                    },
                    crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                    &OpenWorld,
                )
                .unwrap();
            assert_eq!(
                physics.posture.sync_state, live,
                "dimensions first: {dimensions_first}"
            );
        }
    }

    #[test]
    fn replacement_resets_every_sync_field_and_replays_as_one_write() {
        let flags = client_world::MovementFlagUpdate::default();
        let dimensions = client_world::ExplicitDimensions::for_spawn(2);
        let mut dirty = SyncState {
            flags: client_world::MovementFlagUpdate {
                moving: Some(true),
                spinning: Some(true),
                ..Default::default()
            },
            size: Some([0.9, 0.7]),
            body: Some([0.9, 0.7]),
            dimensions: client_world::ExplicitDimensions::for_spawn(1),
            last_poses: BodyPoses {
                sneaking: true,
                spinning: true,
                ..Default::default()
            },
            previous_mode: sim::MovementMode::Gliding,
            sneak_profile: sim::SneakProfile::default(),
        };
        let mut fresh = SyncState::default();
        fresh.replace_actor(flags, dimensions);
        dirty.replay_server(&[ServerWrite::Replacement(flags, dimensions)], true);
        assert_eq!(dirty, fresh);
        assert_eq!(
            dirty.size,
            Some([sim::PLAYER_WIDTH as f32, sim::PLAYER_HEIGHT as f32])
        );
    }

    #[test]
    fn moving_threshold_keeps_the_small_vertical_and_horizontal_contributions() {
        assert!(moving_between(
            Vec3::ZERO,
            Vec3::new(0.005, 0.025, 0.01870828866958618),
        ));
    }
}
