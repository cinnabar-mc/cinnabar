mod controls;
mod items;
mod motion;
mod session;
mod terrain;

use anyhow::{Context, Result, bail, ensure};
use developer_control::{
    protocol::{Command, InputCommand},
    server::{ControlServer, Reply},
};
use gameplay::movement::PhysicsCollisionRegistries;
use serde_json::{Value, json};
use session::Session;
use std::{
    env,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

struct Client {
    physics: PhysicsCollisionRegistries,
    root: PathBuf,
    session: Option<Session>,
    generation: u64,
    failure: Option<String>,
}

impl Client {
    fn command(&mut self, command: Command) -> Result<Value> {
        match command {
            Command::Connect {
                address,
                auth_cache: None,
            } => {
                ensure!(self.session.is_none(), "disconnect before joining again");
                let addr: std::net::SocketAddr = address.parse()?;
                ensure!(addr.ip().is_loopback(), "local fixtures only");
                self.generation += 1;
                self.failure = None;
                self.session = Some(Session::start(&self.root, address, self.generation)?);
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
                return Ok(match &self.session {
                    Some(session) => session.state(),
                    None => json!({"in_world":false, "session_active":false, "driven":false}),
                });
            }
            command => {
                return self
                    .session
                    .as_mut()
                    .context("no active session")?
                    .command(command);
            }
        }
        Ok(json!({}))
    }
}

fn main() -> Result<()> {
    let endpoint = PathBuf::from(
        env::var_os(developer_control::ENDPOINT_ENV).context("developer endpoint required")?,
    );
    let root =
        PathBuf::from(env::var_os("CINNABAR_USER_ROOT").context("isolated user root required")?);
    let mut client = Client {
        physics: terrain::registries()?,
        root,
        session: None,
        generation: 0,
        failure: None,
    };
    let server = ControlServer::start(&endpoint)?;
    let mut opening: Option<(Reply, Instant)> = None;
    loop {
        for pending in server.drain() {
            if matches!(pending.command, Command::Quit) {
                pending.reply.send(Ok(json!({})));
                return Ok(());
            }
            if matches!(
                pending.command,
                Command::InventoryClose | Command::Disconnect
            ) && let Some((reply, _)) = opening.take()
            {
                reply.send(Err("inventory open cancelled".into()));
            }
            let open = matches!(pending.command, Command::InventoryOpen);
            if open && opening.is_some() {
                pending.reply.send(Err("inventory opening".into()));
                continue;
            }
            let result = client
                .command(pending.command)
                .map_err(|e| format!("{e:#}"));
            if open
                && result.is_ok()
                && !client
                    .session
                    .as_ref()
                    .is_some_and(Session::inventory_ready)
            {
                opening = Some((pending.reply, Instant::now() + Duration::from_secs(5)));
            } else {
                pending.reply.send(result);
            }
        }
        if let Some(session) = &mut client.session
            && let Err(error) = session.pump(&mut client.physics)
        {
            client.failure = Some(format!("{error:#}"));
            client.session = None;
        }
        if let Some((reply, deadline)) = opening.take() {
            match client.session.as_ref() {
                Some(session) if session.inventory_ready() => reply.send(Ok(session.state())),
                Some(_) if Instant::now() < deadline => opening = Some((reply, deadline)),
                _ => {
                    client.session = None;
                    client
                        .failure
                        .get_or_insert_with(|| "inventory unavailable".into());
                    reply.send(Err("inventory unavailable".into()));
                }
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
}
