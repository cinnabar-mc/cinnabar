//! Check a live server after the application scene returns from the background.
use std::time::{Duration, Instant};

const REPLY_WINDOW: Duration = Duration::from_secs(5);
// One burst can be queued data draining on resume. Require traffic on separate ticks.
const TRAFFIC_WINDOW: Duration = Duration::from_secs(1);
const TRANSPORT_RECOVERY_WINDOW: Duration = Duration::from_secs(45);

#[derive(Debug, Default)]
enum Probe {
    #[default]
    Idle,
    Checking {
        started: Instant,
        replies_needed: Option<u64>,
        expects_echo: bool,
        first_inbound: Option<Instant>,
        sequence: u64,
    },
    // A server that ignores unchanged radius requests may still report a late transport loss.
    Watching {
        until: Instant,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Send,
    Rejoin,
}

/// Retired with the connection, independently of changes to the world or dimension.
#[derive(Debug, Default)]
pub struct ResumeCheck {
    phase: Option<u64>,
    live_requests: u64,
    probe: Probe,
    failed: bool,
}

impl ResumeCheck {
    /// Arm recovery as soon as a remote world is live, even before its view distance is known.
    pub fn enter_world(&mut self, phase: u64) {
        self.phase = Some(phase);
    }

    /// Checked before the first input sample, without consuming the scene transition.
    pub fn returning(&self, phase: u64) -> bool {
        phase.is_multiple_of(2) && self.phase.is_some_and(|seen| seen != phase)
    }

    /// Count only requests admitted to this connection's ordered play stream.
    pub fn sent_radius_request(&mut self) {
        self.live_requests += 1;
    }

    /// The receive or send worker reported a loss eligible for automatic recovery.
    pub fn transport_failed(&mut self) {
        self.failed = true;
    }

    pub fn should_retry_failure(&self, phase: u64, now: Instant) -> bool {
        self.failed
            && self.phase.is_some_and(|seen| {
                seen != phase
                    || phase % 2 == 1
                    || match self.probe {
                        Probe::Idle => false,
                        Probe::Checking { .. } => true,
                        Probe::Watching { until } => now < until,
                    }
            })
    }

    /// Use receive-worker progress so draining a backlog of rendered frames cannot prove liveness.
    pub fn poll(&mut self, phase: u64, now: Instant, sequence: u64, replies: u64) -> Action {
        let returning = self.returning(phase);
        self.phase = Some(phase);
        if phase % 2 == 1 {
            self.probe = Probe::Idle;
        } else if returning {
            // Login sends one request before the live view-distance updates.
            self.probe = Probe::Checking {
                started: now,
                replies_needed: None,
                expects_echo: self.live_requests != 0 && replies > self.live_requests,
                first_inbound: None,
                sequence,
            };
        }
        let Probe::Checking {
            started,
            replies_needed,
            expects_echo,
            first_inbound,
            sequence: last,
        } = &mut self.probe
        else {
            return Action::None;
        };
        if replies_needed.is_some_and(|needed| replies >= needed) {
            self.probe = Probe::Idle;
            return Action::None;
        }
        if !*expects_echo && sequence != *last {
            *last = sequence;
            if now.duration_since(*first_inbound.get_or_insert(now)) >= TRAFFIC_WINDOW {
                self.probe = Probe::Watching {
                    until: *started + TRANSPORT_RECOVERY_WINDOW,
                };
                return Action::None;
            }
        }
        // A first packet near the deadline gets at most one traffic window to be confirmed.
        if now.duration_since(*started) >= REPLY_WINDOW
            && first_inbound.is_none_or(|first| now.duration_since(first) >= TRAFFIC_WINDOW)
        {
            self.probe = Probe::Idle;
            return Action::Rejoin;
        }
        if replies_needed.is_none() {
            Action::Send
        } else {
            Action::None
        }
    }

    pub fn covers_gameplay(&self) -> bool {
        matches!(self.probe, Probe::Checking { .. })
    }

