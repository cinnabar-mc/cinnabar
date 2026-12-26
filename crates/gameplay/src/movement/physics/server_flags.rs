//! Server pose, Riptide spin and item-use flags, modelled on vanilla's actor
//! flag component and its frame corrections.
//!
//! Every completed tick captures the flag word it started with. A server write
//! stamped at a retained tick becomes a correction of the following frame: the
//! bits that differ from that frame's capture, applied to the live state at
//! once. Those changed bits request replay from the stamp, and apply again
//! whenever replay passes the frame. Replay keeps the capture of
//! the frame it starts from and refreshes every later capture from the replayed
//! state before re-applying that frame's corrections; the replayed word then
//! replaces the live one, as vanilla copies every client-owned flag back. A
//! write stamped at the current tick is queued for the next frame's capture, one
//! stamped at a future tick joins the current frame's corrections, and an
//! unstamped write only changes the live word. Pose rules then continue or end
//! a pose and the spin runs its lifetime. The item-use bit is retained the same
//! way and handed to the item-use owner through
//! [`LocalPhysicsController::take_server_using_item`]. Flag writes are not
//! start or stop actions, so each input reports edges relative to the word its
//! tick started with.

use super::*;

/// Packed positions of the independent pose flags.
const POSES: [sim::MovementMode; 3] = [
    sim::MovementMode::Gliding,
    sim::MovementMode::Swimming,
    sim::MovementMode::Crawling,
];
/// The crawl bit, which the protocol carries in its extended flag word.
const CRAWLING: u8 = 1 << 2;
/// Flag word bits after the three pose bits, which follow [`POSES`].
const SPINNING: u8 = 1 << POSES.len();
const USING_ITEM: u8 = SPINNING << 1;

/// The client-owned bits of the actor flag word: glide, swim and crawl poses,
/// the Riptide spin (`DamageNearbyMobs`) and item use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FlagWord(u8);

impl FlagWord {
    /// The word the local state forms.
    pub(super) fn capture(
        poses: super::super::PoseFlags,
        spinning: bool,
        using_item: bool,
    ) -> Self {
        let pose = POSES.iter().enumerate().fold(0, |bits, (index, mode)| {
            bits | if poses.has(*mode) { 1 << index } else { 0 }
        });
        Self(pose | if spinning { SPINNING } else { 0 } | if using_item { USING_ITEM } else { 0 })
    }

    /// Whether the selected bit is set in this word.
    fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    /// Replaces only the item-use bit while retaining the other captured flags.
    pub(super) fn with_using_item(self, using: bool) -> Self {
        Self((self.0 & !USING_ITEM) | if using { USING_ITEM } else { 0 })
    }

    /// Whether the captured word carries item use.
    pub(super) fn using_item(self) -> bool {
        self.has(USING_ITEM)
    }
}

/// The bits one server write carried, and their values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FlagWrite {
    present: u8,
    value: u8,
}

impl FlagWrite {
    /// Packs only the pose, spin and item-use fields supplied by this server update.
    pub(super) fn from_flags(flags: &client_world::MovementFlagUpdate) -> Self {
        let mut write = Self::default();
        for (bit, flag) in [
            (1, flags.gliding),
            (1 << 1, flags.swimming),
            (CRAWLING, flags.crawling),
            (SPINNING, flags.spinning),
            (USING_ITEM, flags.using_item),
        ] {
            if let Some(set) = flag {
                write.present |= bit;
                write.value |= if set { bit } else { 0 };
            }
        }
        write
    }
}

/// Bits a server write changes and their values. Vanilla applies these
/// selected flags only where the write differs from the word it compares with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FlagCorrection {
    mask: u8,
    value: u8,
}

impl FlagCorrection {
    /// Returns only the pose and spin bits changed by this correction.
    pub(super) fn flags(self) -> client_world::MovementFlagUpdate {
        let flag = |bit| (self.mask & bit != 0).then_some(self.value & bit != 0);
        client_world::MovementFlagUpdate {
            gliding: flag(1),
            swimming: flag(1 << 1),
            crawling: flag(CRAWLING),
            spinning: flag(SPINNING),
            ..Default::default()
        }
    }

