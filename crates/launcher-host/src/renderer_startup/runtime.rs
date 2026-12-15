//! Reuses startup recovery when a selected renderer fails while it runs.

use super::*;

impl StartupGuard {
    /// Excludes this session's API on restart, without changing newer settings or another
    /// client's live startup. Call only for a confirmed device loss or a saved choice the
    /// driver rejected.
    pub fn device_lost(&mut self) -> Result<()> {
        let _active = termination::active()?;
        let pending = self.pending.take();
        let Some(attempt) = pending.as_ref().or(self.completed.as_ref()) else {
            return Ok(());
        };
        // Hold the lease through the update, leaving no pending startup for exit to cancel on error.
        let _lease = match self.lock.take() {
            Some(lock) => lock,
            None => lease(&self.root)?,
        };
        let mut recovery = Self::saved(&self.root)?;
        if recovery.version != self.recovery.version
            || recovery.graphics_api_revision != self.recovery.graphics_api_revision
        {
            return Ok(());
        }
        recovery.recover_attempt(attempt, self.environment_override);
        save(&self.root.join(CHOICE_FILE), &recovery)?;
        if pending.is_some() {
            fs::remove_file(self.root.join(SENTINEL_FILE))
                .context("clear lost renderer startup sentinel")?;
        }
        crash_state::set_renderer(&self.root, Some(attempt));
        self.recovery = recovery;
        self.completed = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
