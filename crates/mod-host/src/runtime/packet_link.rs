//! The ordinary instance's side of the exchange with its packet instance.

use super::{Instance, State, cinnabar::extension::screen::Host as _};
use crate::packet_mod::{PacketLink, packet_clock, packet_link};
use anyhow::Result;
use std::sync::Arc;

impl packet_link::Host for State {
    fn publish(&mut self, state: Vec<u8>) -> Result<bool> {
        self.charge()?;
        Ok(self.packet_link.publish(state))
    }

    fn read(&mut self) -> Result<Option<Vec<u8>>> {
        self.charge()?;
        Ok(self.packet_link.read())
    }
}

impl packet_clock::Host for State {
    /// The callback's own elapsed time, which stays frozen while it is suspended.
    fn elapsed_ms(&mut self) -> Result<u64> {
        Ok((self.elapsed_seconds()? * 1_000.0) as u64)
    }
}

impl Instance {
    /// Joins the exchange with this component's packet instance, or leaves it.
    pub(crate) fn set_packet_link(&mut self, link: Option<Arc<PacketLink>>) {
        let link = link.filter(|_| self.is_active() && self.grants().packets);
        self.store.data_mut().packet_link.attach(link);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_callbacks_read_a_counted_clock_that_a_suspension_does_not_advance() {
        let mut state = State::new(Default::default(), String::new(), Default::default());
        state.events.elapsed = Some(1.5);
        for calls in 1..=2 {
            assert_eq!(packet_clock::Host::elapsed_ms(&mut state).unwrap(), 1_500);
            assert_eq!(state.calls, calls);
        }
        packet_link::Host::read(&mut state).unwrap();
        packet_link::Host::publish(&mut state, Vec::new()).unwrap();
        assert_eq!(state.calls, 4);
    }
}
