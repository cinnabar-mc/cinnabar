//! Backend-only crash exclusions and one retry after usable candidates are exhausted.

use super::*;

impl Recovery {
    /// Records a backend crash without tying recovery to adapter identity; an explicit crash
    /// marks only that choice, leaving automatic order untouched.
    pub fn recover(&mut self, pending: &Attempt) {
        self.recover_attempt(pending, false);
    }

    /// A forced backend can invalidate a working adapter without changing the saved choice.
    pub(super) fn recover_attempt(&mut self, pending: &Attempt, environment_override: bool) {
        if self
            .working
            .as_ref()
            .is_some_and(|working| working.backend == pending.backend)
        {
            self.working = None;
        }
        if environment_override {
            return;
        }
        if pending.explicit {
            self.crashed_choice = Some(pending.backend);
        } else if !self.failed.contains(&pending.backend) {
            self.failed.push(pending.backend);
        }
    }

    /// Leaves an API that crashed after startup had succeeded. GLES is what the others fall back to,
    /// so its own later crashes never exclude it; neither does an exit without a reported crash.
    pub(super) fn session_ended(
        &mut self,
        session: &Attempt,
        environment_override: bool,
        exit: Exit,
    ) {
        if exit == Exit::Crashed && session.backend != Backend::Gl {
            self.recover_attempt(session, environment_override);
        }
    }

    /// Whether GLES got as far as drawing after Vulkan had already failed. Excluding it as well
    /// would only return to the API that is known to crash.
    fn is_last_fallback(&self, pending: &Attempt) -> bool {
        pending.backend == Backend::Gl
            && pending.stage == Stage::FirstPresentation
            && (self.failed.contains(&Backend::Vulkan)
                || self.crashed_choice == Some(Backend::Vulkan))
    }

    /// Counts a startup that never finished against its backend, given how its process ended.
    pub(super) fn interrupted(
        &mut self,
        pending: &Attempt,
        environment_override: bool,
        exit: Exit,
    ) {
        match exit {
            Exit::Closed => {}
            _ if self.is_last_fallback(pending) => {}
            Exit::Unknown if self.unexplained != Some(pending.backend) => {
                self.unexplained = Some(pending.backend);
            }
            Exit::Crashed | Exit::Unknown => {
                self.unexplained = None;
                self.recover_attempt(pending, environment_override);
            }
        }
    }

    /// Returns the APIs excluded after interrupted automatic startup or device loss.
    pub fn failed_backends(&self) -> &[Backend] {
        &self.failed
    }

    /// The explicit API that failed under the current settings revision.
    pub fn crashed_choice(&self) -> Option<Backend> {
        self.crashed_choice
    }

    /// Starts a fresh recovery cycle while retaining the version and settings revision.
    pub fn reset(&mut self) {
        self.failed.clear();
        self.working = None;
        self.crashed_choice = None;
        self.unexplained = None;
    }

    /// Only an unforced success clears crash exclusions for the working API.
    pub(super) fn succeeded(&mut self, mut attempt: Attempt, environment_override: bool) {
        attempt.stage = Stage::Ready;
        self.unexplained
            .take_if(|backend| *backend == attempt.backend);
        if !environment_override {
            self.failed.retain(|backend| *backend != attempt.backend);
            self.crashed_choice
                .take_if(|backend| *backend == attempt.backend);
        }
        self.working = Some(attempt);
    }
}

impl StartupGuard {
    /// Clears allowed exclusions once after the caller exhausts all usable candidates.
    pub fn retry_exclusions(&mut self, allowed: &[Backend]) -> Result<bool> {
        let _active = termination::active()?;
        self.require_lease()?;
        if self.retried
            || allowed.is_empty()
            || !allowed
                .iter()
                .any(|backend| self.recovery.failed.contains(backend))
        {
            return Ok(false);
        }
        self.recovery
            .failed
            .retain(|backend| !allowed.contains(backend));
        save(&self.root.join(CHOICE_FILE), &self.recovery)?;
        self.retried = true;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
