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
}

impl PendingWrites {
    /// Hands the frame that just completed the writes that waited for it, and whether it has any.
    pub(super) fn complete_frame(&mut self) -> (Vec<SpatialEdit>, bool) {
        let asked = self.next.take();
        self.due |= asked == Some(Edit::Rewinds);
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

    /// Whether the next frame must stay retained for a rewind of its own.
    pub(super) fn holds_next_frame(&self) -> bool {
        self.next.is_some()
    }

    /// Drops the writes of discarded frames. Actor data belongs to the live actor and stays.
    pub(super) fn forget_frames(&mut self) {
        *self = Self {
            actor_data: std::mem::take(&mut self.actor_data),
            ..Self::default()
        };
    }
}

impl LocalPhysicsController {
    /// The oldest tick a stamped write can name.
    pub(super) fn oldest_frame(&self) -> Option<u64> {
        self.retained
            .controller_history
            .front()
            .map(|frame| frame.tick)
    }

    /// Whether `tick` names a retained frame or one still to come.
    pub(in crate::movement) fn names_a_frame(&self, tick: u64) -> bool {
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
            writes.push(write);
        } else if self.oldest_frame().is_some() {
            self.corrections.writes.next_spatial.push(write);
        }
        self.note_edit(tick, edit);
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
    /// started from, or the live player before that frame has run.
    pub(in crate::movement) fn state_after(&self, tick: u64) -> Option<&PlayerState> {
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
        self.retained
            .controller_history
            .iter()
            .find(|frame| frame.edited)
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

    pub(in crate::movement) fn take_actor_data(&mut self) -> Vec<ActorData> {
        std::mem::take(&mut self.corrections.writes.actor_data)
    }

    /// Where the newest position write left the player, for a rewind that cannot replay to it.
    pub(in crate::movement) fn latest_position_write(&self) -> Option<PhysicsAnchor> {
        fn follow(latest: &mut Option<PhysicsAnchor>, writes: &[SpatialEdit]) {
            for write in writes {
                match *write {
                    SpatialEdit::Correction(anchor) => *latest = Some(anchor),
                    SpatialEdit::Teleport(update) => *latest = Some(update.anchor()),
                    SpatialEdit::Motion(velocity) => {
                        if let Some(anchor) = latest {
                            let axes = [velocity.x, velocity.y, velocity.z];
                            anchor.velocity = Some(axes.map(|axis| axis as f32));
                        }
                    }
                }
            }
        }
        fn place(
            latest: &mut Option<PhysicsAnchor>,
            placed: Option<actor_move::ActorPositionUpdate>,
            on_ground: Option<bool>,
        ) {
            if let Some(placed) = placed {
                *latest = Some(placed.anchor());
            }
            if let (Some(on_ground), Some(anchor)) = (on_ground, latest) {
                anchor.on_ground = on_ground;
            }
        }
        let mut latest = None;
        for frame in &self.retained.controller_history {
            follow(&mut latest, &frame.spatial);
            place(&mut latest, frame.actor_position, frame.server_ground);
            follow(&mut latest, &frame.overtaking);
        }
        let pending = &self.corrections;
        follow(&mut latest, &pending.writes.next_spatial);
        place(
            &mut latest,
            pending.actor_position_pending,
            pending.server_ground_pending,
        );
        latest
    }
}
