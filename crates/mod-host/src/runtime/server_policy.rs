//! The connected server's policy as one guest sees it, and the stop the server can order.

use super::{Instance, InstanceStatus, State, cinnabar::extension::server_policy};
use crate::ServerPolicy;
use std::sync::Arc;

#[allow(
    clippy::derivable_impls,
    reason = "The bindings generate the record without a Default derive."
)]
impl Default for ServerPolicy {
    /// Revision 0, which disables nothing.
    fn default() -> Self {
        Self {
            revision: 0,
            disabled_modules: Vec::new(),
            disabled_features: Vec::new(),
            reason: None,
        }
    }
}

impl server_policy::Host for State {
    fn read(&mut self) -> anyhow::Result<ServerPolicy> {
        self.charge()?;
        Ok(self.server_policy.as_ref().clone())
    }

    fn revision(&mut self) -> anyhow::Result<u64> {
        self.charge()?;
        Ok(self.server_policy.revision)
    }
}

impl Instance {
    /// The snapshot the next callback reads.
    pub(crate) fn server_policy(&self) -> &Arc<ServerPolicy> {
        &self.store.data().server_policy
    }

    /// Replaces the snapshot for later callbacks; a suspended frame keeps the one it started with.
    pub(crate) fn set_server_policy(&mut self, policy: Arc<ServerPolicy>) {
        self.store.data_mut().server_policy = policy;
    }

    /// Whether only the connected server's policy keeps this guest stopped.
    pub(crate) fn is_server_disabled(&self) -> bool {
        self.status == InstanceStatus::ServerDisabled
    }

    /// Stops a running guest and drops everything it presented, keeping its settings, panel
    /// catalog and authority for [`Self::restore_from_server`]. False when it was not running.
    pub(crate) fn disable_from_server(&mut self) -> bool {
        if !self.is_active() {
            return false;
        }
        self.quarantine();
        self.consecutive_frame_overruns = 0;
        self.status = InstanceStatus::ServerDisabled;
        true
    }

    /// Queues a fresh guest for the next frame's loading lane. A guest stopped for any other
    /// reason stays stopped.
    pub(crate) fn restore_from_server(&mut self) -> bool {
        if !self.is_server_disabled() {
            return false;
        }
        self.status = InstanceStatus::Cancelled;
        true
    }
}