    /// The bits of `write` that differ from `base`.
    fn against(write: FlagWrite, base: FlagWord) -> Self {
        let mask = write.present & (write.value ^ base.0);
        Self {
            mask,
            value: write.value & mask,
        }
    }

    /// Separates the bits in `mask` from the others.
    fn split(self, mask: u8) -> (Self, Self) {
        let part = |mask| Self {
            mask: self.mask & mask,
            value: self.value & mask,
        };
        (part(mask), part(!mask))
    }

    /// Whether no adopted bit differs from the selected comparison word.
    fn is_empty(self) -> bool {
        self.mask == 0
    }

    /// This correction followed by `later`, whose bits win.
    fn then(self, later: Self) -> Self {
        Self {
            mask: self.mask | later.mask,
            value: (self.value & !later.mask) | later.value,
        }
    }

    /// `word` with this correction applied.
    pub(super) fn apply(self, word: FlagWord) -> FlagWord {
        FlagWord((word.0 & !self.mask) | self.value)
    }
}

/// Applies selected pose bits and updates the blend input only for a changed swim or crawl bit.
fn apply_pose(word: FlagWord, mask: u8, modes: &mut ModeTracker, state: &mut PlayerState) {
    let previous = modes.pose_flags();
    write_pose(word, mask, modes);
    let poses = modes.pose_flags();
    if previous.swimming != poses.swimming || previous.crawling != poses.crawling {
        state.swim_pose_active = poses.swim_pose();
    }
}

/// The pose half of [`apply_pose`].
fn write_pose(word: FlagWord, mask: u8, modes: &mut ModeTracker) {
    let mut poses = modes.pose_flags();
    for (index, pose) in POSES.iter().enumerate() {
        if mask & (1 << index) != 0 {
            poses.set(*pose, word.has(1 << index));
        }
    }
    modes.adopt_pose_flags(poses);
}

/// The word's spin on replayed state; a new spin counts its lifetime from
/// zero, as vanilla's post-spin counter restarts after a clear flag.
fn set_spin(state: &mut PlayerState, spinning: bool, dormant: u8) {
    if state.spin_attack_ticks.is_some() != spinning {
        state.spin_attack_ticks = spinning.then_some(dormant);
    }
}

/// Restores a frame's pose word without changing its pending blend input, then
/// applies its corrections. A started spin resumes from the saved dormant counter.
pub(super) fn impose(
    entry: FlagWord,
    correction: FlagCorrection,
    modes: &mut ModeTracker,
    state: &mut PlayerState,
    dormant: u8,
) {
    write_pose(entry, SPINNING - 1, modes);
    let word = correction.apply(entry);
    apply_pose(word, correction.mask, modes, state);
    set_spin(state, word.has(SPINNING), dormant);
}

/// Per-frame state beside the flag word: the glide counter, the swim blend
/// and its pending pose input, and the spin counter retained while its flag is clear.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct EntryCounters {
    fall_fly_ticks: u32,
    swim_amount: f32,
    /// The blend input can outlive the pose when an immobile tick ends it.
    swim_pose_active: bool,
    spin: u8,
}

impl EntryCounters {
    /// The counters `modes` and `state` hold; `dormant` is the spin counter
    /// while the spin flag is clear.
    pub(super) fn capture(modes: &ModeTracker, state: &PlayerState, dormant: u8) -> Self {
        Self {
            fall_fly_ticks: modes.fall_fly_ticks(),
            swim_amount: state.swim_amount,
            swim_pose_active: state.swim_pose_active,
            spin: state.spin_attack_ticks.unwrap_or(dormant),
        }
    }

    /// Restores these counters as the state a replay starts from, as vanilla
    /// restores the starting frame's snapshot; returns the spin counter a spin
    /// the frame's word starts resumes from.
    pub(super) fn restore(self, modes: &mut ModeTracker, state: &mut PlayerState) -> u8 {
        modes.set_glide_counter(self.fall_fly_ticks);
        state.swim_amount = self.swim_amount;
        state.swim_pose_active = self.swim_pose_active;
        if let Some(ticks) = state.spin_attack_ticks.as_mut() {
            *ticks = self.spin;
        }
        self.spin
    }
}

