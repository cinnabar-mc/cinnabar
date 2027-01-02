use crate::{
    core_process::Core,
    items::Items,
    messages::Messages,
    motion::Motion,
    terrain::{Terrain, WorldStart, session_registries},
};
use anyhow::{Context, Result, bail, ensure};
use assets::NetworkIdMode;
use client_session::{
    NetworkConfig, NetworkControlEvent as Control, NetworkHandle, PreparedSession,
    SessionTransferTarget, WorldIngress,
};
use developer_control::protocol::Command as Request;
use gameplay::movement::PhysicsCollisionRegistries;
use gameplay::movement::bootstrap::StartGamePhysics;
use player_state::PlayerState;
use protocol::{ClientRandomId, ClientSkin, LoginSettings, WorldEvent};
use serde_json::{Value, json};
use simulation_clock::{TICK_DURATION, identity::SessionGeneration};
use std::time::Instant;

pub struct Session {
    network: NetworkHandle<usize>,
    pub(crate) terrain: Option<Terrain>,
    next: Instant,
    /// Ticks run by this session, including while its world loads.
    ticks: u64,
    identity: protocol::session_wire::SessionIdentity,
    chat_sequence: u64,
    pub(crate) messages: Messages,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.network.shutdown();
    }
}

impl Session {
    /// Joins the server `core` selected for this session, whose address login repeats.
    pub fn start(core: &Core, address: String, generation: u64) -> Result<Self> {
        let config = NetworkConfig {
            socket_dir: core.socket_dir().to_owned(),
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
                resource_pack_cache_dir: Some(core.pack_cache().to_owned()),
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
        Ok(Self::new(network))
    }

    /// A session still waiting for its world.
    fn new(network: NetworkHandle<usize>) -> Self {
        Self {
            network,
            terrain: None,
            ticks: 0,
            identity: Default::default(),
            chat_sequence: 0,
            messages: Default::default(),
            next: Instant::now(),
        }
    }

    /// A session already in `terrain`, over a network the test drives.
    #[cfg(test)]
    pub(crate) fn fixture(network: NetworkHandle<usize>, terrain: Terrain) -> Self {
        let mut session = Self::new(network);
        session.terrain = Some(terrain);
        session
    }

    /// How many ticks this session has run.
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    pub fn command(
        &mut self,
        command: Request,
        physics: Option<&PhysicsCollisionRegistries>,
    ) -> Result<Value> {
        let t = self.terrain.as_mut().context("world is loading")?;
        let now = t.now_millis();
        let net = &self.network;
        ensure!(
            !t.forms.is_open()
                || !matches!(
                    command,
                    Request::InventoryOpen | Request::InventoryClose | Request::InventoryClick(_)
                ),
            "answer or close the open form first"
        );
        let mut reply = json!({});
        match command {
            Request::Input(mut input) => {
                if let Some(slot) = input.hotbar.take() {
                    ensure!(input == Default::default(), "select the hotbar separately");
                    t.items.select(slot, net)?;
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
                net.send_chat_packet(
                    t.items.player.inventory.session_id(),
                    self.chat_sequence,
                    None,
                    packet,
                )
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            }
            Request::InventoryOpen => {
                t.items.open()?;
                t.items.flush(net, now)?;
                reply = self.state(physics);
            }
            Request::InventoryClose => {
                t.items.close();
                t.items.flush(net, now)?;
                reply = json!({"closed":!t.items.is_open(),"inventory":t.items.snapshot()});
            }
            Request::InventoryClick(click) => {
                let id = t.items.click(click, Some(t.authority.inventory_ui()))?;
                t.items.flush(net, now)?;
                reply = json!({"request_id":id,"inventory":t.items.snapshot()});
            }
            Request::Inventory => return Ok(t.items.snapshot()),
            Request::FormRespond { form_id, answer } => {
                let session = t.items.player.inventory.session_id();
                t.forms.respond(form_id, &answer, |packet| {
                    net.send_form_packet(session, packet)
                })?;
            }
            _ => bail!("unsupported command for renderer-free client"),
        }
        self.network.flush_frame();
        Ok(reply)
    }

    pub fn inventory_ready(&self) -> bool {
        self.terrain.as_ref().is_some_and(|t| {
            t.items.is_open() && t.items.player.inventory.ledger().screen_accepts_gestures()
        })
    }

    /// Runs due work, returning the target once the server transfers the player elsewhere. A
    /// world's arrival leaves its server's tables in `physics`.
    pub fn pump(
        &mut self,
        physics: &mut Option<PhysicsCollisionRegistries>,
    ) -> Result<Option<SessionTransferTarget>> {
        if let Some(target) = self.drain_controls(physics)? {
            return Ok(Some(target));
        }
        let played = self.play(physics.as_ref());
        // The worker reports why it ended before its closed queue fails a send.
        if played.is_err()
            && let Some(target) = self.drain_controls(physics)?
        {
            return Ok(Some(target));
        }
        played.map(|()| None)
    }

    fn drain_controls(
        &mut self,
        physics: &mut Option<PhysicsCollisionRegistries>,
    ) -> Result<Option<SessionTransferTarget>> {
        let net = &mut self.network;
        while let Ok(event) = net.control_events_mut().try_recv() {
            match event {
                Control::Bootstrap {
                    world,
                    identity,
                    inventory,
                    item_registry,
                    player_game_mode,
                    world_default_game_mode,
                    player_game_mode_uses_world_default,
                    offhand_parity,
                    server_authoritative_block_breaking,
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
                    let mut player = PlayerState::new(session_generation.get());
                    player
                        .inventory
                        .ledger_mut()
                        .set_offhand_parity(offhand_parity);
                    player
                        .inventory
                        .publish_local_runtime_id(
                            session_generation.get(),
                            world.local_player_runtime_id,
                        )
                        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                    ensure!(
                        player
                            .inventory
                            .publish_bootstrap_inventory(item_registry.clone(), inventory),
                        "invalid inventory authority"
                    );
                    player.facts.publish_bootstrap_game_modes(
                        player_game_mode,
                        world_default_game_mode
                            .hud_mode()
                            .unwrap_or(protocol::PlayerGameMode::Unknown),
                        player_game_mode_uses_world_default,
                    );
                    player.facts.install_block_breaking_mode(
                        session_generation.get(),
                        server_authoritative_block_breaking,
                        true,
                    );
                    let mode = if world.block_network_ids_are_hashes {
                        NetworkIdMode::Hashed
                    } else {
                        NetworkIdMode::Sequential
                    };
                    let physics = session_registries(physics, mode)?;
                    let registration = physics
                        .begin_session_blocks(&custom_blocks, world.block_network_ids_are_hashes);
                    ensure!(registration.supported, "unsupported collision palette");
                    player.inventory.ledger_mut().set_block_palette(
                        world.block_network_ids_are_hashes,
                        registration.remap.clone(),
                    );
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
                        world.dimension,
                    )?;
                    let mut terrain = Terrain::new(WorldStart {
                        world,
                        motion,
                        items: Items::new(player),
                        item_registry,
                        overworld: overworld_range,
                        base_game_version,
                        packs,
                        blocks: registration,
                        custom_blocks: &custom_blocks,
                    })?;
                    terrain
                        .authority
                        .set_world_default_game_mode(world_default_game_mode);
                    terrain
                        .authority
                        .set_local_game_mode_follows_default(player_game_mode_uses_world_default);
                    self.terrain = Some(terrain);
                    // Some servers send terrain only to a player who has finished loading.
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
                Control::Transferred { target, .. } => return Ok(Some(target)),
                Control::Stopped { .. } => bail!("session ended"),
                // Headless already queues initialization at bootstrap.
                Control::StartupInitializationSent
                | Control::SubChunkRequestSent { .. }
                | Control::ChatPacketSent { .. }
                | Control::BlobCacheTelemetry { .. } => {}
            }
        }
        ensure!(
            !net.control_events_mut().is_closed(),
            "network worker stopped"
        );
        Ok(None)
    }

    fn play(&mut self, physics: Option<&PhysicsCollisionRegistries>) -> Result<()> {
        if let Some(physics) = physics {
            self.receive(physics)?;
        }
        let now = Instant::now();
        if now >= self.next {
            self.next = (self.next + TICK_DURATION).max(now);
            self.tick(physics)?;
        }
        self.network.flush_frame();
        Ok(())
    }

    /// Applies what the server has sent, up to a bounded amount of it.
    fn receive(&mut self, physics: &PhysicsCollisionRegistries) -> Result<()> {
        let net = &mut self.network;
        let Some(t) = &mut self.terrain else {
            return Ok(());
        };
        let mut budget = 256;
        while t.answer_latency_probe(net)? && t.lifecycle.complete_respawn(net)? && budget > 0 {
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
                    apply(t, &mut self.messages, item.event, physics)?;
                }
                WorldIngress::FastTransferBarrier { .. } => bail!("transfer unsupported"),
            }
        }
        Ok(())
    }

