//! The session lifecycle as one value, so its phases cannot disagree.

use super::JoinAttempt;
use client_shell::presence_target::{confirm_friend, presence_target};
use client_state::{JoinIntent, SessionStatus};
use launcher_host::{server_trust::SessionTrust, session_cleanup::SessionDirectoryGuard};

/// Where a session plays.
#[derive(Debug, Default)]
pub(super) struct Destination {
    /// For Discord presence and invites.
    pub(super) presence: Option<rich_presence::Target>,
    /// Stable across invites and transient session ids.
    pub(super) identity: Option<String>,
    pub(super) local_world: bool,
}

impl Destination {
    /// The server at `address`.
    pub(super) fn remote(address: &str) -> Self {
        Self {
            presence: Some(presence_target(address, false)),
            identity: Some(remote_identity(address)),
            local_world: false,
        }
    }
}

/// Prefixes a remote server's identity.
pub(super) const REMOTE_IDENTITY: &str = "remote:";

/// Names a remote server the same way for every spelling of its address.
pub(super) fn remote_identity(address: &str) -> String {
    format!("{REMOTE_IDENTITY}{}", address.trim().to_lowercase())
}

/// The one session the client can hold.
#[derive(Debug, Default)]
pub(super) enum SessionSlot {
    #[default]
    Idle,
    /// Behind the connecting screen.
    Joining(Box<Joining>),
    /// In a world.
    Live(Box<LiveSession>),
}

#[derive(Debug)]
pub(super) struct Joining {
    destination: Destination,
    /// Polls the per-session core this join started for its server trust question.
    trust: Option<SessionTrust>,
    phase: JoinPhase,
}

#[derive(Debug)]
enum JoinPhase {
    /// Waiting for mod consent before the join's cache mode is captured.
    Admitting(JoinIntent),
    /// Waiting for a core to serve the endpoint.
    Provisioning(JoinAttempt),
    /// The network session is logging in.
    LoggingIn {
        directory: Option<SessionDirectoryGuard>,
    },
}

#[derive(Debug, Default)]
pub(super) struct LiveSession {
    pub(super) destination: Destination,
    /// Identity-checked owner of the runtime directory a per-session core serves.
    pub(super) directory: Option<SessionDirectoryGuard>,
}

impl SessionSlot {
    fn joining(destination: Destination, trust: Option<SessionTrust>, phase: JoinPhase) -> Self {
        Self::Joining(Box::new(Joining {
            destination,
            trust,
            phase,
        }))
    }

    /// A join that has not captured its cache mode yet.
    pub(super) fn admitting(destination: Destination, intent: JoinIntent) -> Self {
        Self::joining(destination, None, JoinPhase::Admitting(intent))
    }

    /// A join waiting for its endpoint.
    pub(super) fn provisioning(
        destination: Destination,
        trust: Option<SessionTrust>,
        attempt: JoinAttempt,
    ) -> Self {
        Self::joining(destination, trust, JoinPhase::Provisioning(attempt))
    }

    /// A join whose network session is running.
    pub(super) fn logging_in(
        destination: Destination,
        trust: Option<SessionTrust>,
        directory: Option<SessionDirectoryGuard>,
    ) -> Self {
        Self::joining(destination, trust, JoinPhase::LoggingIn { directory })
    }

    fn phase(&self) -> Option<&JoinPhase> {
        match self {
            Self::Joining(joining) => Some(&joining.phase),
            Self::Idle | Self::Live(_) => None,
        }
    }

    pub(super) fn is_admitting(&self) -> bool {
        matches!(self.phase(), Some(JoinPhase::Admitting(_)))
    }

    pub(super) fn is_provisioning(&self) -> bool {
        matches!(self.phase(), Some(JoinPhase::Provisioning(_)))
    }

    pub(super) fn status(&self) -> SessionStatus {
        SessionStatus {
            connecting: matches!(self, Self::Joining(_)),
            owns_directory: match self {
                Self::Idle => false,
                Self::Joining(joining) => {
                    matches!(joining.phase, JoinPhase::LoggingIn { directory: Some(_) })
                }
                Self::Live(live) => live.directory.is_some(),
            },
        }
    }

    pub(super) fn destination(&self) -> Option<&Destination> {
        match self {
            Self::Idle => None,
            Self::Joining(joining) => Some(&joining.destination),
            Self::Live(live) => Some(&live.destination),
        }
    }

    /// Completes a friend join's presence with what the core found that friend playing.
    pub(super) fn confirm_friend(&mut self, found: bridge::FriendDestination) {
        let destination = match self {
            Self::Idle => return,
            Self::Joining(joining) => &mut joining.destination,
            Self::Live(live) => &mut live.destination,
        };
        let identity = destination.identity.as_deref();
        if let Some(address) = identity.and_then(|identity| identity.strip_prefix(REMOTE_IDENTITY))
            && let Some(presence) = &mut destination.presence
        {
            confirm_friend(presence, address, found);
        }
    }

