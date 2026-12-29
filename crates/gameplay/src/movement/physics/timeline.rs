//! Tick-stamped authoritative edits (motion, attributes, flags) entering the
//! rewind timeline.

use super::server_flags::FlagWrite;
use super::*;

/// Placement of a tick-stamped authoritative update on the prediction timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimelineSlot {
    /// Zero, current or future tick: applies to live state.
    Live,
    /// Retained tick: edit the following frame and replay to the present.
    Rewind(u64),
    /// Older than the retained history window.
    Stale,
}

impl LocalPhysicsController {
    /// Where an authoritative update stamped with `tick` lands on the timeline.
    ///
    /// Vanilla edits the frame after `tick` and replays when that frame is
    /// retained; zero, current and future ticks apply to live state.
    fn timeline_slot(&self, tick: u64) -> TimelineSlot {
        let Some(state) = self.state.as_ref() else {
            return TimelineSlot::Live;
        };
        if tick == 0 || tick >= state.tick {
            return TimelineSlot::Live;
        }
        if self.retains_tick(tick) {
            TimelineSlot::Rewind(tick)
        } else {
            TimelineSlot::Stale
        }
    }

    /// Whether an edit stamped `tick` rewrites retained ticks rather than only live state.
    pub(crate) fn rewrites_history(&self, tick: u64) -> bool {
        matches!(self.timeline_slot(tick), TimelineSlot::Rewind(_))
    }

    /// Whether `tick` names a retained frame a correction can edit.
    pub(in crate::movement) fn retains_tick(&self, tick: u64) -> bool {
        self.names_a_frame(tick)
            && self.retained.history.state_at(tick).is_some()
            && self.sample_at(tick).is_some()
    }

    /// Replaces the live velocity (`SetActorMotion`) and keeps a stamped replacement with the
    /// frame after its stamp, asking for a rewind. Returns the tick that rewind reaches back to
    /// when it changes a completed frame.
    ///
    /// A stamp older than every retained frame counts as the oldest one. Non-finite motion is
    /// ignored; when inactive there is no timeline to enter.
    pub fn queue_server_motion(&mut self, motion: [f32; 3], tick: u64) -> Option<u64> {
        if !motion.into_iter().all(f32::is_finite) {
            return None;
        }
        let velocity = Vec3::new(
            f64::from(motion[0]),
            f64::from(motion[1]),
            f64::from(motion[2]),
        );
        let state = self.state.as_mut()?;
        state.velocity = velocity;
        let newest = state.tick;
        self.knockback_sequence = self.knockback_sequence.saturating_add(1);
        if tick == 0 {
            return None;
        }
        let tick = tick.max(self.oldest_frame()?);
        self.record_spatial(tick, rewind::SpatialEdit::Motion(velocity), Edit::Rewinds);
        (tick < newest).then_some(tick)
    }

    /// Whether the frame after `tick` started with this very speed attribute.
    pub(crate) fn recorded_speed_matches(
        &self,
        tick: u64,
        attribute: &client_world::MovementSpeedAttribute,
    ) -> bool {
        !self.corrections.writes.attributes_unsettled()
            && self.rewrites_history(tick)
            && self
                .retained
                .controller_history
                .iter()
                .find(|frame| frame.tick == tick + 1)
                .and_then(|frame| frame.entry.speed.attribute())
                .is_some_and(|recorded| recorded.same_value(attribute))
    }

    /// Notes a changed speed attribute stamped with the newest tick or one ahead of it. The frame
    /// that is still to run keeps the former, the newest frame the latter.
    pub(crate) fn note_live_speed(&mut self, tick: u64) {
        let writes = &mut self.corrections.writes;
        match self.state.as_ref() {
            Some(state) if tick > state.tick => writes.unsettle_attributes(),
            Some(_) => writes.await_attribute(),
            None => {}
        }
    }

