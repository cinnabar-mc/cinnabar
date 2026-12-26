//! Latest-value state shared by the ordinary and packet instances of one component. Each side
//! swaps whole values under a short lock, so neither instance ever waits for the other's guest.

use mod_api::MAX_PACKET_LINK_BYTES;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The latest value one side published; the revision tells a reader whether it is new.
#[derive(Default)]
struct Slot {
    state: Arc<[u8]>,
    revision: u64,
}

impl Slot {
    fn replace(&mut self, state: Arc<[u8]>) {
        self.state = state;
        self.revision += 1;
    }

    /// Returns a value `seen` has not covered yet and marks it as read.
    fn read(&self, seen: &mut u64) -> Option<Arc<[u8]>> {
        (self.revision != *seen).then(|| {
            *seen = self.revision;
            Arc::clone(&self.state)
        })
    }
}

#[derive(Default)]
struct Shared {
    from_frame: Slot,
    from_packets: Slot,
    /// The packet instance that may publish; an older session's instance no longer can.
    session: u64,
    /// Whether that instance still runs, so the ordinary instance learns once that it ended.
    live: bool,
}

/// The exchange of one compiled program, shared by its ordinary guest and session instances.
#[derive(Default)]
pub struct PacketLink(Mutex<Shared>);

impl PacketLink {
    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The ordinary instance's side. Its output is staged until the running callback succeeds.
#[derive(Clone, Default)]
pub(crate) struct FrameEnd {
    link: Option<Arc<PacketLink>>,
    seen: u64,
    /// Accepted output no link has received yet.
    pending: Option<Arc<[u8]>>,
    /// The guest read a link that is gone, and has not been told yet.
    ended: bool,
}

impl FrameEnd {
    /// Joins `link`, reading its current value again and giving it the output an earlier link
    /// missed, unless it is already joined.
    pub(crate) fn attach(&mut self, link: Option<Arc<PacketLink>>) {
        if !self.joined(&link) {
            *self = Self {
                link,
                seen: 0,
                pending: self.pending.take(),
                ended: self.ended || self.seen != 0,
            };
            self.commit();
        }
    }

    fn joined(&self, link: &Option<Arc<PacketLink>>) -> bool {
        match (&self.link, link) {
            (Some(current), Some(link)) => Arc::ptr_eq(current, link),
            (current, link) => current.is_none() && link.is_none(),
        }
    }

    pub(crate) fn publish(&mut self, state: Vec<u8>) -> bool {
        let accepted = self.link.is_some() && state.len() <= MAX_PACKET_LINK_BYTES;
        if accepted {
            self.pending = Some(state.into());
        }
        accepted
    }

    pub(crate) fn read(&mut self) -> Option<Vec<u8>> {
        let ended = std::mem::take(&mut self.ended).then(Vec::new);
        let link = self.link.as_ref();
        let state = link.and_then(|link| link.shared().from_packets.read(&mut self.seen));
        state.map(|state| state.to_vec()).or(ended)
    }

    /// Starts a fresh guest, which has read nothing yet.
    pub(crate) fn restart_guest(&mut self) {
        *self = Self {
            link: self.link.take(),
            ..Self::default()
        };
    }

    pub(crate) fn rollback(&mut self) {
        self.pending = None;
    }

    /// Takes a suspended callback's output, and its reads unless the link changed meanwhile.
    pub(crate) fn accept(&mut self, transaction: Self) {
        if self.joined(&transaction.link) {
            *self = transaction;
        } else if transaction.pending.is_some() {
            self.pending = transaction.pending;
        }
    }

    /// Publishes the staged output, or keeps it for the next link while there is none.
    pub(crate) fn commit(&mut self) {
        if let Some(link) = &self.link
            && let Some(state) = self.pending.take()
        {
            link.shared().from_frame.replace(state);
        }
    }
}

/// One session instance's side. Closing it leaves an empty value for the ordinary instance.
pub(super) struct PacketEnd {
    link: Arc<PacketLink>,
    session: u64,
    seen: u64,
}

impl PacketEnd {
    /// Takes over the link from any earlier session.
    pub(super) fn open(link: &Arc<PacketLink>) -> Self {
        let mut shared = link.shared();
        shared.end_session();
        shared.live = true;
        let session = shared.session;
        drop(shared);
        Self {
            link: Arc::clone(link),
            session,
            seen: 0,
        }
    }

    pub(super) fn publish(&mut self, state: Vec<u8>) -> bool {
        if state.len() > MAX_PACKET_LINK_BYTES {
            return false;
        }
        let mut shared = self.link.shared();
        let current = shared.session == self.session;
        if current {
            shared.from_packets.replace(state.into());
        }
        current
    }

    pub(super) fn read(&mut self) -> Option<Vec<u8>> {
        let state = self.link.shared().from_frame.read(&mut self.seen);
        state.map(|state| state.to_vec())
    }

    pub(super) fn close(&mut self) {
        let mut shared = self.link.shared();
        if shared.session == self.session {
            shared.end_session();
        }
    }
}

impl Shared {
    fn end_session(&mut self) {
        self.session += 1;
        if std::mem::take(&mut self.live) {
            self.from_packets.replace(Arc::default());
        }
    }
}

impl Drop for PacketEnd {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(link: &Arc<PacketLink>) -> FrameEnd {
        let mut end = FrameEnd::default();
        end.attach(Some(Arc::clone(link)));
        end
    }

