//! Server climber writes move from pending state to the input frame that consumes them.

use super::*;

/// Changed climber bits, composed in arrival order without replacing untouched contact.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ClimberWrite {
    word: u64,
    mask: u64,
}

impl ClimberWrite {
    /// Combines accepted edits, allowing a later clear to replace an earlier set.
    pub(super) fn merge(&mut self, update: Self) {
        self.word = (self.word & !update.mask) | (update.word & update.mask);
        self.mask |= update.mask;
    }

    /// Overlays the supplied bits on the flags captured before local input.
    pub(super) fn apply_flags(self, flags: Option<ClimberFlags>) -> Option<ClimberFlags> {
        let word = flags.unwrap_or_default().word();
        if self.mask == 0 {
            flags
        } else {
            Some(ClimberFlags::from_word(
                (word & !self.mask) | (self.word & self.mask),
            ))
        }
    }

    /// Applies changed contact bits without replacing unrelated replayed contact.
    pub(super) fn apply(self, state: &mut PlayerState) {
        if self.mask != 0 {
            ClimberFlags::from_word(self.word).apply(state, self.mask);
        }
    }
}

impl LocalPhysicsController {
    /// Replaces live contact and unconsumed writes when ordered authority starts a new actor.
    pub(super) fn replace_climber_authority(&mut self, flags: client_world::MovementFlagUpdate) {
        let word = flags.extended_flags.unwrap_or(0);
        let write = ClimberWrite {
            word,
            mask: ClimberFlags::mask(),
        };
        self.posture.live_climber = Some(ClimberFlags::from_word(word));
        self.posture.pending_climber = write;
        if let Some(state) = self.state.as_mut() {
            write.apply(state);
        }
    }

    /// Adopts the climber bits by which `word` differs from what the frame after `stamp` started
    /// with, or from the live flags without one, and keeps them with that frame. Returns whether
    /// a retained frame changed.
    pub(super) fn adopt_climber_flags(&mut self, stamp: Option<u64>, word: u64) -> bool {
        let Some(state) = self.state.as_mut() else {
            return false;
        };
        let live = self.posture.live_climber.unwrap_or_default().word();
        let frame = stamp.and_then(|stamp| {
            self.retained
                .controller_history
                .iter_mut()
                .find(|frame| frame.tick == stamp + 1)
        });
        let baseline = frame
            .as_ref()
            .map_or(live, |frame| frame.entry.climber.unwrap_or_default().word());
        let write = ClimberWrite {
            word,
            mask: (baseline ^ word) & ClimberFlags::mask(),
        };
        self.posture.live_climber = write.apply_flags(Some(ClimberFlags::from_word(live)));
        write.apply(state);
        if let Some(frame) = frame {
            frame.flags.climber_write.merge(write);
            write.mask != 0
        } else {
            self.posture.pending_climber.merge(write);
            false
        }
    }
}