    /// Records a server speed edit stamped `tick` on the retained ticks after it. Attributes
    /// replace the edits their first tick kept, while effects join them.
    ///
    /// Returns the tick a replay of the edit starts from when some retained input changed. Live
    /// and stale stamps need no rewrite, as the live speed already carries the value onward.
    pub(crate) fn retime_movement_speed(
        &mut self,
        tick: u64,
        update: crate::movement::speed_authority::MovementSpeedUpdate,
    ) -> Option<u64> {
        use crate::movement::speed_authority::MovementSpeedUpdate;
        let TimelineSlot::Rewind(tick) = self.timeline_slot(tick) else {
            return None;
        };
        let mut speed = self
            .retained
            .controller_history
            .iter()
            .find(|frame| frame.tick == tick)?
            .speed;
        let mut changed = false;
        let mut unsettled = false;
        for (index, (input, frame)) in self
            .retained
            .history
            .retained_inputs_after_mut(tick)
            .zip(
                self.retained
                    .controller_history
                    .iter_mut()
                    .filter(|frame| frame.tick > tick),
            )
            .enumerate()
        {
            if index == 0 && frame.speed_updates.last() != Some(&update) {
                if matches!(update, MovementSpeedUpdate::Attribute(_)) {
                    frame.speed_updates.clear();
                    unsettled = true;
                }
                frame.speed_updates.push(update);
                changed = true;
            }
            for update in &frame.speed_updates {
                update.replay(&mut speed);
            }
            speed.adopt_server_sprinting(frame.server_sprinting);
            if frame.start_sprinting {
                speed.set_sprinting(true);
            }
            speed.set_sprinting(input.sprinting);
            let predicted = speed.prediction_speed();
            if input.movement_speed != predicted {
                input.movement_speed = predicted;
                changed = true;
            }
            frame.speed = speed;
        }
        if unsettled {
            self.corrections.writes.unsettle_attributes();
        }
        changed.then_some(tick)
    }

    /// Rewrites the modifiers of retained ticks after an `UpdateAttributes` stamped `tick`.
    /// Returns the tick to replay from when an input changed.
    pub(crate) fn retime_movement_modifiers(
        &mut self,
        tick: u64,
        modifiers: client_world::MovementModifiers,
    ) -> Option<u64> {
        let TimelineSlot::Rewind(tick) = self.timeline_slot(tick) else {
            return None;
        };
        let mut rewrite = |current: Option<f32>, lane: fn(&mut MovementInput) -> &mut _| {
            current.is_some_and(|current| {
                rewrite_server_owned(
                    self.retained.history.retained_inputs_after_mut(tick),
                    lane,
                    Some(f64::from(current)),
                )
            })
        };
        let mut changed = rewrite(modifiers.friction, |input| {
            &mut input.vertical_physics.friction_modifier
        });
        changed |= rewrite(modifiers.bounciness, |input| {
            &mut input.vertical_physics.bounciness
        });
        changed |= rewrite(modifiers.air_drag, |input| {
            &mut input.vertical_physics.air_drag_modifier
        });
        changed.then_some(tick)
    }

    /// Gives retained ticks after a `MobEffect` stamped `tick` the `live` state of `effect_id`.
    /// Returns the tick to replay from when an input changed.
    pub(crate) fn retime_effect(
        &mut self,
        tick: u64,
        effect_id: i32,
        live: sim::MovementEffects,
    ) -> Option<u64> {
        use protocol_ids::Effect;
        let tick = match self.timeline_slot(tick) {
            TimelineSlot::Live => return None,
            TimelineSlot::Rewind(tick) => tick,
            TimelineSlot::Stale => self.oldest_frame()?,
        };
        let inputs = self.retained.history.retained_inputs_after_mut(tick);
        let changed = match Effect::from_wire(effect_id)? {
            Effect::JumpBoost => rewrite_server_owned(
                inputs,
                |input| &mut input.effects.jump_boost,
                live.jump_boost,
            ),
            Effect::Levitation => rewrite_server_owned(
                inputs,
                |input| &mut input.effects.levitation,
                live.levitation,
            ),
            Effect::SlowFalling => rewrite_server_owned(
                inputs,
                |input| &mut input.effects.slow_falling,
                live.slow_falling,
            ),
            Effect::Weaving => {
                rewrite_server_owned(inputs, |input| &mut input.effects.weaving, live.weaving)
            }
            Effect::Blindness => {
                rewrite_server_owned(inputs, |input| &mut input.effects.blindness, live.blindness)
            }
            _ => false,
        };
        changed.then_some(tick)
    }

