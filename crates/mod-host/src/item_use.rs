use super::{MAX_IMPORT_WRITES, State, cinnabar};
use anyhow::{Result, bail};

/// Per-frame and retained item-use policies staged inside callbacks and committed on success.
#[derive(Default)]
pub(super) struct ItemUsePolicy {
    pending_pulse: bool,
    pending_skip_use_delay: Option<bool>,
    writes: u32,
    /// The current frame's committed pulse, read before the action filter runs.
    pub pulse: bool,
    /// Retained opt-in bypass for client-side air-use rearm, attack holdoff, and block repeat delays.
    pub skip_use_delay: bool,
}

impl ItemUsePolicy {
    /// Starts a frame transaction preserving the committed retained use-delay policy.
    pub fn transaction(&self) -> Self {
        Self {
            skip_use_delay: self.skip_use_delay,
            ..Default::default()
        }
    }

    /// Resets transient callback staging while retaining `skip_use_delay`.
    pub fn begin_callback(&mut self) {
        self.writes = 0;
        self.pending_skip_use_delay = None;
    }

    /// Clears single-frame pulses without forgetting the retained use-delay policy.
    pub fn begin_frame(&mut self) {
        self.pending_pulse = false;
        self.pending_skip_use_delay = None;
        self.writes = 0;
        self.pulse = false;
    }

    /// Drops failed staged writes while leaving committed policies intact.
    pub fn rollback(&mut self) {
        self.pending_pulse = false;
        self.pending_skip_use_delay = None;
        self.writes = 0;
    }

    /// Adopts a retained `skip-use-delay` change staged during an off-current-frame callback.
    pub fn accept_retained(&mut self, transaction: &Self) {
        if let Some(enabled) = transaction.pending_skip_use_delay {
            self.pending_skip_use_delay = Some(enabled);
        }
    }

    /// Publishes a pulse only from a callback that saw a gameplay frame.
    pub fn commit(&mut self, gameplay: bool) {
        self.pulse = std::mem::take(&mut self.pending_pulse) && gameplay;
    }

    /// Commits a staged `skip-use-delay` toggle after a successful callback.
    pub fn commit_retained(&mut self) {
        if let Some(enabled) = self.pending_skip_use_delay.take() {
            self.skip_use_delay = enabled;
        }
    }

    /// Releases both transient and retained item-use authority on quarantine or unload.
    pub fn revoke(&mut self) {
        *self = Self::default();
    }
}

impl cinnabar::extension::item_use::Host for State {
    /// Stages one use press edge while gameplay owns input and the use control is held.
    fn pulse_use(&mut self) -> Result<Result<(), String>> {
        self.item_use_policy.writes += 1;
        if self.item_use_policy.writes > MAX_IMPORT_WRITES {
            bail!("item-use import budget exhausted");
        }
        if !self.grants.item_use {
            return Ok(Err("item-use capability denied".into()));
        }
        if self.snapshot.is_none() || !self.gameplay_facts.use_held {
            return Ok(Err("use pulse requires a held current gameplay use".into()));
        }
        self.item_use_policy.pending_pulse = true;
        Ok(Ok(()))
    }

    /// Retains a client-side item/block use delay bypass across frames until cleared or revoked.
    fn set_skip_use_delay(&mut self, enabled: bool) -> Result<Result<(), String>> {
        self.item_use_policy.writes += 1;
        if self.item_use_policy.writes > MAX_IMPORT_WRITES {
            bail!("item-use import budget exhausted");
        }
        if !self.grants.item_use {
            return Ok(Err("item-use capability denied".into()));
        }
        self.item_use_policy.pending_skip_use_delay = Some(enabled);
        Ok(Ok(()))
    }
}