/// Server flag state outside the retained frames.
#[derive(Debug, Clone, Default)]
pub(super) struct ServerFlagAuthority {
    /// A correction stamped at the current or a future tick, attached to the
    /// frame of the given tick when that frame is captured.
    queued: Option<(u64, FlagCorrection)>,
    /// The tick of the local Riptide launch that started the current spin;
    /// a server spin write or the spin's end clears it.
    launched_spin: Option<u64>,
    /// Item-use bit a server write left in the live word, for the item-use
    /// owner to reconcile with on its next tick.
    pending_using_item: Option<bool>,
    /// The live word's item-use bit: the last of the tick's capture, a local
    /// start or end, and a server write.
    live_using_item: bool,
    /// An actor replacement or spectator change the item-use owner has not taken.
    /// It stops the old use before `pending_using_item` is reconciled.
    pending_item_use_stop: bool,
    /// A spin counter a live clear removed, with the tick it was cleared on.
    /// Vanilla's counter outlives its flag until a tick processes the clear.
    cleared_spin: Option<(u64, u8)>,
}

impl ServerFlagAuthority {
    /// The spin counter a live clear on `tick` removed; it still counts until
    /// a tick processes the clear.
    pub(super) fn cleared_spin_on(&self, tick: u64) -> Option<u8> {
        self.cleared_spin
            .filter(|(cleared, _)| *cleared == tick)
            .map(|(_, ticks)| ticks)
    }

    /// Saves the counter of a spin whose flag was cleared on `tick`, for a set
    /// on the same tick to resume.
    pub(super) fn save_cleared_spin(&mut self, tick: u64, ticks: u8) {
        self.cleared_spin = Some((tick, ticks));
    }

    /// The tick of the local launch that started the current spin.
    pub(super) const fn launched_spin(&self) -> Option<u64> {
        self.launched_spin
    }

    /// Retires the old actor's use before the replacement flag, including any queued player stop.
    pub(super) fn replace_actor(&mut self) {
        *self = Self {
            pending_item_use_stop: true,
            ..Self::default()
        };
    }

    /// Drops writes that belong to discarded frames while preserving live item use.
    pub(super) fn reset_history(&mut self) {
        self.queued = None;
        self.cleared_spin = None;
        self.launched_spin = None;
    }
}

/// Writes the live spin flag; a set restores a counter that a clear on the
/// same tick removed.
fn write_live_spin(state: &mut PlayerState, authority: &mut ServerFlagAuthority, spinning: bool) {
    if state.spin_attack_ticks.is_some() == spinning {
        return;
    }
    if spinning {
        state.spin_attack_ticks = Some(authority.cleared_spin_on(state.tick).unwrap_or(0));
    } else if let Some(ticks) = state.spin_attack_ticks.take() {
        authority.save_cleared_spin(state.tick, ticks);
    }
}

/// Records the counter of a spin the tick ended, which a server set before the
/// next tick resumes from.
pub(super) fn note_spin_end(
    authority: &mut ServerFlagAuthority,
    launched: bool,
    state: &PlayerState,
) {
    let dormant = state.stopped_spin_ticks();
    if dormant > 0 {
        authority.save_cleared_spin(state.tick, dormant);
    }
    // A tick's own launch starts the spin it ends with; an ended spin has none.
    if state.spin_attack_ticks.is_none() {
        authority.launched_spin = None;
    } else if launched {
        authority.launched_spin = Some(state.tick);
    }
}

/// Applies a correction's pose and spin bits to the live state whose word is
/// `live`; vanilla writes the same bits into the live actor before deciding
/// any replay. Its item-use bit reaches the item-use owner when written.
fn apply_live_correction(
    correction: FlagCorrection,
    live: FlagWord,
    modes: &mut ModeTracker,
    state: &mut PlayerState,
    authority: &mut ServerFlagAuthority,
) {
    let word = correction.apply(live);
    apply_pose(word, correction.mask, modes, state);
    if correction.mask & SPINNING != 0 {
        // The spin now follows the server, not a local launch, even when the
        // write matches the live spin.
        authority.launched_spin = None;
        write_live_spin(state, authority, word.has(SPINNING));
    }
}