    /// Runs one client tick; without a world only time passes.
    pub(crate) fn tick(&mut self, physics: Option<&PhysicsCollisionRegistries>) -> Result<()> {
        self.ticks += 1;
        if let Some((t, physics)) = self.terrain.as_mut().zip(physics) {
            let now = t.now_millis();
            t.items.flush(&self.network, now)?;
            t.step(physics, &self.network)?;
            self.network.advance_simulation(TICK_DURATION);
        }
        Ok(())
    }
}

/// Names an inventory ingress error.
fn refused(error: inventory::InventoryIngressError) -> anyhow::Error {
    anyhow::anyhow!("{error:?}")
}

/// Routes one server event to the inventory, retained text or the world.
pub(crate) fn apply(
    t: &mut Terrain,
    messages: &mut Messages,
    event: WorldEvent,
    physics: &PhysicsCollisionRegistries,
) -> Result<()> {
    let sequence = t.motion.sequence;
    let inventory = &mut t.items.player.inventory;
    match event {
        WorldEvent::Inventory(event) if !t.authority.admits_inventory(&event) => {}
        WorldEvent::Inventory(event) => {
            let event = match t.authority.block_network_id(t.authority.air_block_id()) {
                Some(air) => event.without_air_blocks(air),
                None => event,
            };
            inventory
                .enqueue_inventory_event(inventory.session_id(), sequence, event)
                .map_err(refused)?;
            inventory.drain_pending_inventory();
        }
        WorldEvent::ItemActor(protocol::ItemActorEvent::Registry(registry)) => {
            inventory
                .enqueue_item_registry_event(inventory.session_id(), sequence, registry.clone())
                .map_err(refused)?;
            inventory.drain_pending_inventory();
            t.replace_items(registry);
        }
        WorldEvent::Equipment(event)
            if Some(event.actor_runtime_id) == inventory.local_runtime_id() =>
        {
            inventory.retain_local_selected_equipment(sequence, event);
        }
        WorldEvent::Ui(event) if messages.receive(&event) => {}
        event => t.apply(event, physics)?,
    }
    Ok(())
}

