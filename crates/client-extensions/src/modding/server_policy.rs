//! Applies the connected server's policy to personal mods, per stable mod ID.

use super::multi::ModHosts;
use protocol::ServerPolicy;

impl ModHosts {
    /// Stops each mod the snapshot disables, restarts each it no longer disables, and publishes
    /// every mod its own entries. Call it before the frame's first callback, so a mod loaded
    /// late is covered too; an unchanged snapshot changes nothing. Returns whether a mod stopped.
    pub fn apply_server_policy(&mut self, policy: &ServerPolicy) -> bool {
        let mut stopped = false;
        for host in self.iter_mut() {
            if !exposes(host.server_policy(), policy, host.id()) {
                let exposed = exposed(policy, host.id());
                host.set_server_policy(exposed.into());
            }
            let disabled = host
                .id()
                .is_some_and(|id| policy.disabled_mods.contains(id));
            if host.set_server_disabled(disabled) {
                stopped |= disabled;
                tracing::info!(
                    id = host.id(),
                    disabled,
                    reason = policy.reason,
                    "server policy changed a mod"
                );
            }
        }
        stopped
    }
}

/// The module IDs the server listed for `id`, in order.
fn modules<'a>(policy: &'a ServerPolicy, id: Option<&str>) -> impl Iterator<Item = &'a String> {
    id.and_then(|id| policy.disabled_modules.get(id))
        .into_iter()
        .flatten()
}

/// Limits a snapshot to what the mod named `id` may read.
fn exposed(policy: &ServerPolicy, id: Option<&str>) -> mod_host::ServerPolicy {
    mod_host::ServerPolicy {
        revision: policy.revision,
        disabled_modules: modules(policy, id).cloned().collect(),
        disabled_features: policy.disabled_features.iter().cloned().collect(),
        reason: policy.reason.clone(),
    }
}

/// Whether `current` already equals [`exposed`], without building it every frame.
fn exposes(current: &mod_host::ServerPolicy, policy: &ServerPolicy, id: Option<&str>) -> bool {
    current.revision == policy.revision
        && current.reason == policy.reason
        && current.disabled_modules.iter().eq(modules(policy, id))
        && current
            .disabled_features
            .iter()
            .eq(&policy.disabled_features)
}

#[cfg(test)]
mod tests;
