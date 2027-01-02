//! Trusted session controller; remote data never supplies consent controls.

use server_experience::session::Session;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct ExperienceSession {
    pub audience: Option<String>,
    pub marker: Option<Arc<[u8]>>,
    pub session: Session,
    pub handled_marker: bool,
    pub active: bool,
    pub epoch: u64,
    pub incoming: std::collections::VecDeque<(u64, protocol::ExperienceMessage)>,
    incoming_bytes: usize,
    /// Bytes of the current mod download that have arrived.
    pub downloaded: u64,
}

impl ExperienceSession {
    /// Retires permissions and ingress while retaining the host-selected destination and epoch.
    pub(crate) fn next_session(&mut self) -> Self {
        Self {
            audience: self.audience.take(),
            epoch: self.epoch,
            ..Self::default()
        }
    }

    /// Ends every permission while retaining the host-selected destination.
    pub fn reset(&mut self) {
        self.marker = None;
        self.session = Session::default();
        self.handled_marker = false;
        self.active = false;
        self.incoming.clear();
        self.incoming_bytes = 0;
    }

    /// Binds a host-selected address, never an address inside a pack or packet.
    pub fn select_destination(&mut self, address: &str) {
        self.audience = server_experience::negotiation::canonical_audience(address).ok();
    }

    /// Consumes only control messages that crossed the world publication barrier.
    pub fn receive(&mut self, message: protocol::ExperienceMessage, now_ms: u64) {
        if self.active {
            if self.incoming.len() >= server_experience::policy::MAX_QUEUE_MESSAGES
                || message.as_bytes().len()
                    > server_experience::policy::MAX_QUEUE_BYTES - self.incoming_bytes
            {
                self.session.disable();
                self.active = false;
                self.incoming.clear();
                self.incoming_bytes = 0;
            } else {
                self.incoming_bytes += message.as_bytes().len();
                self.incoming.push_back((now_ms, message));
            }
            return;
        }
        if let Err(error) = self.session.receive(message.as_bytes(), now_ms) {
            tracing::warn!(%error, "server experience control rejected");
        }
    }

    /// Releases bounded ingress accounting when the runtime consumes a message.
    pub fn pop(&mut self) -> Option<(u64, protocol::ExperienceMessage)> {
        let entry = self.incoming.pop_front()?;
        self.incoming_bytes -= entry.1.as_bytes().len();
        Some(entry)
    }

    /// The received and total bytes of an allowed mod that is downloading, which the loading
    /// screen shows.
    pub fn downloading(&self) -> Option<(u64, u64)> {
        match &self.session.state {
            server_experience::session::State::Downloading(offer) => {
                let total = offer
                    .offer
                    .packages
                    .iter()
                    .map(|package| package.bytes)
                    .sum();
                Some((self.downloaded, total))
            }
            _ => None,
        }
    }

    /// Holds the join on its loading screen while consent can still be asked or the mod
    /// downloads; never during the handshake, since the server reads the hello only after the
    /// client enters the world.
    pub fn holds_world_entry(&self) -> bool {
        (self.marker.is_some() && !self.handled_marker)
            || self.downloading().is_some()
            || matches!(
                self.session.state,
                server_experience::session::State::Offered(_)
            )
    }
}