#[cfg(test)]
mod state_tests {
    use super::*;
    use crate::terrain::tests::{fixture, registries};
    use protocol::UiEvent;
    use render_api::primitive_shapes::{
        PrimitiveShapeChange, PrimitiveShapeData, PrimitiveShapeKind, PrimitiveShapeUpdate,
        PrimitiveShapesEvent,
    };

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
        let session = Session::fixture(NetworkHandle::disconnected(), terrain);
        assert_eq!(
            session.state(Some(&physics))["ignored_events"],
            json!({"PublisherUpdate": 1, "ServerPolicy": 2})
        );
        Ok(())
    }

    /// Unhandled UI events must stay distinguishable instead of all counting as `Ui`.
    #[test]
    fn ignored_ui_events_keep_their_own_names() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        let mut messages = Messages::default();
        for event in [
            UiEvent::ShowCredits(protocol::ShowCreditsEvent { runtime_id: 1 }),
            UiEvent::Objective(protocol::ObjectiveEvent::Remove {
                objective_name: "kills".into(),
            }),
            UiEvent::ShowCredits(protocol::ShowCreditsEvent { runtime_id: 1 }),
        ] {
            apply(&mut terrain, &mut messages, WorldEvent::Ui(event), &physics)?;
        }
        assert_eq!(
            json!(terrain.ignored),
            json!({"Objective": 1, "ShowCredits": 2})
        );
        Ok(())
    }

    #[test]
    fn state_counts_the_shapes_a_server_draws() -> Result<()> {
        let mut rig = crate::interact::tests::Rig::new(crate::items::tests::holding(3))?;
        let line = |network_id| {
            PrimitiveShapeChange::Upsert(PrimitiveShapeUpdate {
                network_id,
                kind: PrimitiveShapeKind::Line,
                location: None,
                rotation: None,
                scale: None,
                color: None,
                total_time_left: None,
                maximum_render_distance: None,
                dimension: None,
                attached_actor: None,
                data: PrimitiveShapeData::None,
            })
        };
        for changes in [
            vec![line(1), line(2), line(2)],
            vec![PrimitiveShapeChange::Remove { network_id: 1 }],
        ] {
            let event = PrimitiveShapesEvent {
                changes,
                skipped_entries: 1,
            };
            rig.terrain
                .apply(WorldEvent::PrimitiveShapes(event), &rig.physics)?;
        }
        let session = Session::fixture(rig.net, rig.terrain);
        let state = session.state(Some(&rig.physics));
        assert_eq!(
            state["primitive_shapes"],
            json!({"shapes": 1, "skipped_entries": 2})
        );
        Ok(())
    }

    /// A script reads these names, which match the graphical client's snapshot.
    #[test]
    fn state_reports_the_player_world_and_inventory() -> Result<()> {
        let rig = crate::interact::tests::Rig::new(crate::items::tests::holding(3))?;
        let mut session = Session::fixture(rig.net, rig.terrain);
        session.terrain.as_mut().unwrap().items.health = Some([12., 20.]);
        let state = session.state(Some(&rig.physics));
        assert_eq!(state["in_world"], true);
        assert_eq!(state["player_motion"]["on_ground"], true);
        assert_eq!(state["player_motion"]["mode"], "Walking");
        let selected = &state["player_motion"]["selected_item"];
        assert_eq!(selected["network_id"], 1);
        assert_eq!(selected["identifier"], state["held_item"]["identifier"]);
        assert_eq!(state["player_motion"]["dimension_transfer"], false);
        assert_eq!(state["player_motion"]["respawn_input_held"], false);
        assert_eq!(
            state["player_motion"]["velocity"].as_array().map(Vec::len),
            Some(3)
        );
        assert_eq!(state["health"], json!({"current": 12.0, "maximum": 20.0}));
        assert_eq!(state["hunger"], Value::Null);
        assert_eq!(state["game_mode"], "Survival");
        assert_eq!(state["dimension"], 0);
        assert_eq!(state["chunks"]["loaded_columns"], 9);
        assert_eq!(state["actor_count"], 0);
        assert_eq!(state["held_item"]["count"], 3);
        assert_eq!(state["inventory"]["screen"], Value::Null);
        assert_eq!(state["chat"], json!([]));
        assert_eq!(state["protocol"]["ticks_dropped"], 0);
        assert_eq!(state["form"], Value::Null);
        Ok(())
    }
}
