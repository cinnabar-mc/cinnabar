//! Off-hand write epochs and the level's experimental off-hand rules.

/// What the ledger tracks about the off-hand cell besides its stack.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct OffhandState {
    /// `None` until the server first states the cell.
    revision: Option<u64>,
    /// Whether the current level enables the Offhand Parity experiment.
    parity: bool,
}

impl OffhandState {
    /// The authoritative write epoch, once the cell is known.
    pub(super) const fn revision(&self) -> Option<u64> {
        self.revision
    }

    /// Advances the epoch for a server write, even one with identical bytes.
    pub(super) fn note_write(&mut self) {
        self.revision = Some(self.revision.unwrap_or_default().wrapping_add(1));
    }

    /// Whether ordinary items may enter and be used from the off-hand.
    pub(super) const fn parity(&self) -> bool {
        self.parity
    }

    /// Replaces the level's experiment setting.
    pub(super) const fn set_parity(&mut self, enabled: bool) {
        self.parity = enabled;
    }

    /// Hides the cell's epoch, as before the server first states it.
    #[cfg(test)]
    pub(super) fn forget_revision(&mut self) {
        self.revision = None;
    }
}
