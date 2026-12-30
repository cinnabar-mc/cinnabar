//! Stamped server writes and the single rewind that replays them.
//!
//! A write stamped at a retained tick changes how the following frame starts. It stays with that
//! frame, so every rewind that passes the frame repeats it. A correction, an impulse or a changed
//! effect asks for a rewind, which runs before the next tick and starts from the first frame any
//! write changed since the last one. The other writes only move that start back.

use super::*;
use crate::movement::PhysicsAnchor;

/// What a stamped server write asks of the next rewind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Edit {
    /// Replayed once another write asks for a rewind.
    Noted,
    /// Asks for a rewind before the next tick.
    Rewinds,
}

/// A stamped write of the player's motion, applied when its frame starts.
#[derive(Debug, Clone, Copy)]
pub(super) enum SpatialEdit {
    /// Replaces position and ground contact, and velocity when the anchor carries one.
    Correction(PhysicsAnchor),
    /// Places the player at rest and holds the travel of the tick.
    Teleport(actor_move::ActorPositionUpdate),
    /// Replaces velocity.
    Motion(Vec3),
}

impl SpatialEdit {
    pub(super) fn apply(
        self,
        state: &mut PlayerState,
        height: &mut Option<movement_lerp::NetworkHeight>,
    ) {
        match self {
            Self::Correction(anchor) => {
                let feet = movement_lerp::NetworkHeight::new(anchor.network_position[1]);
                state.set_position(Vec3::new(
                    f64::from(anchor.network_position[0]),
                    f64::from(anchor.network_position[1] - PLAYER_NETWORK_OFFSET),
                    f64::from(anchor.network_position[2]),
                ));
                state.on_ground = anchor.on_ground;
                if let Some(velocity) = anchor.velocity {
                    state.velocity = Vec3::new(
                        f64::from(velocity[0]),
                        f64::from(velocity[1]),
                        f64::from(velocity[2]),
                    );
                }
                *height = Some(feet);
            }
            Self::Teleport(update) => {
                update.apply(state);
                *height = Some(update.height);
            }
            Self::Motion(velocity) => state.velocity = velocity,
        }
    }

    pub(super) const fn holds_travel(self) -> bool {
        matches!(self, Self::Teleport(_))
    }
}

/// The view a rewind turns its replayed ticks with.
///
/// The first replayed tick looks where it did when it ran. Each later one starts from the
/// replayed view and repeats the turn recorded before it. A tick during which a teleport
/// arrived looks where that teleport faces.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct ReplayedLook {
    /// Replayed `[yaw, pitch]` of the preceding tick.
    view: Option<[f32; 2]>,
}

impl ReplayedLook {
    /// Replaces the view `input` recorded with the one the replay reaches at its tick.
    pub(super) fn enter(
        &mut self,
        input: &mut MovementInput,
        teleported: Option<[f32; 2]>,
        turn: Option<[f32; 2]>,
    ) {
        let recorded = [input.yaw_degrees as f32, input.pitch_degrees as f32];
        let [yaw, pitch] = teleported.unwrap_or(match (self.view, turn) {
            (None, _) => recorded,
            (Some(view), None) => view,
            // Both angles wrap once more after the turn, which can round them again.
            (Some([yaw, pitch]), Some(turn)) => [
                sim::wrap_degrees(sim::wrap_degrees(yaw + turn[0])),
                sim::wrap_degrees((pitch + turn[1]).clamp(-90.0, 90.0)),
            ],
        });
        self.view = Some([yaw, pitch]);
        input.yaw_degrees = f64::from(yaw);
        input.pitch_degrees = f64::from(pitch);
    }
}

/// Actor flags and sizes that wait for the next tick, which applies them after its rewind.
#[derive(Debug, Clone, Copy)]
pub(in crate::movement) struct ActorData {
    pub tick: u64,
    pub flags: client_world::MovementFlagUpdate,
    pub dimensions: Option<client_world::ExplicitDimensions>,
}

/// Server writes no rewind has replayed yet.
#[derive(Debug, Clone, Default)]
pub(super) struct PendingWrites {
    /// Whether a write on a retained frame asks for a rewind.
    due: bool,
    /// What the writes of the frame that has not run yet ask for.
    next: Option<Edit>,
    next_spatial: Vec<SpatialEdit>,
    actor_data: Vec<ActorData>,
    /// A speed attribute joined a retained frame since the last rewind. Until the next one,
    /// vanilla takes every attribute as received instead of comparing it with its frame.
    attributes_unsettled: bool,
    /// The last tick that ran without a history of the player's own, which no write can name.
    vehicle_tick: Option<u64>,
    /// A changed speed waits for the frame that has not run yet, which unsettles the attributes
    /// once it is added. A rewind before that tick does not cover it.
    attribute_waits: bool,
    /// Live `[yaw, pitch]` of the last tick, or where the server has turned the player since.
    view: Option<[f32; 2]>,
}

