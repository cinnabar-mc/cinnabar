//! Carries one session at a time across joins, transfers and disconnects.

use crate::{
    core_process::{CoreCommand, CoreSlot},
    local_address,
    session::Session,
};
use anyhow::{Context, Result, bail, ensure};
use client_session::{MAX_TRANSFER_CHAIN_HOPS, SessionTransferTarget, connection::core_target};
use developer_control::protocol::{Command, InputCommand};
use gameplay::movement::PhysicsCollisionRegistries;
use serde_json::{Value, json};
use std::path::PathBuf;

pub struct Client {
    /// Tables of the last joined server's block ID mode; none before the first world.
    physics: Option<PhysicsCollisionRegistries>,
    root: PathBuf,
    // Dropped before the core, so the server hears the player leave.
    session: Option<Session>,
    core: CoreSlot,
    generation: u64,
    transfers_left: u32,
    /// Ticks run by every session so far, so a wait can span a transfer.
    ticks: u64,
    failure: Option<String>,
}

impl Client {
    pub fn new(root: PathBuf, core: CoreCommand) -> Self {
        Self {
            physics: None,
            root,
            core: CoreSlot::new(core),
            session: None,
            generation: 0,
            transfers_left: 0,
            ticks: 0,
            failure: None,
        }
    }

    /// Client ticks run so far, across sessions.
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Why the last session ended, until the next join or disconnect.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// The snapshot of the current session, if there is one.
    pub fn state(&self) -> Value {
        match &self.session {
            Some(session) => session.state(self.physics.as_ref()),
            None => json!({
                "in_world": false,
                "session_active": false,
                "driven": false,
                "primitive_shapes": {"shapes": 0, "skipped_entries": 0},
            }),
        }
    }

    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    /// Identifies the current session; every join and followed transfer changes it.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn command(&mut self, command: Command) -> Result<Value> {
        match command {
            Command::Connect {
                address,
                auth_cache: None,
            } => {
                ensure!(self.session.is_none(), "disconnect before joining again");
                let address = local_address::parse(&address)?;
                self.failure = None;
                self.transfers_left = MAX_TRANSFER_CHAIN_HOPS;
                self.join(address.to_string(), false)?;
            }
            Command::Disconnect => {
                self.session = None;
                self.failure = None;
            }
            Command::Input(input)
                if self.session.is_none()
                    && input
                        == (InputCommand {
                            release_all: true,
                            release_control: true,
                            ..Default::default()
                        }) => {}
            Command::State => {
                if let Some(error) = &self.failure {
                    bail!("{error}")
                }
                return Ok(self.state());
            }
            command => {
                return self
                    .session
                    .as_mut()
                    .context("no active session")?
                    .command(command, self.physics.as_ref());
            }
        }
        Ok(json!({}))
    }

    /// Runs the session, following a server transfer; any failure ends it.
    pub fn advance(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        let before = session.ticks();
        // The core asks about a server only while it joins, before any world arrives.
        let trusted = if session.terrain.is_none() {
            self.core.answer_trust()
        } else {
            Ok(())
        };
        let pumped = trusted.and_then(|()| session.pump(&mut self.physics));
        self.ticks += session.ticks() - before;
        let outcome = match pumped {
            Ok(None) => return,
            Ok(Some(target)) => self.follow(&target),
            Err(error) => Err(error),
        };
        if let Err(error) = outcome {
            self.fail(format!("{error:#}"));
        }
    }

    /// Ends the session, keeping the first failure for `state` to report.
    pub fn fail(&mut self, message: String) {
        self.session = None;
        self.failure.get_or_insert(message);
    }

    fn follow(&mut self, target: &SessionTransferTarget) -> Result<()> {
        let address = local_address::resolve(&target.host, target.port)
            .with_context(|| format!("server transfer to {}:{}", target.host, target.port))?;
        self.transfers_left = self
            .transfers_left
            .checked_sub(1)
            .context("server transfer limit reached")?;
        self.join(address.to_string(), !target.loopback)
    }

    /// Starts a session at `address` on the shared core, carrying nothing over from the last.
    fn join(&mut self, address: String, requires_server_trust: bool) -> Result<()> {
        self.session = None;
        self.generation += 1;
        let target = core_target(&address, requires_server_trust);
        let core = self.core.select(&self.root, &target)?;
        self.session = Some(Session::start(core, address, self.generation)?);
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests;
