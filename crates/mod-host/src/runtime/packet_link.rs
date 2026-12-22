//! The ordinary instance's side of the exchange with its packet instance.

use super::{Instance, State};
use crate::packet_mod::{PacketLink, elapsed_ms, packet_clock, packet_link};
use std::sync::Arc;

impl packet_link::Host for State {
    fn publish(&mut self, state: Vec<u8>) -> bool {
        self.packet_link.publish(state)
    }

    fn read(&mut self) -> Option<Vec<u8>> {
        self.packet_link.read()
    }
}

impl packet_clock::Host for State {
    fn elapsed_ms(&mut self) -> u64 {
        elapsed_ms(self.events.started)
    }
}

impl Instance {
    /// Joins the exchange with this component's packet instance, or leaves it.
    pub(crate) fn set_packet_link(&mut self, link: Option<Arc<PacketLink>>) {
        let link = link.filter(|_| self.is_active() && self.grants().packets);
        self.store.data_mut().packet_link.attach(link);
    }
}