    pub(super) fn trust(&self) -> Option<&SessionTrust> {
        match self {
            Self::Joining(joining) => joining.trust.as_ref(),
            Self::Idle | Self::Live(_) => None,
        }
    }

    /// Takes a join waiting for mod consent, leaving the slot idle until its next phase is set.
    pub(super) fn take_admitting(&mut self) -> Option<(JoinIntent, Destination)> {
        match std::mem::take(self) {
            Self::Joining(joining) => match *joining {
                Joining {
                    destination,
                    phase: JoinPhase::Admitting(intent),
                    ..
                } => Some((intent, destination)),
                other => {
                    *self = Self::Joining(Box::new(other));
                    None
                }
            },
            other => {
                *self = other;
                None
            }
        }
    }

    /// Takes a join waiting for its endpoint, leaving the slot idle until its next phase is set.
    pub(super) fn take_provisioning(
        &mut self,
    ) -> Option<(JoinAttempt, Destination, Option<SessionTrust>)> {
        match std::mem::take(self) {
            Self::Joining(joining) => match *joining {
                Joining {
                    destination,
                    trust,
                    phase: JoinPhase::Provisioning(attempt),
                } => Some((attempt, destination, trust)),
                other => {
                    *self = Self::Joining(Box::new(other));
                    None
                }
            },
            other => {
                *self = other;
                None
            }
        }
    }

    /// Makes a join live once its world exists; other phases are left alone.
    pub(super) fn enter_world(&mut self) {
        if let Self::Joining(joining) = self {
            let destination = std::mem::take(&mut joining.destination);
            let directory = self.end();
            *self = Self::Live(Box::new(LiveSession {
                destination,
                directory,
            }));
        }
    }

