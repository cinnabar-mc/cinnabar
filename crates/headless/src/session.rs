use crate::{items::Items, motion::Motion, terrain::Terrain};
use anyhow::{Context, Result, bail, ensure};
use client_session::{
    NetworkConfig, NetworkControlEvent as Control, NetworkHandle, PreparedSession, WorldIngress,
};
use developer_control::protocol::Command as Request;
use gameplay::movement::PhysicsCollisionRegistries;
use gameplay::movement::bootstrap::StartGamePhysics;
use protocol::{ClientRandomId, ClientSkin, LoginSettings, WorldEvent};
use serde_json::{Value, json};
use simulation_clock::{TICK_DURATION, identity::SessionGeneration};
use std::{
    env,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Core(Child);

#[cfg(unix)]
fn core_ready(dir: &Path) -> bool {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    // The core sets 0600 after listen. The socket path is visible as early as bind.
    bridge::session_endpoint_path(dir)
        .symlink_metadata()
        .is_ok_and(|metadata| {
            metadata.file_type().is_socket() && metadata.permissions().mode() & 0o777 == 0o600
        })
}

#[cfg(not(unix))]
use bridge::bridge_endpoint_exists as core_ready;

impl Drop for Core {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            if let Ok(Some(_)) = self.0.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Session {
    network: NetworkHandle<usize>,
    terrain: Option<Terrain>,
    next: Instant,
    items: Option<Items>,
    identity: protocol::session_wire::SessionIdentity,
    chat_sequence: u64,
    chat: std::collections::VecDeque<String>,
    _core: Core,
    _dir: tempfile::TempDir,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.network.shutdown();
    }
}

impl Session {
    pub fn start(root: &Path, address: String, generation: u64) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let cache = root.join("data/resource-packs/v1/objects");
        std::fs::create_dir_all(&cache)?;
        let mut core = Core(
            Command::new(env::current_exe()?.with_file_name("bedrock-core"))
                .arg("-socket-dir")
                .arg(dir.path())
                .arg("-upstream")
                .arg(&address)
                .arg("-resource-pack-cache-dir")
                .arg(&cache)
                .stdin(Stdio::piped())
                .spawn()?,
        );
        let end = Instant::now() + bridge::CORE_START_TIMEOUT;
        while !core_ready(dir.path()) {
            ensure!(core.0.try_wait()?.is_none(), "core exited before startup");
            ensure!(Instant::now() < end, "core startup timed out");
            thread::sleep(Duration::from_millis(5));
        }
        let config = NetworkConfig {
            socket_dir: dir.path().to_owned(),
            session_generation: SessionGeneration::new(generation),
            display_name: "Headless".to_owned(),
            client_random_id: ClientRandomId::new(i64::from(std::process::id())).unwrap(),
            client_blob_cache: None,
            packet_capture: None,
            player_skin: ClientSkin {
                id: "Headless".to_owned(),
                rgba8: vec![255; 64 * 64 * 4],
                width: 64,
                height: 64,
                arm_size: "wide".to_owned(),
                cape: None,
                geometry: None,
            },
            login_settings: LoginSettings {
                server_address: address,
                resource_pack_cache_dir: Some(cache),
                ..Default::default()
            },
        };
        let network = client_session::spawn_network(
            config,
            |handoff, data, cancelled| {
                if cancelled() {
                    return None;
                }
                let prep = pack_runtime::prepare_session_packs(handoff, data, 0);
                let count = match &prep.admission {
                    resource_pack::PackAdmission::None => 0,
                    resource_pack::PackAdmission::Validated(stack) => stack.packs().len(),
                };
                prep.prepare_application(
                    |_| {
                        (!cancelled()).then_some(PreparedSession {
                            custom_blocks: prep.inputs.blocks.clone(),
                            packs_applied: prep.has_applied_packs(),
                            packs: count,
                        })
                    },
                    |_| {},
                )
                .map(|result| result.map_err(|e| format!("{e:?}")))
            },
            Default::default(),
            None,
        )?;
        Ok(Self {
            network,
            terrain: None,
            items: None,
            identity: Default::default(),
            chat_sequence: 0,
            chat: Default::default(),
            next: Instant::now(),
            _core: core,
            _dir: dir,
        })
    }
    pub fn command(&mut self, command: Request) -> Result<Value> {
        let t = self.terrain.as_mut().context("world is loading")?;
        let items = self.items.as_mut().context("inventory is loading")?;
        let net = &self.network;
        let mut reply = json!({});
        match command {
            Request::Input(mut input) => {
                if let Some(slot) = input.hotbar.take() {
                    ensure!(input == Default::default(), "select the hotbar separately");
                    items.select(slot, net)?;
                } else {
                    t.motion.controls.apply(&input, t.motion.rotation)?;
                }
            }
            Request::Chat { text } => {
                let packet = protocol::chat_input_packet(
                    &self.identity.display_name,
                    &self.identity.xuid,
                    &text,
                )
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                self.chat_sequence += 1;
                net.send_chat_packet(items.session.session_id(), self.chat_sequence, None, packet)
                    .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            }
            Request::InventoryOpen => {
                items.open()?;
                items.flush(net)?;
                reply = self.state();
            }
            Request::InventoryClose => {
                let ledger = items.session.ledger_mut();
                if ledger.window_kind().is_some() {
                    ledger.request_storage_close();
                } else {
                    ledger.request_personal_close();
                }
                items.flush(net)?;
                reply = json!({"closed":!items.is_open(),"inventory":items.snapshot()});
            }
            Request::InventoryClick(click) => {
                let id = items.click(click)?;
                items.flush(net)?;
                reply = json!({"request_id":id,"inventory":items.snapshot()});
            }
            Request::Inventory => return Ok(items.snapshot()),
            _ => bail!("unsupported command for renderer-free client"),
        }
        self.network.flush_frame();
        Ok(reply)
    }
    pub fn inventory_ready(&self) -> bool {
        self.items
            .as_ref()
            .is_some_and(|items| items.session.ledger().screen_accepts_gestures())
    }
    pub fn state(&self) -> Value {
        let ignored = self.terrain.as_ref().map(|t| &t.ignored);
        match &self.terrain {
            Some(t) if t.motion.ticker.sent_physics_packet_count() > 0 => {
                json!({
                    "session_active": true,
                    "in_world": true,
                    "screens": if self.items.as_ref().is_some_and(Items::is_open) {vec!["Inventory"]} else {vec!["Gameplay"]},
                    "driven": t.motion.controls.driven(),
                    "feet": t.motion.physics.render_feet_position(),
                    "eye": t.motion.physics.render_eye_position(),
                    "rotation": {"yaw":t.motion.rotation[1],"pitch":t.motion.rotation[0]},
                    "inventory":self.items.as_ref().map(Items::snapshot),
                    "server_position": t.authority.resolved_server_position().position,
                    "chat":self.chat,
                    "tick": t.motion.ticker.sent_physics_packet_count(),
                    "grounded": t.motion.physics.state().is_some_and(|s|s.on_ground),
                    "packs": t.packs,
                    "ignored_events": ignored
                })
            }
            _ => json!({
                "session_active": true,
                "in_world": false,
                "screens": ["Loading"],
                "ignored_events": ignored
            }),
        }
    }
    pub fn pump(&mut self, physics: &mut PhysicsCollisionRegistries) -> Result<()> {
        let net = &mut self.network;
        while let Ok(event) = net.control_events_mut().try_recv() {
            match event {
                Control::Bootstrap {
                    world,
                    identity,
                    inventory,
                    item_registry,
                    player_game_mode,
                    player_rotation,
                    overworld_range,
                    packs,
                    session_generation,
                    rewind_history_size,
                    base_game_version,
                    custom_blocks,
                    ..
                } => {
                    self.identity = identity;
                    let mut session = inventory::InventorySession::new(session_generation.get());
                    session
                        .publish_local_runtime_id(
                            session_generation.get(),
                            world.local_player_runtime_id,
                        )
                        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                    ensure!(
                        session.publish_bootstrap_inventory(item_registry, inventory),
                        "invalid inventory authority"
                    );
                    self.items = Some(Items::new(session, player_game_mode));
                    let registration = physics
                        .begin_session_blocks(&custom_blocks, world.block_network_ids_are_hashes);
                    ensure!(registration.supported, "unsupported collision palette");
                    let motion = Motion::new(
                        net,
                        StartGamePhysics {
                            session_generation: session_generation.get(),
                            position: world.player_position,
                            rewind_history_size,
                            base_game_version,
                            auto_fly: false,
                            collision_registry_complete: physics.is_complete(),
                        },
                        player_rotation,
                    )?;
                    self.terrain = Some(Terrain::new(
                        world,
                        motion,
                        overworld_range,
                        packs,
                        registration,
                        &custom_blocks,
                    )?);
                    ensure!(net.finish_loading(), "loading queue full");
                    net.flush_frame();
                    self.next = Instant::now();
                }
                Control::PhysicsPacketSent { identity } => {
                    if let Some(t) = &mut self.terrain {
                        t.motion.ticker.acknowledge_physics_send(identity);
                    }
                }
                Control::PhysicsPacketCancelled {
                    identity,
                    definitely_unsent,
                } => {
                    if let Some(t) = &mut self.terrain {
                        t.motion
                            .ticker
                            .resolve_cancelled_physics_send(identity, definitely_unsent);
                    }
                }
                Control::ChatPacketSendFailed { message, .. } | Control::Failed { message, .. } => {
                    bail!("{message}")
                }
                Control::Transferred { .. } | Control::Stopped { .. } => bail!("session ended"),
                _ => {}
            }
        }
        ensure!(
            !net.control_events_mut().is_closed(),
            "network worker stopped"
        );
        let Some(t) = &mut self.terrain else {
            return Ok(());
        };
        let items = self.items.as_mut().context("missing inventory")?;
        let session = &mut items.session;
        let mut budget = 256;
        while t.answer_latency_probe(net)? && budget > 0 {
            budget -= 1;
            let Ok(ingress) = net.world_events_mut().try_recv() else {
                break;
            };
            t.motion.sequence = ingress.identity().1;
            match ingress {
                WorldIngress::LevelChunk { event, payload, .. } => {
                    t.column(&event, &payload)?;
                    net.record_level_chunk_consumed();
                }
                WorldIngress::Event(item) => {
                    net.record_readiness_event_consumed(&item.event);
                    match item.event {
                        WorldEvent::Inventory(event) => {
                            session
                                .enqueue_inventory_event(
                                    session.session_id(),
                                    t.motion.sequence,
                                    event,
                                )
                                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                            session.drain_pending_inventory();
                        }
                        WorldEvent::ItemActor(protocol::ItemActorEvent::Registry(registry)) => {
                            session
                                .enqueue_item_registry_event(
                                    session.session_id(),
                                    t.motion.sequence,
                                    registry,
                                )
                                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                            session.drain_pending_inventory();
                        }
                        WorldEvent::Equipment(event)
                            if Some(event.actor_runtime_id) == session.local_runtime_id() =>
                        {
                            session.retain_local_selected_equipment(t.motion.sequence, event);
                        }
                        WorldEvent::Ui(event) => {
                            let mut append = |text: &str| {
                                if self.chat.len() == 16 {
                                    self.chat.pop_front();
                                }
                                self.chat.push_back(text.chars().take(1024).collect());
                            };
                            match event {
                                protocol::UiEvent::Text(text) => append(&text.message),
                                protocol::UiEvent::RawText(raw) => append(&raw.text.message),
                                protocol::UiEvent::CommandOutput(output) => {
                                    for msg in output.messages.iter() {
                                        append(&msg.message_id);
                                    }
                                }
                                event => t.ignore(&event),
                            }
                        }
                        event => t.apply(event, physics)?,
                    }
                }
                WorldIngress::FastTransferBarrier { .. } => bail!("transfer unsupported"),
            }
        }
        let now = Instant::now();
        if now >= self.next {
            items.flush(net)?;
            self.next = (self.next + TICK_DURATION).max(now);
            t.step(physics, net)?;
            net.advance_simulation(TICK_DURATION);
        }
        net.flush_frame();
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs::{Permissions, set_permissions},
        os::unix::{fs::PermissionsExt, net::UnixListener},
    };

    #[test]
    fn socket_path_alone_does_not_publish_a_ready_core() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = bridge::session_endpoint_path(dir.path());
        let _listener = UnixListener::bind(&path)?;
        set_permissions(&path, Permissions::from_mode(0o700))?;
        assert!(!core_ready(dir.path()));
        set_permissions(&path, Permissions::from_mode(0o600))?;
        assert!(core_ready(dir.path()));
        Ok(())
    }
}

#[cfg(test)]
mod state_tests {
    use super::*;
    use crate::terrain::{registries, tests::fixture};

    /// Server state this client does not model must show up in `state`.
    #[test]
    fn state_counts_ignored_events_by_name() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        for event in [
            WorldEvent::ServerPolicy(Default::default()),
            WorldEvent::PublisherUpdate(protocol::PublisherUpdateEvent {
                center: [0; 3],
                radius_blocks: 64,
            }),
            WorldEvent::ServerPolicy(Default::default()),
        ] {
            terrain.apply(event, &physics)?;
        }
        let idle = Command::new(env::current_exe()?)
            .arg("--list")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let session = Session {
            network: NetworkHandle::disconnected(),
            terrain: Some(terrain),
            next: Instant::now(),
            items: None,
            identity: Default::default(),
            chat_sequence: 0,
            chat: Default::default(),
            _core: Core(idle),
            _dir: tempfile::tempdir()?,
        };
        assert_eq!(
            session.state()["ignored_events"],
            json!({"PublisherUpdate": 1, "ServerPolicy": 2})
        );
        Ok(())
    }
}