    /// Records a server boost stamped `tick`, which starts on the tick after
    /// its stamp; an unstamped or live boost starts on the next simulated tick.
    /// Returns the tick to replay from when a retained tick simulated a
    /// different boost.
    pub fn record_server_boost(
        &mut self,
        boost: crate::movement::MovementBoost,
        tick: u64,
        span: crate::movement::BoostSpan,
    ) -> Option<u64> {
        let next = self.next_boost_tick();
        let start = if tick == 0 {
            next
        } else {
            tick.saturating_add(1).min(next)
        };
        self.boosts.record_server(boost, start, span);
        self.retire_boosts();
        self.first_boost_change()
    }

    /// Predicts the glide boost of a rocket fired for the tick `start` onward;
    /// it cannot boost a tick already simulated.
    pub fn predict_rocket_boost(&mut self, start: u64) {
        self.boosts
            .predict_rocket(start.max(self.next_boost_tick()));
        self.retire_boosts();
    }

    /// Whether `boost` applies to the next simulated tick.
    pub(crate) fn boosted_now(&self, boost: crate::movement::MovementBoost) -> bool {
        self.boosted(boost, self.next_boost_tick())
    }

    /// Whether `boost` applies to the input simulated on `tick`, live or replayed.
    #[must_use]
    pub fn boosted(&self, boost: crate::movement::MovementBoost, tick: u64) -> bool {
        self.boosts.boosted(boost, tick)
    }

    /// Each retained tick after the oldest with its recorded glide lane and resulting state.
    #[cfg(test)]
    pub(in crate::movement) fn retained_glide(&self) -> Vec<(u64, bool, sim::PlayerState)> {
        let (Some(oldest), Some(newest)) = (
            self.retained.history.oldest_tick(),
            self.retained.history.newest_tick(),
        ) else {
            return Vec::new();
        };
        (oldest + 1..=newest)
            .filter_map(|tick| {
                let input = self.retained.history.input_at(tick)?;
                Some((
                    tick,
                    input.effects.glide_boost,
                    self.retained.history.state_at(tick)?.clone(),
                ))
            })
            .collect()
    }

    /// The oldest retained tick, which a full replay rewinds to.
    #[cfg(test)]
    pub(in crate::movement) fn oldest_retained_tick(&self) -> Option<u64> {
        self.oldest_frame()
    }

    fn next_boost_tick(&self) -> u64 {
        self.state.as_ref().map_or(0, |state| state.tick) + 1
    }

    /// Forgets boost intervals no replay can reach: replays simulate the ticks after the oldest retained one.
    fn retire_boosts(&mut self) {
        if let Some(oldest) = self.retained.history.oldest_tick() {
            self.boosts.forget_before(oldest + 1);
        }
    }

    /// The tick before the first retained tick whose recorded boosts differ from the boost timeline.
    fn first_boost_change(&self) -> Option<u64> {
        let oldest = self.oldest_frame()?;
        let newest = self.retained.history.newest_tick()?;
        (oldest + 1..=newest).find_map(|tick| {
            let recorded = self.retained.history.input_at(tick)?.effects;
            let mut expected = recorded;
            self.boosts.apply(tick, &mut expected);
            (expected != recorded).then_some(tick - 1)
        })
    }

    /// Rewrites the liquid speed attributes of retained ticks after an
    /// `UpdateAttributes` stamped `tick`; returns the tick to replay from when
    /// an input changed. Live and stale stamps need no rewrite.
    pub(crate) fn retime_liquid_movement_speeds(
        &mut self,
        tick: u64,
        speeds: crate::movement::speed_authority::LiquidMovementSpeeds,
    ) -> Option<u64> {
        let TimelineSlot::Rewind(tick) = self.timeline_slot(tick) else {
            return None;
        };
        let mut changed = false;
        for input in self.retained.history.retained_inputs_after_mut(tick) {
            for (field, value) in [
                (&mut input.underwater_movement_speed, speeds.underwater),
                (&mut input.lava_movement_speed, speeds.lava),
            ] {
                if value.is_some() && *field != value {
                    *field = value;
                    changed = true;
                }
            }
        }
        changed.then_some(tick)
    }

