use super::{MAX_IMPORT_WRITES, State, cinnabar};
use anyhow::{Result, bail};

/// Independent held pulses and ordinary taps published only when the frame succeeds.
#[derive(Default)]
pub(super) struct ItemUsePolicy {
    pending_pulse: bool,
    pending_tap: bool,
    pub tap_calls: u32,
    pub tap: bool,
    writes: u32,
    /// The current frame's committed pulse, read before the action filter runs.
    pub pulse: bool,
}

impl ItemUsePolicy {
    /// Publishes only requests made during gameplay.
    pub fn commit(&mut self, gameplay: bool) {
        self.tap = std::mem::take(&mut self.pending_tap) && gameplay;
        self.pulse = std::mem::take(&mut self.pending_pulse) && gameplay;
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
}

impl State {
    /// Recheck the live policy at publication if the callback saw an older snapshot.
    pub(super) fn act_disabled(&self) -> bool {
        self.server_policy
            .disabled_features
            .iter()
            .any(|id| id == "cinnabar:act")
    }
}

impl cinnabar::extension::act::Host for State {
    /// Stages an ordinary tap independently of held-control pulse authority.
    fn use_item(&mut self) -> Result<Result<(), String>> {
        self.item_use_policy.tap_calls += 1;
        if self.item_use_policy.tap_calls > mod_api::MAX_USE_ITEM_CALLS {
            bail!("act.use-item import budget exhausted");
        }
        if !self.grants.act {
            return Ok(Err("act capability denied".into()));
        }
        if self.act_disabled() {
            return Ok(Err("act disabled by server".into()));
        }
        if self.snapshot.is_none() {
            return Ok(Err("use-item requires gameplay".into()));
        }
        self.item_use_policy.pending_tap = true;
        Ok(Ok(()))
    }
}