    /// Neither a reply already received nor an outstanding earlier request confirms this probe.
    pub fn probe_sent(&mut self, previous_replies: u64) {
        if let Probe::Checking { replies_needed, .. } = &mut self.probe {
            self.live_requests += 1;
            *replies_needed =
                Some((self.live_requests + 1).max(previous_replies.saturating_add(1)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(now: Instant) -> ResumeCheck {
        let mut check = ResumeCheck::default();
        check.sent_radius_request(); // selected view distance after login
        assert_eq!(check.poll(0, now, 1, 2), Action::None);
        check
    }

    #[test]
    fn failure_before_the_first_view_distance_update_can_still_recover() {
        let now = Instant::now();
        let mut check = ResumeCheck::default();
        check.enter_world(0);
        assert!(!check.returning(1));
        assert!(check.returning(2));
        assert_eq!(check.poll(2, now, 1, 0), Action::Send);
        assert!(!check.returning(2));
        check.transport_failed();
        assert!(check.should_retry_failure(2, now));
    }

    #[test]
    fn only_a_reply_after_older_requests_preserves_the_session() {
        let now = Instant::now();
        let mut check = joined(now);
        check.sent_radius_request();
        assert_eq!(check.poll(2, now, 2, 2), Action::Send);
        check.probe_sent(2);
        assert!(check.covers_gameplay());
        assert_eq!(check.poll(2, now, 3, 3), Action::None);
        assert!(check.covers_gameplay());
        assert_eq!(check.poll(2, now + REPLY_WINDOW, 4, 4), Action::None);
        assert!(!check.covers_gameplay());
        check.transport_failed();
        assert!(!check.should_retry_failure(2, now));
    }

    #[test]
    fn backgrounding_again_discards_the_deadline_and_fences_the_previous_probe() {
        let now = Instant::now();
        let mut check = joined(now);
        assert_eq!(check.poll(2, now, 1, 2), Action::Send);
        check.probe_sent(2);
        assert_eq!(check.poll(3, now + REPLY_WINDOW, 1, 2), Action::None);
        let returned = now + REPLY_WINDOW * 4;
        assert_eq!(check.poll(4, returned, 1, 2), Action::Send);
        check.probe_sent(2);
        assert_eq!(check.poll(4, returned + REPLY_WINDOW, 2, 3), Action::None);
        assert_eq!(
            check.poll(4, returned + REPLY_WINDOW * 2, 2, 3),
            Action::Rejoin
        );
        assert_eq!(
            check.poll(4, returned + REPLY_WINDOW * 3, 2, 3),
            Action::None
        );
    }

    #[test]
    fn no_foreground_traffic_rejoins_even_if_the_server_never_echoed_the_radius() {
        let now = Instant::now();
        let mut check = ResumeCheck::default();
        check.poll(0, now, 1, 0);
        assert_eq!(check.poll(2, now, 100, 0), Action::Send);
        check.probe_sent(0);
        assert_eq!(check.poll(2, now + REPLY_WINDOW, 100, 0), Action::Rejoin);
    }

    #[test]
    fn quiet_play_after_resuming_only_retries_an_actual_transport_failure() {
        let now = Instant::now();
        let mut check = ResumeCheck::default();
        check.poll(0, now, 1, 0);
        check.poll(2, now, 7, 0);
        check.probe_sent(0);
        for seconds in 1..=6 {
            assert_eq!(
                check.poll(2, now + Duration::from_secs(seconds), 7 + seconds, 0),
                Action::None
            );
        }
        assert!(!check.covers_gameplay());
        assert_eq!(
            check.poll(2, now + Duration::from_secs(12), 13, 0),
            Action::None
        );
        check.transport_failed();
        assert!(check.should_retry_failure(2, now + Duration::from_secs(12)));
        assert!(!check.should_retry_failure(2, now + TRANSPORT_RECOVERY_WINDOW));
    }

    #[test]
    fn active_non_echoing_server_keeps_the_session_and_eventually_disarms_retry() {
        let now = Instant::now();
        let mut check = ResumeCheck::default();
        check.sent_radius_request();
        check.poll(0, now, 1, 1);
        check.poll(2, now, 10, 1);
        check.probe_sent(1);
        for seconds in 1..=TRANSPORT_RECOVERY_WINDOW.as_secs() {
            assert_eq!(
                // The second reply was still outstanding at foreground time.
                check.poll(2, now + Duration::from_secs(seconds), 10 + seconds, 2),
                Action::None
            );
            if seconds == 6 {
                assert!(!check.covers_gameplay());
            }
        }
        assert!(!check.covers_gameplay());
        check.transport_failed();
        assert!(!check.should_retry_failure(2, now + TRANSPORT_RECOVERY_WINDOW));
    }

    #[test]
    fn only_a_transport_failure_during_the_background_round_trip_arms_retry() {
        let now = Instant::now();
        let mut check = joined(now);
        assert!(!check.should_retry_failure(2, now));
        check.transport_failed();
        assert!(!check.should_retry_failure(0, now));
        assert!(check.should_retry_failure(1, now));
        assert!(check.should_retry_failure(2, now));
        assert!(!ResumeCheck::default().should_retry_failure(2, now));
    }
}