    /// Replaces the live velocity, for timeline edits whose replay failed.
    pub fn replace_live_velocity(&mut self, motion: [f32; 3]) {
        if let Some(state) = self.state.as_mut()
            && motion.into_iter().all(f32::is_finite)
        {
            state.velocity = Vec3::new(
                f64::from(motion[0]),
                f64::from(motion[1]),
                f64::from(motion[2]),
            );
        }
    }
}

/// Sprint and sneak states the live control latches adopt from the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerControlFlags {
    pub sprinting: Option<bool>,
    pub sneaking: Option<bool>,
    /// Stamp of pending posture; comparison with the completed tick identifies live authority.
    sprint_stamp: u64,
    /// The sprint a write on an earlier frame gave the live player since the last tick.
    pub(super) arrived_sprinting: Option<bool>,
}

impl LocalPhysicsController {
    /// Applies server movement flags stamped `tick` (`SetActorData`); returns
    /// the tick to replay from when retained history changed.
    ///
    /// A retained tick rewrites only the client's unchanged run after it, so a
    /// later client transition still wins; stale ticks clamp to the oldest
    /// frame as vanilla's frame correction does. Pose, spin and item-use flags
    /// follow vanilla's flag corrections (see `server_flags`).
    pub fn apply_server_movement_flags(
        &mut self,
        tick: u64,
        flags: client_world::MovementFlagUpdate,
    ) -> Option<u64> {
        let flags = self
            .waited_flags
            .map_or(flags, |waited| waited.without_echo(tick, flags));
        self.note_server_flags(client_world::MovementFlagUpdate {
            sneaking: None,
            sprinting: None,
            extended_flags: None,
            gliding: None,
            swimming: None,
            crawling: None,
            spinning: None,
            ..flags
        });
        self.state.as_ref()?;
        let retained = match self.timeline_slot(tick) {
            TimelineSlot::Live => None,
            TimelineSlot::Rewind(tick) => Some(tick),
            TimelineSlot::Stale => self.oldest_frame(),
        }
        .filter(|tick| self.state.as_ref().is_some_and(|state| *tick < state.tick));
        let climber = flags
            .extended_flags
            .is_some_and(|word| self.adopt_climber_flags(retained, word));
        let Some(tick) = retained else {
            self.adopt_live_server_flags(tick, FlagWrite::from_flags(&flags));
            let latest = self.state.as_ref()?.tick;
            let flags = client_world::MovementFlagUpdate {
                sprinting: flags
                    .sprinting
                    .filter(|sprinting| *sprinting != self.modes.sprinting()),
                ..flags
            };
            self.adopt_live_flags(flags, latest.max(tick), false);
            return None;
        };
        let anchor = *self.retained.history.input_at(tick)?;
        let mut present = client_world::MovementFlagUpdate::default();
        let mut changed = climber | self.crosses_flag_words(tick, &flags);
        changed |= self.retain_server_flags(tick, FlagWrite::from_flags(&flags));
        if let Some(immobile) = flags.immobile.filter(|value| *value != anchor.immobile) {
            let (edited, _) = rewrite_run(
                self.retained.history.retained_inputs_after_mut(tick),
                |input| input.immobile == anchor.immobile,
                |input| input.immobile = immobile,
            );
            changed |= edited;
        }
        if let Some(has_gravity) = flags.has_gravity {
            changed |= rewrite_server_owned(
                self.retained.history.retained_inputs_after_mut(tick),
                |input| &mut input.vertical_physics.has_gravity,
                has_gravity,
            );
        }
        if let Some(uniform) = flags.uniform_air_drag {
            changed |= rewrite_server_owned(
                self.retained.history.retained_inputs_after_mut(tick),
                |input| &mut input.vertical_physics.uniform_air_drag,
                uniform,
            );
        }
        if let Some(legacy) = flags.legacy_friction {
            changed |= rewrite_server_owned(
                self.retained.history.retained_inputs_after_mut(tick),
                |input| &mut input.vertical_physics.legacy_friction,
                legacy,
            );
        }
        if let Some(push) = flags.push_towards_closest_space {
            changed |= rewrite_server_owned(
                self.retained.history.retained_inputs_after_mut(tick),
                |input| &mut input.push_towards_closest_space,
                push,
            );
        }
        if let Some(sprinting) = flags.sprinting
            && self.store_server_sprint(tick, sprinting)
        {
            changed = true;
            present.sprinting = Some(sprinting);
        }
        if pose_flag_controls_sneak(anchor.mode)
            && let Some(sneaking) = flags.sneaking.filter(|value| *value != anchor.sneaking)
        {
            let (edited, reached) = rewrite_run(
                self.retained.history.retained_inputs_after_mut(tick),
                |input| pose_flag_controls_sneak(input.mode) && input.sneaking == anchor.sneaking,
                |input| input.sneaking = sneaking,
            );
            changed |= edited;
            present.sneaking = reached.then_some(sneaking);
        }
        // A write that changes the live sprint also stays with the frame it arrived before.
        self.posture.live_posture.arrived_sprinting = present
            .sprinting
            .filter(|sprinting| *sprinting != self.modes.sprinting())
            .or(self.posture.live_posture.arrived_sprinting);
        self.adopt_live_flags(present, tick, true);
        changed.then_some(tick)
    }