/// Captures the live word a fixed tick starts with and attaches a correction
/// queued for it without applying it again, as vanilla moves queued corrections
/// into the captured frame; the
/// queue keeps it until a later tick, so a failed tick retries with it. The
/// pose and spin the tick starts from become its action baseline. Returns the
/// capture, the attached correction and the counters the tick starts with.
pub(super) fn capture_tick(
    authority: &mut ServerFlagAuthority,
    modes: &ModeTracker,
    state: &PlayerState,
    input: &mut super::super::TickInput,
) -> (FlagWord, FlagCorrection, EntryCounters) {
    let entry = FlagWord::capture(
        modes.pose_flags(),
        state.spin_attack_ticks.is_some(),
        authority.live_using_item,
    );
    let dormant = authority.cleared_spin_on(state.tick).unwrap_or(0);
    let counters = EntryCounters::capture(modes, state, dormant);
    let next = state.tick.checked_add(1);
    authority.queued = authority.queued.filter(|(tick, _)| Some(*tick) >= next);
    let correction = authority
        .queued
        .filter(|(tick, _)| Some(*tick) == next)
        .map_or_else(FlagCorrection::default, |(_, correction)| correction);
    input.server_mode = Some(modes.mode());
    input.server_sneaking.get_or_insert(modes.sneaking());
    input.server_pose_flags = Some(modes.pose_flags());
    input.server_spinning = Some(state.spin_attack_ticks.is_some());
    (entry, correction, counters)
}

impl LocalPhysicsController {
    /// The live flag word, including server writes not yet reconciled.
    pub(super) fn live_flag_word(&self) -> FlagWord {
        FlagWord::capture(
            self.modes.pose_flags(),
            self.state
                .as_ref()
                .is_some_and(|state| state.spin_attack_ticks.is_some()),
            self.posture.server_flags.live_using_item,
        )
    }

    /// Records a local item-use start (`true`) or end (`false`) in the live
    /// word, as vanilla's start and stop write the flag. Later server writes
    /// compare with it, and it supersedes a server write the item-use owner
    /// has not taken yet.
    pub fn write_local_using_item(&mut self, using: bool) {
        self.posture.server_flags.live_using_item = using;
        self.posture.server_flags.pending_using_item = None;
    }

    /// Writes the item-use bit to the live word and hands it to the item-use
    /// owner.
    pub(super) fn write_server_using_item(&mut self, using: bool) {
        self.posture.server_flags.live_using_item = using;
        self.posture.server_flags.pending_using_item = Some(using);
    }

    /// Applies a correction live and retains whether accepting it caused a resize.
    fn correct_live(&mut self, correction: FlagCorrection) -> posture::PoseWrite {
        let live = self.live_flag_word();
        if correction.mask & USING_ITEM != 0 {
            self.write_server_using_item(correction.value & USING_ITEM != 0);
        }
        let mut resized = false;
        if let Some(state) = self.state.as_mut() {
            apply_live_correction(
                correction,
                live,
                &mut self.modes,
                state,
                &mut self.posture.server_flags,
            );
            resized = self
                .posture
                .sync_state
                .accept_poses(self.modes.pose_flags(), state.spin_attack_ticks.is_some());
        }
        posture::PoseWrite {
            correction,
            resized,
        }
    }

    /// Applies a write stamped `tick` in the live slot: its difference from the
    /// live word changes the live state. A stamp at the current tick, or an
    /// earlier one without a following frame, also queues it for the next
    /// frame's capture, and a future stamp, whose frame
    /// does not exist, joins the current frame's corrections, so replay keeps
    /// it either way.
    pub(super) fn adopt_live_server_flags(&mut self, tick: u64, write: FlagWrite) {
        let correction = FlagCorrection::against(write, self.live_flag_word());
        // The item-use owner compares a live item-use write with its own use.
        if write.present & USING_ITEM != 0 {
            self.write_server_using_item(write.value & USING_ITEM != 0);
        }
        if correction.is_empty() {
            return;
        }
        let write = self.correct_live(correction);
        if tick == 0 {
            self.posture
                .sync_pending
                .push(posture::ServerWrite::LivePose(write));
            return;
        }
        let sync_write = posture::ServerWrite::PoseCorrection(write);
        let Some(current) = self.state.as_ref().map(|state| state.tick) else {
            return;
        };
        if tick > current {
            if let Some(frame) = self
                .retained
                .controller_history
                .iter_mut()
                .find(|frame| frame.tick == current)
            {
                frame.flags.pose_correction = frame.flags.pose_correction.then(correction);
            }
            // Its flag correction belongs to the completed frame, while the
            // accepted resize follows that frame and any pending dimensions.
            self.posture
                .sync_pending
                .push(posture::ServerWrite::LivePose(write));
            return;
        }
        self.posture.sync_pending.push(sync_write);
        let Some(next) = current.checked_add(1) else {
            return;
        };
        let queued = match self.posture.server_flags.queued {
            Some((queued_tick, earlier)) if queued_tick == next => earlier.then(correction),
            _ => correction,
        };
        self.posture.server_flags.queued = Some((next, queued));
    }