    /// Ends any session, returning the runtime directory that must outlive its core.
    #[must_use = "the directory must be released only once its core has exited"]
    pub(super) fn end(&mut self) -> Option<SessionDirectoryGuard> {
        use client_session::connection::JoinStage;
        match std::mem::take(self) {
            Self::Idle => None,
            Self::Joining(joining) => match joining.phase {
                JoinPhase::Admitting(_) => None,
                JoinPhase::Provisioning(attempt) => match attempt.stage {
                    JoinStage::Launcher(_) => None,
                    JoinStage::Admission { directory, .. } => directory,
                    JoinStage::Core { directory, .. } => Some(directory),
                },
                JoinPhase::LoggingIn { directory } => directory,
            },
            Self::Live(live) => live.directory,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_session::connection::JoinStage;
    use launcher::install_layout::InstallLayout;
    use std::{path::PathBuf, time::Instant};

    fn intent() -> JoinIntent {
        JoinIntent {
            address: "Play.Example.net:19132 ".to_owned(),
            auth_cache: None,
            requires_server_trust: false,
            local_world: false,
        }
    }

    fn attempt(stage: JoinStage<SessionDirectoryGuard>) -> JoinAttempt {
        JoinAttempt {
            generation: 1,
            address: intent().address,
            auth_cache: None,
            requires_server_trust: false,
            local_world: false,
            stage,
        }
    }

    /// The bound runtime directory of session `generation`, and its path.
    fn directory(layout: &InstallLayout, generation: u64) -> (SessionDirectoryGuard, PathBuf) {
        let path = layout.connect_socket_dir(std::process::id(), generation);
        (SessionDirectoryGuard::bind(path.clone()).unwrap(), path)
    }

    #[test]
    fn a_join_keeps_its_destination_through_every_phase() {
        let layout = launcher::test_support::scratch("session-slot-phases");
        let (guard, path) = directory(&layout, 1);
        let identity = |slot: &SessionSlot| slot.destination().unwrap().identity.clone();
        let expected = Some("remote:play.example.net:19132".to_owned());

        let mut slot = SessionSlot::admitting(Destination::remote(&intent().address), intent());
        assert!(slot.is_admitting() && slot.status().connecting);
        assert_eq!(identity(&slot), expected);

        assert!(slot.take_provisioning().is_none(), "consent comes first");
        assert!(slot.is_admitting(), "a refused take leaves the join alone");
        let (_, destination) = slot.take_admitting().unwrap();
        assert!(!slot.status().connecting);

        slot = SessionSlot::provisioning(
            destination,
            None,
            attempt(JoinStage::Core {
                socket_dir: path.clone(),
                directory: guard,
                deadline: Instant::now(),
            }),
        );
        assert!(slot.is_provisioning() && slot.status().connecting);
        assert!(!slot.status().owns_directory, "no session serves it yet");
        assert_eq!(identity(&slot), expected);
        assert!(slot.take_admitting().is_none());

        let (attempt, destination, trust) = slot.take_provisioning().unwrap();
        let JoinStage::Core { directory, .. } = attempt.stage else {
            panic!("the attempt keeps its stage");
        };
        slot = SessionSlot::logging_in(destination, trust, Some(directory));
        assert!(slot.status().connecting && slot.status().owns_directory);

        slot.enter_world();
        assert!(matches!(slot, SessionSlot::Live(_)));
        assert!(!slot.status().connecting && slot.status().owns_directory);
        assert_eq!(identity(&slot), expected);
        assert!(path.is_dir());

        drop(slot.end());
        assert!(matches!(slot, SessionSlot::Idle));
        assert!(slot.destination().is_none());
        assert!(!path.exists());
    }

    /// The core still serves the directory, so ending a session must not remove it.
    #[test]
    fn ending_hands_back_the_directory_from_every_phase_that_owns_one() {
        type Phase = fn(SessionDirectoryGuard, PathBuf) -> SessionSlot;
        let layout = launcher::test_support::scratch("session-slot-ends");
        let phases: [Phase; 4] = [
            |directory, socket_dir| {
                SessionSlot::provisioning(
                    Destination::default(),
                    None,
                    attempt(JoinStage::Core {
                        socket_dir,
                        directory,
                        deadline: Instant::now(),
                    }),
                )
            },
            |directory, socket_dir| {
                SessionSlot::provisioning(
                    Destination::default(),
                    None,
                    attempt(JoinStage::Admission {
                        socket_dir,
                        directory: Some(directory),
                    }),
                )
            },
            |directory, _| SessionSlot::logging_in(Destination::default(), None, Some(directory)),
            |directory, _| {
                SessionSlot::Live(Box::new(LiveSession {
                    directory: Some(directory),
                    ..Default::default()
                }))
            },
        ];
        for (generation, phase) in (1..).zip(phases) {
            let (guard, path) = directory(&layout, generation);
            let mut slot = phase(guard, path.clone());
            let ended = slot.end();
            assert!(matches!(slot, SessionSlot::Idle));
            assert!(
                path.is_dir(),
                "phase {generation} released a served directory"
            );
            drop(ended);
            assert!(!path.exists());
        }
        let (_reply, ready) = crossbeam_channel::bounded(1);
        for mut slot in [
            SessionSlot::Idle,
            SessionSlot::admitting(Destination::default(), intent()),
            SessionSlot::provisioning(
                Destination::default(),
                None,
                attempt(JoinStage::Launcher(ready)),
            ),
        ] {
            assert!(slot.end().is_none());
            assert!(matches!(slot, SessionSlot::Idle));
        }
    }

    /// A friend can be on a Realm, which Discord friends must never be offered, so only the answer
    /// from this session's own core opens the join.
    #[test]
    fn a_friend_join_publishes_only_what_its_own_core_found() {
        use bridge::FriendDestination;
        let friend = format!("{}2535", launcher::menu::FRIEND_ADDRESS_PREFIX);
        let invite = launcher::menu::social::WorldInvite::address(7);
        for (address, found, joinable) in [
            (&friend, FriendDestination::World, true),
            (&friend, FriendDestination::Experience, true),
            (&friend, FriendDestination::Realm, false),
            (&invite, FriendDestination::World, false),
        ] {
            let mut session =
                crate::session::SessionController::default().with_address(Some(address));
            let join = |session: &crate::session::SessionController| {
                session.presence_target().unwrap().join.clone()
            };
            assert_eq!(join(&session), None, "{address} before an answer");
            session.confirm_friend(session.generation + 1, found);
            assert_eq!(join(&session), None, "{address} from another session");
            session.confirm_friend(session.generation, found);
            let expected = joinable.then(|| address.clone());
            assert_eq!(join(&session), expected, "{address} {found:?}");
        }
        let mut local = SessionSlot::Live(Box::new(LiveSession {
            destination: Destination {
                presence: Some(presence_target("friend_xuid/2535", true)),
                identity: Some("local:friend_xuid/2535".into()),
                local_world: true,
            },
            directory: None,
        }));
        local.confirm_friend(FriendDestination::World);
        let presence = local.destination().unwrap().presence.as_ref().unwrap();
        assert_eq!(presence.join, None);
    }

    #[test]
    fn a_world_only_makes_a_join_live() {
        let mut slot = SessionSlot::Idle;
        slot.enter_world();
        assert!(matches!(slot, SessionSlot::Idle));
        slot = SessionSlot::Live(Box::new(LiveSession {
            destination: Destination::remote("example.net:19132"),
            directory: None,
        }));
        slot.enter_world();
        assert_eq!(
            slot.destination().unwrap().identity.as_deref(),
            Some("remote:example.net:19132")
        );
    }
}