impl PendingWrites {
    /// Squared degrees a turn has to exceed to be recorded.
    const RECORDED_TURN: f32 = 0.001;

    /// Records how far the player turned to the view of the tick that just completed.
    ///
    /// Vanilla subtracts the player's wrapped yaw from the camera's, which lies in `(-270, 90]`.
    /// Facing beyond 90 degrees therefore records a turn on every tick, while elsewhere camera
    /// jitter is too small to be recorded and never reaches a replay.
    pub(super) fn record_turn(&mut self, view: [f32; 2]) -> Option<[f32; 2]> {
        let before = self.view.replace(view)?;
        let turn = [
            crate::movement::camera_yaw(view[0]) - before[0],
            view[1] - before[1],
        ];
        (turn[1] * turn[1] + turn[0] * turn[0] > Self::RECORDED_TURN).then_some(turn)
    }

    /// Hands the frame that just completed the writes that waited for it, and whether it has any.
    pub(super) fn complete_frame(&mut self) -> (Vec<SpatialEdit>, bool) {
        let asked = self.next.take();
        self.due |= asked == Some(Edit::Rewinds);
        self.attributes_unsettled |= std::mem::take(&mut self.attribute_waits);
        (std::mem::take(&mut self.next_spatial), asked.is_some())
    }

    /// Whether vanilla takes an attribute as received instead of comparing it with its frame.
    pub(super) const fn attributes_unsettled(&self) -> bool {
        self.attributes_unsettled
    }

    /// Notes a speed attribute that joined a retained frame.
    pub(super) const fn unsettle_attributes(&mut self) {
        self.attributes_unsettled = true;
    }

    /// Notes a changed speed that waits for the frame that has not run yet.
    pub(super) const fn await_attribute(&mut self) {
        self.attribute_waits = true;
    }

    /// Whether the next frame must stay retained for a rewind of its own.
    pub(super) fn holds_next_frame(&self) -> bool {
        self.next.is_some()
    }

    /// How many of the newest ticks a write can name with a window of `capacity`.
    pub(super) fn addressable_ticks(&self, capacity: usize) -> usize {
        capacity.max(1 + usize::from(self.holds_next_frame()))
    }

    /// Drops the writes of discarded frames. Actor data belongs to the live actor and stays.
    pub(super) fn forget_frames(&mut self) {
        *self = Self {
            actor_data: std::mem::take(&mut self.actor_data),
            ..Self::default()
        };
    }

    /// Ends the player's history with `tick`, which stepped a vehicle the client predicts.
    ///
    /// Vanilla empties the history when the player gets on and lends it to the vehicle, so writes
    /// stamped during the ride only change the live player. Getting off starts a new history,
    /// which treats older stamps as one started by a reset does.
    pub(super) fn lend_history(&mut self, tick: u64) {
        let view = self.view;
        self.forget_frames();
        self.vehicle_tick = Some(tick);
        self.view = view;
    }

    /// Whether `tick` ran after the last one a vehicle took the history of.
    pub(super) fn follows_ride(&self, tick: u64) -> bool {
        self.vehicle_tick.is_none_or(|lent| tick > lent)
    }
}

/// Adds a write to those of its frame. A motion replaces the one right before it.
fn keep_spatial(writes: &mut Vec<SpatialEdit>, write: SpatialEdit) {
    match (writes.last_mut(), &write) {
        (Some(last @ SpatialEdit::Motion(_)), SpatialEdit::Motion(_)) => *last = write,
        _ => writes.push(write),
    }
}

impl LocalPhysicsController {
    /// How many of the newest ticks a stamped write can name.
    pub(super) fn addressable_ticks(&self) -> usize {
        self.corrections
            .writes
            .addressable_ticks(self.retained.history_capacity)
    }

    /// The oldest tick a stamped write can name. An older one may be retained, but only as the
    /// start of a rewind.
    pub(super) fn oldest_frame(&self) -> Option<u64> {
        let frames = &self.retained.controller_history;
        frames
            .iter()
            .skip(frames.len().saturating_sub(self.addressable_ticks()))
            .map(|frame| frame.tick)
            .find(|tick| self.corrections.writes.follows_ride(*tick))
    }