    /// Whether vanilla counts these flags as a change of the frame after `tick` for what the
    /// word they leave out holds there. It compares each word with the other one cleared.
    fn crosses_flag_words(&self, tick: u64, flags: &client_world::MovementFlagUpdate) -> bool {
        let Some(frame) = self
            .retained
            .controller_history
            .iter()
            .find(|frame| frame.tick == tick + 1)
        else {
            return false;
        };
        let modes = &frame.entry.modes;
        let poses = modes.pose_flags();
        let first = [
            flags.sneaking,
            flags.sprinting,
            flags.using_item,
            flags.gliding,
            flags.swimming,
            flags.spinning,
        ]
        .iter()
        .any(Option::is_some);
        (flags.extended_flags.is_some()
            && (frame.snapshot_sprinting
                || modes.sneaking()
                || poses.gliding
                || poses.swimming
                || frame.flags.pose_entry.using_item()
                || frame.entry.state.spin_attack_ticks.is_some()))
            || (first
                && (poses.crawling
                    || frame
                        .entry
                        .climber
                        .is_some_and(|climber| climber != ClimberFlags::default())))
    }

    /// Stores a sprint write stamped `tick` on the frame after it, where a rewind repeats it,
    /// and reports whether it changes that frame.
    ///
    /// Vanilla writes a flag only where it differs from what the following frame started
    /// with, so a sprint the client itself started or ended by then stays the client's.
    fn store_server_sprint(&mut self, tick: u64, sprinting: bool) -> bool {
        let Some(frame) = self
            .retained
            .controller_history
            .iter_mut()
            .find(|frame| frame.tick == tick + 1)
        else {
            return false;
        };
        if frame.snapshot_sprinting == sprinting {
            return false;
        }
        frame.server_sprinting = Some(sprinting);
        true
    }

    /// Returns only genuine live metadata awaiting a completed tick, excluding replay handoffs.
    pub(in crate::movement) fn unrecorded_live_sprinting(&self) -> Option<bool> {
        self.posture.live_posture.sprinting.filter(|_| {
            self.state
                .as_ref()
                .is_some_and(|state| self.posture.live_posture.sprint_stamp >= state.tick)
        })
    }