    /// Attaches a write stamped at retained `tick` to the following frame as
    /// the difference from that frame's capture, and applies it live. Changed
    /// adopted bits request replay from the stamp, except the extended word's,
    /// which vanilla never records in history. Without a
    /// following frame, as when a stale stamp clamps to the only retained
    /// tick, the write applies live and waits for the next capture. Returns
    /// whether a retained frame changed.
    pub(super) fn retain_server_flags(&mut self, tick: u64, write: FlagWrite) -> bool {
        let Some(index) = self
            .retained
            .controller_history
            .iter()
            .position(|frame| Some(frame.tick) == tick.checked_add(1))
        else {
            self.adopt_live_server_flags(tick, write);
            return false;
        };
        let frame = &self.retained.controller_history[index];
        let (extended, correction) =
            FlagCorrection::against(write, frame.flags.pose_entry).split(CRAWLING);
        if !extended.is_empty() {
            let write = self.correct_live(extended);
            self.posture
                .sync_pending
                .push(posture::ServerWrite::LivePose(write));
        }
        if correction.is_empty() {
            return false;
        }
        let frame = &mut self.retained.controller_history[index];
        frame.flags.pose_correction = frame.flags.pose_correction.then(correction);
        let write = self.correct_live(correction);
        self.retained.controller_history[index]
            .sync_server
            .push(posture::ServerWrite::PoseCorrection(write));
        if write.resized {
            self.posture
                .sync_pending
                .push(posture::ServerWrite::LivePose(posture::PoseWrite {
                    correction: Default::default(),
                    ..write
                }));
        }
        true
    }

    /// Copies the item-use bit replay left in the flag word to the live word
    /// and, when that changes it, hands it to the item-use owner, which
    /// reconciles with it on the next movement tick.
    pub(super) fn adopt_replayed_using_item(&mut self, using: bool) {
        if using != self.posture.server_flags.live_using_item {
            self.write_server_using_item(using);
        }
    }

    /// Discards server writes waiting for the next tick when respawn or a
    /// dimension change replaces the old life or world, and ends the old
    /// life's Riptide spin with its saved counter; the spatial snap that
    /// follows keeps flag state as it finds it.
    pub fn discard_server_flag_writes(&mut self) {
        self.posture.server_flags.queued = None;
        self.posture.server_flags.cleared_spin = None;
        self.posture.server_flags.pending_using_item = None;
        self.posture.server_flags.pending_item_use_stop = false;
        self.posture.server_flags.live_using_item = false;
        if let Some(state) = self.state.as_mut() {
            state.spin_attack_ticks = None;
        }
    }

    /// Records a game-mode change to spectator in packet order with flag
    /// writes: vanilla's change stops item use and clears the flag, superseding
    /// earlier writes, while later writes still reconcile.
    pub fn stop_item_use_for_game_mode(&mut self) {
        self.posture.server_flags.live_using_item = false;
        self.posture.server_flags.pending_using_item = None;
        self.posture.server_flags.pending_item_use_stop = true;
    }

    /// Takes a stop caused by actor replacement or game mode before its later server flag.
    pub fn take_server_item_use_stop(&mut self) -> bool {
        std::mem::take(&mut self.posture.server_flags.pending_item_use_stop)
    }

    /// The live item-use flag: the last of a server write, a local start or
    /// end, and a replay's copy-back. The correction sync reports it.
    pub const fn live_using_item(&self) -> bool {
        self.posture.server_flags.live_using_item
    }

    /// Takes the item-use bit a server write left in the live word.
    pub fn take_server_using_item(&mut self) -> Option<bool> {
        self.posture.server_flags.pending_using_item.take()
    }
}