    /// Whether `tick` names a retained frame or one still to come.
    pub(crate) fn names_a_frame(&self, tick: u64) -> bool {
        tick != 0 && self.oldest_frame().is_some_and(|oldest| tick >= oldest)
    }

    /// Notes that a write stamped `tick` changed how the following frame starts. A stamp ahead of
    /// the newest frame changes none, but still asks for a rewind.
    pub(crate) fn note_edit(&mut self, tick: u64, edit: Edit) {
        let Some(newest) = self.state.as_ref().map(|state| state.tick) else {
            return;
        };
        if tick > newest {
            self.corrections.writes.due |= edit == Edit::Rewinds;
            return;
        }
        if let Some(frame) = self.controller_frame_mut(tick + 1) {
            frame.edited = true;
            self.corrections.writes.due |= edit == Edit::Rewinds;
        } else if self.oldest_frame().is_some() {
            let next = &mut self.corrections.writes.next;
            *next = (*next).max(Some(edit));
        }
    }

    /// [`Self::note_edit`] for a write that counts as the oldest frame's when it is older.
    pub(crate) fn note_clamped_edit(&mut self, tick: u64, edit: Edit) {
        if let Some(oldest) = self.oldest_frame() {
            self.note_edit(tick.max(oldest), edit);
        }
    }

    /// Keeps a motion write stamped `tick` with its frame and notes the edit.
    pub(super) fn record_spatial(&mut self, tick: u64, write: SpatialEdit, edit: Edit) {
        let Some(newest) = self.state.as_ref().map(|state| state.tick) else {
            return;
        };
        let overtakes = tick > newest;
        let frame = if overtakes { newest } else { tick + 1 };
        if let Some(frame) = self.controller_frame_mut(frame) {
            // Writes repeat in arrival order, except that a placement the frame started with
            // follows the writes stamped before it.
            let writes = if overtakes || !frame.overtaking.is_empty() {
                &mut frame.overtaking
            } else {
                &mut frame.spatial
            };
            frame.settled &= !matches!(write, SpatialEdit::Correction(_));
            keep_spatial(writes, write);
        } else if self.oldest_frame().is_some() {
            keep_spatial(&mut self.corrections.writes.next_spatial, write);
        }
        self.note_edit(tick, edit);
    }

    /// Turns the player to the `[yaw, pitch]` of a teleport stamped `tick`.
    ///
    /// Vanilla records the view with the tick that is current when the teleport arrives, not
    /// with the one the stamp names, and a replay of that tick already moves along it.
    pub(crate) fn note_teleport_view(&mut self, view: [f32; 2], tick: u64) {
        self.corrections.writes.view = Some(view);
        if self.names_a_frame(tick)
            && self.modes.mode() != sim::MovementMode::Riding
            && let Some(frame) = self.retained.controller_history.back_mut()
        {
            frame.teleported_view = Some(view);
        }
    }

    /// Keeps a prediction correction with the frame after its tick when it differs from what that
    /// frame started from. Returns whether it does.
    ///
    /// The live player stays where it is until the rewind. A stamp older than every retained
    /// frame is dropped, and one ahead of them joins the newest.
    pub(in crate::movement) fn record_correction(&mut self, anchor: PhysicsAnchor) -> bool {
        if !self.names_a_frame(anchor.tick)
            || self.correction_shape(
                anchor.network_position,
                anchor.tick,
                anchor.on_ground,
                anchor.velocity,
            ) == crate::movement::CorrectionShape::Confirmed
        {
            return false;
        }
        self.record_spatial(anchor.tick, SpatialEdit::Correction(anchor), Edit::Rewinds);
        true
    }

    /// The player after `tick` as vanilla compares a correction with it: what the following frame
    /// started from, or the live player before that frame has run. `None` for every tick up to
    /// the last one of a predicted ride, also while it goes on.
    pub(in crate::movement) fn state_after(&self, tick: u64) -> Option<&PlayerState> {
        if !self.corrections.writes.follows_ride(tick) {
            return None;
        }
        self.recorded_after(tick)
    }

