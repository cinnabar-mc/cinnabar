#![forbid(unsafe_code)]

mod client;
mod controls;
mod core_process;
mod facts;
mod forms;
mod interact;
mod items;
mod lifecycle;
mod local_address;
mod messages;
mod motion;
mod session;
mod state;
mod terrain;
mod waits;

use anyhow::{Context, Result};
use client::Client;
use developer_control::{
    protocol::Command,
    server::{ControlServer, Reply},
};
use serde_json::json;
use session::Session;
use std::{
    env,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use waits::Waits;

// One host runs many clients, so resident memory matters more here than in the graphical client.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// An inventory-open reply held until the session it was sent to accepts clicks.
struct Opening {
    reply: Reply,
    deadline: Instant,
    generation: u64,
}

fn main() -> Result<()> {
    let endpoint = PathBuf::from(
        env::var_os(developer_control::ENDPOINT_ENV).context("developer endpoint required")?,
    );
    let root =
        PathBuf::from(env::var_os("CINNABAR_USER_ROOT").context("isolated user root required")?);
    let mut client = Client::new(root, core_process::sibling);
    let server = ControlServer::start(&endpoint)?;
    let mut opening: Option<Opening> = None;
    let mut waits = Waits::default();
    loop {
        for pending in server.drain() {
            if matches!(pending.command, Command::Quit) {
                pending.reply.send(Ok(json!({})));
                return Ok(());
            }
            if matches!(
                pending.command,
                Command::InventoryClose | Command::Disconnect
            ) && let Some(opening) = opening.take()
            {
                opening.reply.send(Err("inventory open cancelled".into()));
            }
            if let Command::WaitFor {
                condition,
                timeout_ms,
                max_ticks,
            } = pending.command
            {
                waits.push(&client, condition, timeout_ms, max_ticks, pending.reply);
                continue;
            }
            let open = matches!(pending.command, Command::InventoryOpen);
            if open && opening.is_some() {
                pending.reply.send(Err("inventory opening".into()));
                continue;
            }
            let result = client
                .command(pending.command)
                .map_err(|e| format!("{e:#}"));
            if open && result.is_ok() && !client.session().is_some_and(Session::inventory_ready) {
                opening = Some(Opening {
                    reply: pending.reply,
                    deadline: Instant::now() + Duration::from_secs(5),
                    generation: client.generation(),
                });
            } else {
                pending.reply.send(result);
            }
        }
        client.advance();
        waits.poll(&client);
        if let Some(waiting) = opening.take() {
            match client.session() {
                // The inventory key can close it again before it is ready.
                Some(session)
                    if client.generation() != waiting.generation
                        || !session.inventory_is_open() =>
                {
                    waiting.reply.send(Err("inventory open cancelled".into()));
                }
                Some(session) if session.inventory_ready() => {
                    waiting.reply.send(Ok(client.state()));
                }
                Some(_) if Instant::now() < waiting.deadline => opening = Some(waiting),
                _ => {
                    client.fail("inventory unavailable".into());
                    waiting.reply.send(Err("inventory unavailable".into()));
                }
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
}