    #[test]
    fn a_reader_learns_that_its_link_is_gone() {
        let link = Arc::default();
        let (mut frame, mut packets) = (frame(&link), PacketEnd::open(&link));
        assert!(packets.publish(vec![1]));
        assert_eq!(frame.read(), Some(vec![1]));
        frame.attach(None);
        assert_eq!(frame.read(), Some(Vec::new()));
        assert_eq!(frame.read(), None);
        assert!(!frame.publish(vec![2]));
    }

    #[test]
    fn a_suspended_callback_learns_only_once_that_its_link_is_gone() {
        let link = Arc::default();
        let (mut frame, mut packets) = (frame(&link), PacketEnd::open(&link));
        packets.publish(vec![1]);
        assert_eq!(frame.read(), Some(vec![1]));
        frame.attach(None);
        let mut suspended = frame.clone();
        assert_eq!(suspended.read(), Some(Vec::new()));
        frame.accept(suspended);
        assert_eq!(frame.read(), None);
    }

    #[test]
    fn a_session_that_published_nothing_still_ends_once() {
        let link = Arc::default();
        let mut frame = frame(&link);
        for states in [&[][..], &[vec![]]] {
            let mut packets = PacketEnd::open(&link);
            assert_eq!(frame.read(), None);
            for state in states {
                assert!(packets.publish(state.clone()));
                assert_eq!(frame.read(), Some(Vec::new()));
            }
            packets.close();
            assert_eq!(frame.read(), Some(Vec::new()));
            drop(packets);
            assert_eq!(frame.read(), None);
        }
    }

    #[test]
    fn each_side_reads_the_latest_value_once() {
        let link = Arc::default();
        let (mut frame, mut packets) = (frame(&link), PacketEnd::open(&link));
        assert_eq!(packets.read(), None);
        assert!(frame.publish(vec![1]));
        assert_eq!(packets.read(), None, "output waits for the callback");
        assert!(frame.publish(vec![2]));
        frame.commit();
        assert_eq!(packets.read(), Some(vec![2]));
        assert_eq!(packets.read(), None);
        assert!(packets.publish(vec![3]));
        assert_eq!(frame.read(), Some(vec![3]));
        assert_eq!(frame.read(), None);
        assert!(!frame.publish(vec![0; MAX_PACKET_LINK_BYTES + 1]));
        assert!(!packets.publish(vec![0; MAX_PACKET_LINK_BYTES + 1]));
    }

    #[test]
    fn failed_callbacks_publish_nothing() {
        let link = Arc::default();
        let (mut frame, mut packets) = (frame(&link), PacketEnd::open(&link));
        assert!(frame.publish(vec![1]));
        frame.rollback();
        frame.commit();
        assert_eq!(packets.read(), None);
    }

    #[test]
    fn packet_state_ends_with_its_session_and_settings_reach_the_next_one() {
        let link = Arc::default();
        let (mut frame, mut old) = (frame(&link), PacketEnd::open(&link));
        frame.publish(vec![7]);
        frame.commit();
        old.publish(vec![1]);
        assert_eq!(frame.read(), Some(vec![1]));
        let mut next = PacketEnd::open(&link);
        assert_eq!(frame.read(), Some(Vec::new()));
        assert!(!old.publish(vec![2]), "an ended session stays silent");
        assert_eq!(next.read(), Some(vec![7]));
        next.publish(vec![3]);
        drop(old);
        assert_eq!(
            frame.read(),
            Some(vec![3]),
            "the live session keeps its state"
        );
        drop(next);
        assert_eq!(frame.read(), Some(Vec::new()));
        assert_eq!(frame.read(), None);
    }

    #[test]
    fn output_accepted_before_a_link_went_away_reaches_the_next_one() {
        for reused in [true, false] {
            let link = Arc::default();
            let next = if reused {
                Arc::clone(&link)
            } else {
                Arc::default()
            };
            let mut packets = PacketEnd::open(&link);
            let mut owner = frame(&link);
            let mut suspended = owner.clone();
            assert!(suspended.publish(vec![4]));
            owner.attach(None);
            owner.accept(suspended);
            owner.commit();
            assert_eq!(packets.read(), None, "a detached guest cannot publish");
            assert!(!owner.publish(vec![5]));
            owner.attach(Some(Arc::clone(&next)));
            assert_eq!(PacketEnd::open(&next).read(), Some(vec![4]));
        }
    }

    #[test]
    fn a_detached_or_replaced_guest_starts_over() {
        let link = Arc::default();
        let mut packets = PacketEnd::open(&link);
        packets.publish(vec![1]);
        let mut frame = frame(&link);
        assert_eq!(frame.read(), Some(vec![1]));
        frame.restart_guest();
        assert_eq!(frame.read(), Some(vec![1]));
        frame.attach(None);
        assert!(!frame.publish(vec![2]));
        assert_eq!(frame.read(), Some(Vec::new()));
        frame.commit();
        assert_eq!(packets.read(), None, "a detached guest cannot publish");
    }
}