    /// [`Self::state_after`] for any recorded tick, also one whose history a vehicle took. It can
    /// confirm a correction, but no replay starts from it.
    pub(in crate::movement) fn recorded_after(&self, tick: u64) -> Option<&PlayerState> {
        let following = self
            .retained
            .controller_history
            .iter()
            .find(|frame| Some(frame.tick) == tick.checked_add(1));
        match following {
            Some(frame) => Some(&frame.entry.state),
            None => self.state.as_ref().filter(|state| state.tick == tick),
        }
    }

    /// Whether a write on a retained frame already asks for a rewind.
    pub(in crate::movement) fn rewind_is_due(&self) -> bool {
        self.corrections.writes.due
    }

    /// Whether the next tick to complete brings a rewind before the one after it.
    pub(in crate::movement) fn next_tick_rewinds(&self) -> bool {
        self.corrections.writes.next == Some(Edit::Rewinds)
    }

    /// The tick before the first frame changed since the last rewind.
    fn first_edit(&self) -> Option<u64> {
        let oldest = self.oldest_frame()?;
        self.retained
            .controller_history
            .iter()
            .find(|frame| frame.edited && frame.tick >= oldest)
            .and_then(|frame| frame.tick.checked_sub(1))
    }

    /// The tick the rewind that is due starts from.
    pub(in crate::movement) fn due_rewind(&self) -> Option<u64> {
        self.corrections.writes.due.then(|| self.first_edit())?
    }

    /// The first edit before `tick`, which a rewind to `tick` starts from instead.
    pub(in crate::movement) fn edit_before(&self, tick: u64) -> Option<u64> {
        self.first_edit().filter(|edit| *edit < tick)
    }

    /// Leaves the edits for a later rewind when the one that is due cannot run.
    pub(in crate::movement) fn postpone_rewind(&mut self) {
        self.corrections.writes.due = false;
    }

    /// Clears what the rewind that just replayed every edited frame has covered.
    pub(super) fn finish_rewind(&mut self) {
        self.corrections.writes.due = false;
        self.corrections.writes.attributes_unsettled = false;
        for frame in &mut self.retained.controller_history {
            frame.edited = false;
            frame.settled = true;
        }
    }

    /// Queues the actor flags and sizes of one packet for the next tick.
    pub(crate) fn defer_actor_data(
        &mut self,
        tick: u64,
        flags: client_world::MovementFlagUpdate,
        dimensions: Option<client_world::ExplicitDimensions>,
    ) {
        self.corrections.writes.actor_data.push(ActorData {
            tick,
            flags,
            dimensions,
        });
    }

    /// Applies the queued actor flags and sizes in the order they arrived.
    pub(in crate::movement) fn apply_actor_data(&mut self) {
        for data in self.take_actor_data() {
            if let Some(edited) = self.apply_server_movement_flags(data.tick, data.flags) {
                self.note_edit(edited, Edit::Noted);
            }
            if let Some(dimensions) = data.dimensions {
                self.note_server_dimensions(dimensions);
            }
        }
    }

    pub(super) fn take_actor_data(&mut self) -> Vec<ActorData> {
        std::mem::take(&mut self.corrections.writes.actor_data)
    }

    /// Discards the queued data of an actor that was replaced.
    pub(super) fn discard_actor_data(&mut self) {
        self.corrections.writes.actor_data.clear();
    }

    /// Lets a stop of item use supersede the queued flags that arrived before it.
    pub(super) fn supersede_queued_item_use(&mut self) {
        for data in &mut self.corrections.writes.actor_data {
            data.flags.using_item = None;
        }
    }