    /// Publishes changed replay controls without creating another server write.
    pub(super) fn settle_rewound_sprint(&mut self, previous: Option<bool>) {
        self.posture.live_posture.arrived_sprinting = None;
        if let Some(sprinting) = self.unrecorded_live_sprinting() {
            self.modes
                .restore_controls(sprinting, self.modes.sneaking());
        } else {
            self.posture.live_posture.sprinting = None;
            // A delayed handoff is already retained at its original input boundary.
            for write in &mut self.posture.sync_pending {
                match write {
                    posture::ServerWrite::Flags(flags) | posture::ServerWrite::Controls(flags) => {
                        flags.sprinting = None;
                    }
                    _ => {}
                }
            }
        }
        let sprinting = self.modes.sprinting();
        if previous.is_some_and(|previous| previous != sprinting) {
            self.posture
                .server_control_flags
                .get_or_insert_default()
                .sprinting = Some(sprinting);
        }
        let Some(pending) = &mut self.posture.server_control_flags else {
            return;
        };
        if pending.sprinting != Some(sprinting) {
            pending.sprinting = None;
        }
    }

    /// Takes the sprint/sneak states the control latches must adopt.
    pub fn take_server_control_flags(&mut self) -> Option<ServerControlFlags> {
        self.posture.server_control_flags.take()
    }

    /// Adopts flags stamped `stamp` into the live latches, in arrival order.
    pub(super) fn adopt_live_flags(
        &mut self,
        flags: client_world::MovementFlagUpdate,
        stamp: u64,
        rewound: bool,
    ) {
        let flags = client_world::MovementFlagUpdate {
            sneaking: flags.sneaking,
            sprinting: flags.sprinting,
            ..Default::default()
        };
        self.modes.adopt_actor_flags(flags);
        if let Some(sprinting) = flags.sprinting {
            self.hold_sprinting(sprinting);
        }
        self.posture
            .sync_pending
            .push(posture::ServerWrite::Controls(
                client_world::MovementFlagUpdate {
                    sprinting: if rewound { None } else { flags.sprinting },
                    ..flags
                },
            ));
        if flags.sprinting.is_none() && flags.sneaking.is_none() {
            return;
        }
        self.note_server_flags(client_world::MovementFlagUpdate {
            sneaking: flags.sneaking,
            sprinting: flags.sprinting,
            ..Default::default()
        });
        self.posture.live_posture.sprinting =
            flags.sprinting.or(self.posture.live_posture.sprinting);
        self.posture.live_posture.sneaking = flags.sneaking.or(self.posture.live_posture.sneaking);
        if flags.sprinting.is_some() {
            self.posture.live_posture.sprint_stamp = stamp;
        }
        // In flight the sneak control descends, so the actor's sneak flag must not end it.
        let sneaking = flags
            .sneaking
            .filter(|_| self.modes.mode() != sim::MovementMode::Flying);
        if flags.sprinting.is_none() && sneaking.is_none() {
            return;
        }
        let pending = self.posture.server_control_flags.get_or_insert_default();
        pending.sprinting = flags.sprinting.or(pending.sprinting);
        pending.sneaking = sneaking.or(pending.sneaking);
    }
}

/// Crouch metadata owns the sneak pose; in flight the same input lane is a held descent request.
fn pose_flag_controls_sneak(mode: sim::MovementMode) -> bool {
    mode != sim::MovementMode::Flying
}

/// Edits the leading run of inputs still matching `unchanged`; returns whether
/// anything changed and whether the run reached the newest input.
fn rewrite_run<'a>(
    inputs: impl Iterator<Item = &'a mut MovementInput>,
    unchanged: impl Fn(&MovementInput) -> bool,
    edit: impl Fn(&mut MovementInput),
) -> (bool, bool) {
    let mut edited = false;
    for input in inputs {
        if !unchanged(input) {
            return (edited, false);
        }
        edit(input);
        edited = true;
    }
    (edited, true)
}

/// Sets a value only the server authors on every input after the stamp; the
/// latest update wins there, even over an earlier one with the same stamp.
fn rewrite_server_owned<'a, T: PartialEq + Copy + 'a>(
    inputs: impl Iterator<Item = &'a mut MovementInput>,
    field: fn(&mut MovementInput) -> &mut T,
    value: T,
) -> bool {
    let mut changed = false;
    for input in inputs {
        let slot = field(input);
        changed |= *slot != value;
        *slot = value;
    }
    changed
}
