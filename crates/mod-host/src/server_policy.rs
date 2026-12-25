//! Applies the connected server's policy to one personal mod. Nothing here is persisted: the
//! player's settings, grants and registration stay as they were.

use crate::{ModHost, ServerPolicy};
use std::sync::Arc;

impl ModHost {
    /// The stable identifier servers address this mod by; a mod without one has no identity a
    /// server can name. A signed or package identity wins over the component's own declaration.
    pub fn id(&self) -> Option<&str> {
        self.signed_id
            .as_deref()
            .or_else(|| self.package.as_ref().map(|package| package.id.as_str()))
            .or(self.declared_id.as_deref())
    }

    /// Installs the identity of the signed release this mod was admitted from.
    pub fn set_signed_id(&mut self, id: Option<Arc<str>>) {
        self.signed_id = id;
    }

    /// The server snapshot this mod's next callback reads.
    pub fn server_policy(&self) -> &ServerPolicy {
        self.instance.server_policy()
    }

    /// Publishes the server snapshot, already limited to this mod's own entries.
    pub fn set_server_policy(&mut self, policy: Arc<ServerPolicy>) {
        self.instance.set_server_policy(policy);
    }

    /// Whether only the connected server's policy keeps this mod stopped.
    pub fn is_server_disabled(&self) -> bool {
        self.instance.is_server_disabled()
    }

    /// Whether this guest keeps its admission: active, or stopped only by the server's policy.
    pub fn is_admitted(&self) -> bool {
        self.is_active() || self.is_server_disabled()
    }

    /// Stops this mod while the server disables it, dropping its outputs, handlers and held
    /// input, or restarts it with fresh memory and its retained settings once allowed again. A
    /// mod stopped by a trap or by the player is left alone. Returns whether the state changed.
    pub fn set_server_disabled(&mut self, disabled: bool) -> bool {
        if disabled {
            if !self.is_active() {
                return false;
            }
            self.queue_settings();
            self.pending_events.clear();
            self.layout = None;
            self.instance.set_layout(None);
            self.instance.disable_from_server()
        } else {
            let restored = self.instance.restore_from_server();
            if restored {
                self.bind_output_scope();
            }
            restored
        }
    }
}