    /// Where the newest position write left the player, for a rewind that cannot replay to it.
    /// `None` if no correction waits for one, as every other write moved the live player when it
    /// arrived, or if an earlier rewind already covered the newest. Writes from before the player
    /// got off a vehicle do not count.
    /// A placement keeps the velocity of the motion write before it.
    pub(in crate::movement) fn latest_position_write(&self) -> Option<PhysicsAnchor> {
        /// The newest position write and the velocity the player has after it.
        #[derive(Default)]
        struct Written {
            anchor: Option<PhysicsAnchor>,
            velocity: Option<[f32; 3]>,
            /// Whether the frame being read wrote the anchor.
            renewed: bool,
        }
        fn follow(latest: &mut Written, writes: &[SpatialEdit]) {
            for write in writes {
                let anchor = match *write {
                    SpatialEdit::Correction(anchor) => anchor,
                    SpatialEdit::Teleport(update) => update.anchor(),
                    SpatialEdit::Motion(velocity) => {
                        let axes = [velocity.x, velocity.y, velocity.z];
                        latest.velocity = Some(axes.map(|axis| axis as f32));
                        continue;
                    }
                };
                latest.velocity = anchor.velocity.or(latest.velocity);
                latest.anchor = Some(anchor);
                latest.renewed = true;
            }
        }
        fn place(latest: &mut Written, placed: Option<actor_move::ActorPositionUpdate>) {
            if let Some(placed) = placed {
                latest.anchor = Some(placed.anchor());
                latest.renewed = true;
            }
        }
        let corrects = |writes: &[SpatialEdit]| {
            writes
                .iter()
                .any(|write| matches!(write, SpatialEdit::Correction(_)))
        };
        let frames = self
            .retained
            .controller_history
            .iter()
            .filter(|frame| self.corrections.writes.follows_ride(frame.tick));
        let waiting = corrects(&self.corrections.writes.next_spatial)
            || frames.clone().any(|frame| {
                !frame.settled && (corrects(&frame.spatial) || corrects(&frame.overtaking))
            });
        if !waiting {
            return None;
        }
        let mut latest = Written::default();
        for frame in frames {
            latest.renewed = false;
            follow(&mut latest, &frame.spatial);
            place(&mut latest, frame.actor_position);
            follow(&mut latest, &frame.overtaking);
            if latest.renewed && frame.settled {
                latest.anchor = None;
            }
        }
        let pending = &self.corrections;
        follow(&mut latest, &pending.writes.next_spatial);
        place(&mut latest, pending.actor_position_pending);
        let mut anchor = latest.anchor?;
        anchor.velocity = latest.velocity;
        Some(anchor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Motion writes are absolute, so a run of them keeps only the last.
    #[test]
    fn a_run_of_motions_keeps_the_last() {
        let mut writes = Vec::new();
        for speed in 0..1_000 {
            keep_spatial(
                &mut writes,
                SpatialEdit::Motion(Vec3::new(f64::from(speed), 0.0, 0.0)),
            );
        }
        assert!(
            matches!(writes[..], [SpatialEdit::Motion(motion)] if motion.x == 999.0),
            "{writes:?}"
        );
    }

    fn replayed(views: &[[f32; 2]]) -> Vec<[f32; 2]> {
        let mut writes = PendingWrites::default();
        let mut look = ReplayedLook::default();
        views
            .iter()
            .map(|&[yaw, pitch]| {
                let turn = writes.record_turn([yaw, pitch]);
                let mut input = MovementInput {
                    yaw_degrees: f64::from(yaw),
                    pitch_degrees: f64::from(pitch),
                    ..MovementInput::default()
                };
                look.enter(&mut input, None, turn);
                [input.yaw_degrees as f32, input.pitch_degrees as f32]
            })
            .collect()
    }

    #[test]
    fn a_replay_keeps_its_first_view_through_turns_too_small_to_record() {
        let jitter = [
            [-31.003_433, 15.0],
            [-31.003_418, 15.0],
            [-31.003_448, 15.02],
            [-31.003_433, 15.0],
        ];
        assert_eq!(replayed(&jitter), [[-31.003_433, 15.0]; 4]);
    }

    #[test]
    fn a_replay_repeats_recorded_turns_from_its_own_view() {
        // The second tick drifts by less than a recorded turn, so the replay stays
        // that far behind while it repeats the two turns that follow.
        let views = [[10.0, 0.0], [10.02, 0.0], [12.02, -5.0], [14.02, -5.0]];
        let second = 10.0 + (12.02_f32 - 10.02);
        assert_eq!(
            replayed(&views),
            [
                [10.0, 0.0],
                [10.0, 0.0],
                [second, -5.0],
                [second + (14.02_f32 - 12.02), -5.0]
            ]
        );
    }

    #[test]
    fn a_replay_follows_camera_jitter_beyond_a_quarter_turn() {
        let views = [[143.700_01, 0.0], [143.695_68, 0.0], [143.695_7, 0.0]];
        let turned = replayed(&views);
        for (turned, recorded) in turned.iter().zip(views) {
            assert!((turned[0] - recorded[0]).abs() < 3.1e-5, "{turned:?}");
        }
        assert!(turned[1][0] < 143.697);
    }

    #[test]
    fn a_replayed_turn_stops_pitch_at_straight_down() {
        let down = replayed(&[[0.0, 89.0], [0.0, 89.02], [0.0, 95.0]]);
        assert_eq!(down[2], [0.0, 90.0]);
    }
}
