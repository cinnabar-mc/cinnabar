use crate::{
    forms::Forms,
    interact::{AimScene, Interactions, Scene, destroy::PackDestroy},
    items::Items,
    lifecycle::Lifecycle,
    motion::Motion,
};
use anyhow::{Result, bail, ensure};
use assets::NetworkIdMode;
use client_session::{NetworkHandle, PacketSendError};
use client_world::{WorldAuthority, sub_chunk_requests::SubChunkRequestPacker};
use gameplay::movement::{
    PhysicsCollisionRegistries, PhysicsFrameHold, session_blocks::SessionBlockRegistration,
};
use simulation_clock::TICK_DURATION;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    fmt::{self, Write},
    sync::Arc,
    time::Duration,
};

use protocol::{
    BatchSendError, ChangeDimensionEvent, DimensionRange, HudEvent, LevelChunkEvent,
    LevelChunkMode, SubChunkResult, UiEvent, WorldEvent,
};
use render_api::primitive_shapes::PrimitiveShapeChange;
use world::{BlockIds, ChunkKey, SubChunkKey};

/// Returns the block tables for `mode`, reusing `held` only when it has them. Otherwise its
/// tables are freed before the new ones are built, so two modes are never in memory together.
pub fn session_registries(
    held: &mut Option<PhysicsCollisionRegistries>,
    mode: NetworkIdMode,
) -> Result<&mut PhysicsCollisionRegistries> {
    let tables = match held.take().filter(|tables| tables.has_mode(mode)) {
        Some(tables) => tables,
        None => build_registries(mode)?,
    };
    Ok(held.insert(tables))
}

/// Builds one block ID mode's tables from the pinned registry.
fn build_registries(mode: NetworkIdMode) -> Result<PhysicsCollisionRegistries> {
    let bytes = assets::pinned_block_registry_bytes();
    let version = assets::active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(bytes, version)?;
    Ok(PhysicsCollisionRegistries::from_assets_for_mode(
        bytes,
        &records,
        include_bytes!("../../assets/data/block-physics-v2259.bin"),
        version,
        mode,
    )?)
}

/// Returns an event's variant name from its `Debug` output, stopping before the payload.
fn variant_name(event: &impl fmt::Debug) -> String {
    struct Name(String);
    impl Write for Name {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            let end = text
                .find(|c: char| !c.is_alphanumeric())
                .unwrap_or(text.len());
            self.0.push_str(&text[..end]);
            if end == text.len() {
                Ok(())
            } else {
                Err(fmt::Error)
            }
        }
    }
    let mut name = Name(String::new());
    let _ = write!(name, "{event:?}");
    name.0
}

struct ColumnReplies {
    pending: BTreeSet<i32>,
    retired: bool,
    deadline: Duration,
}

const MAX_QUEUED_COLUMNS: usize = 4096;
/// Queued columns one tick visits, whether they are sent or still wait for retired replies.
const COLUMNS_PER_TICK: usize = 16;
/// How long a column's first request may wait for its last reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// The chunk coordinate holding a world position on one axis.
fn chunk_coordinate(position: f64) -> i32 {
    (position.floor() as i32) >> 4
}

pub struct Terrain {
    pub authority: WorldAuthority,
    pub lifecycle: Lifecycle,
    /// Session time, one tick per step; every timeout here counts it.
    elapsed: Duration,
    /// Columns received since the last dimension change.
    columns: BTreeSet<ChunkKey>,
    requests: BTreeMap<ChunkKey, VecDeque<i32>>,
    order: VecDeque<ChunkKey>,
    replies: BTreeMap<ChunkKey, ColumnReplies>,
    /// A server probe that waits for every earlier input to be queued.
    latency_probe: Option<u64>,
    /// Received events this client does not simulate, counted by variant name.
    pub ignored: BTreeMap<String, u64>,
    pub motion: Motion,
    pub items: Items,
    pub forms: Forms,
    pub interactions: Interactions,
    /// Network IDs of the shapes the server keeps on screen.
    pub shapes: HashSet<u64>,
    /// Shape changes the protocol layer refused.
    pub skipped_shapes: u64,
    pub packs: usize,
}

/// What a joined server's bootstrap starts the world from.
pub struct WorldStart<'a> {
    pub world: protocol::WorldBootstrap,
    pub motion: Motion,
    pub items: Items,
    pub item_registry: Option<protocol::ItemRegistryEvent>,
    pub overworld: DimensionRange,
    pub base_game_version: protocol::BaseGameVersion,
    pub packs: usize,
    pub blocks: SessionBlockRegistration,
    pub custom_blocks: &'a protocol::CustomBlocks,
}

impl Terrain {
    pub fn new(start: WorldStart<'_>) -> Result<Self> {
        let WorldStart {
            world,
            motion,
            mut items,
            item_registry,
            overworld,
            base_game_version,
            packs,
            blocks,
            custom_blocks,
        } = start;
        let position = world.player_position;
        let mut authority = WorldAuthority::new(
            world,
            Arc::new(assets::RuntimeAssets::registry_only()),
            None,
            position,
            None,
        );
        authority.set_start_game_overworld_range(overworld);
        authority.set_base_game_version(base_game_version.version());
        authority.set_custom_block_ids(blocks.custom_ids.unwrap_or_default());
        authority.set_sequential_id_remap(blocks.remap);
        authority.set_custom_block_identities(custom_blocks);
        items.player.facts.bind_local_abilities(
            motion.ticker.session_generation(),
            authority.biome_tint_stream_id(),
            authority.local_player_unique_id(),
            true,
        );
        let destroy = PackDestroy::new(custom_blocks, item_registry.as_ref());
        if let Some(registry) = item_registry {
            authority.seed_item_registry(registry);
        }
        Ok(Self {
            authority,
            lifecycle: Default::default(),
            elapsed: Duration::ZERO,
            columns: Default::default(),
            requests: Default::default(),
            order: Default::default(),
            replies: Default::default(),
            latency_probe: None,
            ignored: Default::default(),
            motion,
            items,
            forms: Default::default(),
            interactions: Interactions::new(destroy),
            shapes: Default::default(),
            skipped_shapes: 0,
            packs,
        })
    }

    /// Session time in milliseconds, which counts ticks.
    pub fn now_millis(&self) -> u64 {
        u64::try_from(self.elapsed.as_millis()).unwrap_or(u64::MAX)
    }

    /// Follows an item registry the server sent after the bootstrap one.
    pub fn replace_items(&mut self, registry: protocol::ItemRegistryEvent) {
        self.interactions.destroy.replace_items(&registry);
        self.authority.seed_item_registry(registry);
    }

    /// The player's feet after the latest tick.
    pub fn feet(&self) -> Option<[f64; 3]> {
        let position = self.motion.physics.state()?.position;
        Some([position.x, position.y, position.z])
    }

    /// The screen on top, named as the graphical client names its own.
    pub fn screen(&self) -> &'static str {
        if self.forms.is_open() {
            "ServerForm"
        } else if self.items.is_open() {
            // The graphical client draws the player's inventory and containers in one scene.
            "Container"
        } else {
            "Gameplay"
        }
    }

    /// The facts a pick reads outside a tick.
    pub fn view<'a>(&'a self, physics: &'a PhysicsCollisionRegistries) -> AimScene<'a> {
        AimScene {
            world: &self.authority,
            collisions: physics,
            items: &self.items,
        }
    }

    /// Whether every requested section of a received column has arrived.
    fn column_loaded(&self, key: &ChunkKey) -> bool {
        self.columns.contains(key)
            && !self.requests.contains_key(key)
            && !self.replies.contains_key(key)
    }

    pub fn loaded_columns(&self) -> usize {
        self.columns
            .iter()
            .filter(|key| self.column_loaded(key))
            .count()
    }

    /// Loaded columns in the square `radius` columns around the player, and the square's size.
    pub fn loaded_columns_around(&self, radius: u16) -> (usize, usize) {
        let Some([x, _, z]) = self.feet() else {
            return (0, 1);
        };
        let center = [chunk_coordinate(x), chunk_coordinate(z)];
        let radius = i32::from(radius);
        let dimension = self.authority.current_dimension();
        let square = (-radius..=radius)
            .flat_map(|x| (-radius..=radius).map(move |z| (x, z)))
            .map(|(x, z)| {
                ChunkKey::new(
                    dimension,
                    center[0].saturating_add(x),
                    center[1].saturating_add(z),
                )
            });
        square.fold((0, 0), |(loaded, total), key| {
            (loaded + usize::from(self.column_loaded(&key)), total + 1)
        })
    }

    /// Counts an event the simulation drops, so `state` can report it.
    pub fn ignore(&mut self, event: &impl fmt::Debug) {
        self.count_ignored(variant_name(event));
    }

    fn count_ignored(&mut self, name: String) {
        *self.ignored.entry(name).or_default() += 1;
    }

    /// Drops everything the old dimension loaded or still owes, then moves the player.
    fn change_dimension(&mut self, change: ChangeDimensionEvent) {
        self.authority
            .detach_chunks(&std::mem::take(&mut self.columns));
        self.requests.clear();
        self.order.clear();
        // Replies still on their way name no pending column, so they are skipped.
        self.replies.clear();
        self.authority.clear_block_events();
        self.authority
            .commit_dimension_change(self.motion.sequence, change);
        self.interactions.item_use.cancel_for_respawn();
        self.forms.clear();
        self.settle_committed();
    }

    /// Answers the pending probe once every earlier input is queued. Until then it returns
    /// false and pauses simulation; the caller must leave later events unread.
    pub fn answer_latency_probe(&mut self, net: &NetworkHandle<usize>) -> Result<bool> {
        let ticker = &mut self.motion.ticker;
        let sent = match self.latency_probe {
            Some(_) if ticker.has_unsent_inputs() => Err(BatchSendError::Full),
            Some(time) => net.send_latency_reply(time),
            None => net.flush_latency_reply(),
        };
        let answered = match sent {
            Ok(()) => {
                self.latency_probe = None;
                !net.has_pending_latency_reply()
            }
            Err(BatchSendError::Full) => false,
            Err(error) => bail!("{error:?}"),
        };
        ticker.set_control_fence_pending(!answered);
        Ok(answered)
    }

    /// Accepts a column of the current dimension, counting any other as ignored.
    pub fn column(&mut self, event: &LevelChunkEvent, payload: &[u8]) -> Result<()> {
        let key = ChunkKey::new(event.dimension, event.x, event.z);
        let range = (key.dimension == self.authority.current_dimension())
            .then(|| self.authority.admit_dimension_range(key.dimension))
            .flatten();
        let Some(range) = range else {
            self.count_ignored("LevelChunk".to_owned());
            return Ok(());
        };
        self.columns.insert(key);
        let base = range.base_sub_chunk_y;
        let height = range.sub_chunk_count;
        if self.requests.remove(&key).is_some() {
            self.order.retain(|k| *k != key);
        }
        if let Some(replies) = self.replies.get_mut(&key) {
            if replies.pending.is_empty() {
                self.replies.remove(&key);
            } else {
                replies.retired = true;
            }
        }
        if let LevelChunkMode::Inline { count } = event.mode {
            let ids = self.authority.decode_ids(key.dimension);
            self.authority.commit_level_chunk(
                key,
                world::DecodedLevelChunk::decode(base, count, payload, &ids),
            )?;
            self.authority.mark_chunk_loaded(key)?;
            return Ok(());
        }
        let (count, _) = event.mode.requests(height).expect("handled inline column");
        self.authority.detach_chunks(&BTreeSet::from([key]));
        if count == 0 {
            self.authority.mark_chunk_loaded(key)?;
            return Ok(());
        }
        for offset in count..height {
            let section =
                SubChunkKey::new(key.dimension, key.x, base + i32::try_from(offset)?, key.z);
            self.authority.apply_request_mode_air(section)?;
            self.authority.mark_sub_chunk_loaded(section)?;
        }
        self.queue(key, base..base + i32::try_from(count)?)
    }

    fn queue(&mut self, key: ChunkKey, ys: impl IntoIterator<Item = i32>) -> Result<()> {
        ensure!(
            self.requests.contains_key(&key) || self.requests.len() < MAX_QUEUED_COLUMNS,
            "terrain request backlog exceeded"
        );
        self.requests
            .entry(key)
            .or_insert_with(|| {
                self.order.push_back(key);
                VecDeque::new()
            })
            .extend(ys);
        Ok(())
    }

    fn dispatch(
        &mut self,
        mut send: impl FnMut(protocol::Packet) -> Result<(), PacketSendError>,
    ) -> Result<()> {
        let now = self.elapsed;
        if let Some((key, _)) = self.replies.iter().find(|(_, col)| now >= col.deadline) {
            bail!("timed out waiting for terrain in {key:?}");
        }
        let center = self.request_center();
        let dimension = self.authority.current_dimension();
        let mut budget = self.order.len().min(COLUMNS_PER_TICK);
        while budget > 0 {
            let mut packer = SubChunkRequestPacker::new(center);
            let mut positions = Vec::new();
            let mut packed = Vec::new();
            while budget > 0
                && let Some(&key) = self.order.front()
            {
                if self.replies.get(&key).is_some_and(|col| col.retired) {
                    self.order.rotate_left(1);
                    budget -= 1;
                    continue;
                }
                let ys = &self.requests[&key];
                let count = packer.admit([key.x, key.z], ys.iter().copied());
                if count == 0 {
                    break;
                }
                positions.extend(ys.iter().take(count).map(|&y| [key.x, y, key.z]));
                packed.push((key, count));
                self.order.pop_front();
                budget -= 1;
            }
            if packed.is_empty() {
                break;
            }
            let packet =
                protocol::request_sub_chunks(dimension, packer.center(), positions.into_iter())?;
            match send(packet) {
                Ok(()) => {
                    for (key, count) in packed {
                        ensure!(
                            self.replies.contains_key(&key)
                                || self.replies.len() < MAX_QUEUED_COLUMNS,
                            "terrain reply backlog exceeded"
                        );
                        let ys = self.requests.get_mut(&key).expect("queued request");
                        let replies = self.replies.entry(key).or_insert_with(|| ColumnReplies {
                            pending: BTreeSet::new(),
                            retired: false,
                            deadline: now + REPLY_TIMEOUT,
                        });
                        replies.pending.extend(ys.drain(..count));
                        if ys.is_empty() {
                            self.requests.remove(&key);
                        } else {
                            self.order.push_back(key);
                        }
                    }
                }
                Err(PacketSendError::Full(_)) => {
                    for (key, _) in packed.into_iter().rev() {
                        self.order.push_front(key);
                    }
                    break;
                }
                Err(e) => bail!(e),
            }
        }
        Ok(())
    }

    /// The player's column with a zero height, the packet origin requests prefer.
    fn request_center(&self) -> [i32; 3] {
        let [x, _, z] = self.feet().unwrap_or_else(|| {
            let server = self.authority.resolved_server_position();
            server.position.map(f64::from)
        });
        [chunk_coordinate(x), 0, chunk_coordinate(z)]
    }

    fn update(&mut self, update: protocol::BlockUpdateEvent) -> Result<()> {
        let [x, y, z] = update.position;
        let key = SubChunkKey::new(update.dimension, x >> 4, y >> 4, z >> 4);
        if self.authority.terrain().is_sub_chunk_loaded(key) {
            let ids = self.authority.decode_ids(update.dimension);
            let update = world::BlockUpdate {
                x: (x & 15) as u8,
                y: (y & 15) as u8,
                z: (z & 15) as u8,
                layer: update.layer.try_into()?,
                runtime_id: ids.resolve(update.network_id),
            };
            // The server never sends the water that a block placed into it keeps.
            let prepared = client_world::ingestion::prepare_block_mutation(
                key,
                self.authority.terrain().sub_chunk_ref(key),
                &[update],
                ids.air(),
                self.authority.network_id_mode(),
            )?;
            self.authority
                .commit_prepared_block_updates(vec![prepared])?;
        }
        Ok(())
    }

    /// Stores live block entity data. Returns false for data that is unusable, outside the
    /// dimension's height or for terrain that is not loaded.
    fn update_block_entity(&mut self, update: &protocol::BlockEntityUpdateEvent) -> bool {
        let [x, y, z] = update.position;
        let key = world::BlockEntityKey::new(update.dimension, x, y, z);
        // A loaded column also counts as loaded outside the dimension's height.
        let in_height = self
            .authority
            .dimension_range(key.dimension)
            .is_some_and(|range| range.contains_block_y(y));
        in_height
            && self
                .authority
                .terrain()
                .is_sub_chunk_loaded(key.sub_chunk())
            && world::DecodedBlockEntities::decode_live(key, &update.nbt)
                .and_then(|nbt| self.authority.commit_block_entity_update(key, nbt))
                .is_ok()
    }

    pub fn apply(&mut self, event: WorldEvent, physics: &PhysicsCollisionRegistries) -> Result<()> {
        match event {
            WorldEvent::LevelChunk(event) => self.column(&event, &event.payload)?,
            WorldEvent::SubChunks(batch) => {
                for entry in batch.entries {
                    let [x, y, z] = entry.position;
                    let key = SubChunkKey::new(batch.dimension, x, y, z);
                    let column = key.chunk();
                    let Some(replies) = self.replies.get_mut(&column) else {
                        continue;
                    };
                    if !replies.pending.remove(&y) {
                        continue;
                    }
                    let retired = replies.retired;
                    let empty = replies.pending.is_empty();
                    if !retired
                        && matches!(
                            entry.result,
                            SubChunkResult::Unavailable(
                                protocol::SubChunkUnavailable::ChunkNotFound
                                    | protocol::SubChunkUnavailable::PlayerNotFound
                            )
                        )
                    {
                        self.queue(column, [y])?;
                        continue;
                    }
                    if empty && (retired || !self.requests.contains_key(&column)) {
                        self.replies.remove(&column);
                    }
                    if retired || self.authority.terrain().is_sub_chunk_loaded(key) {
                        continue;
                    }
                    match entry.result {
                        SubChunkResult::Success { payload } => {
                            let ids = self.authority.decode_ids(key.dimension);
                            // Block entities follow the blocks in the same reply.
                            let decoded = world::DecodedSubChunk::decode(key, &payload, &ids);
                            self.authority.commit_decoded_sub_chunk(key, decoded)?;
                        }
                        SubChunkResult::AllAir => {
                            self.authority.apply_all_air(key)?;
                        }
                        SubChunkResult::Unavailable(
                            protocol::SubChunkUnavailable::YIndexOutOfBounds,
                        ) => {
                            if self.authority.terrain().sub_chunk_ref(key).is_none() {
                                self.authority.apply_all_air(key)?;
                            }
                        }
                        SubChunkResult::Unavailable(reason) => {
                            bail!("section {key:?} unavailable: {reason:?}")
                        }
                    }
                    self.authority.mark_sub_chunk_loaded(key)?;
                    // A complete column is also known outside the dimension's height, which
                    // picks and movement near its floor read.
                    if self.column_loaded(&column) {
                        self.authority.mark_chunk_loaded(column)?;
                    }
                }
            }
            WorldEvent::BlockUpdates(updates) => {
                for update in updates {
                    self.update(update)?;
                }
            }
            WorldEvent::SyncedBlockUpdates(updates) => {
                for update in updates {
                    self.update(update.update)?;
                }
            }
            WorldEvent::MovePlayer(movement) => {
                let sequence = self.motion.sequence;
                self.authority.apply_player_move(sequence, movement);
                if movement.runtime_id == self.authority.local_player_runtime_id() {
                    self.authority
                        .commit_local_player_move(sequence, movement, None);
                }
            }
            event @ (WorldEvent::PlayerMovementCorrection(_)
            | WorldEvent::ActorMotion(_)
            | WorldEvent::MovementEffect(_)
            | WorldEvent::ActorEffect(_)
            | WorldEvent::DimensionHeights(_)
            | WorldEvent::DimensionChangeAck { .. }
            | WorldEvent::Abilities(_)
            | WorldEvent::Camera(protocol::CameraEvent::InputLocks(_))
            | WorldEvent::Ui(
                UiEvent::Hud(HudEvent::Health { .. })
                | UiEvent::GameMode(_)
                | UiEvent::PlayerGameMode { .. }
                | UiEvent::DefaultGameMode(_),
            )
            | WorldEvent::Actor(_)) => self.apply_ordered(event),
            WorldEvent::ItemCooldown(event) => self.interactions.start_cooldown(
                &self.authority,
                event,
                self.motion.ticker.completed_tick(),
            ),
            // Links keep mounts and riders out of the actor colliders; riding is not simulated.
            event @ WorldEvent::ActorLink(_) => {
                self.ignore(&event);
                self.apply_ordered(event);
            }
            WorldEvent::BlockEntityUpdate(update) => {
                if !self.update_block_entity(&update) {
                    self.count_ignored("BlockEntityUpdate".into());
                }
            }
            WorldEvent::BlockEvent(event) => self
                .authority
                .consume_block_event(self.motion.sequence, event),
            WorldEvent::NetworkStackLatency(time) => self.latency_probe = Some(time),
            WorldEvent::ChangeDimension(change) => self.change_dimension(change),
            WorldEvent::Respawn(respawn) => {
                self.authority.commit_respawn(self.motion.sequence, respawn);
                self.settle_committed();
            }
            event @ (WorldEvent::Experience(_)
            | WorldEvent::ServerPolicy(_)
            | WorldEvent::BiomeDefinitions(_)
            | WorldEvent::ChunkResync(_)
            | WorldEvent::SubChunkReplyAdmission(_)
            | WorldEvent::MapData(_)
            | WorldEvent::OpenSign(_)
            | WorldEvent::OpenCommandBlock(_)
            | WorldEvent::ChunkRadiusUpdated(_)
            | WorldEvent::PublisherUpdate(_)
            | WorldEvent::SetTime(_)
            | WorldEvent::WorldSpawn(_)
            | WorldEvent::ServerFog(_)
            | WorldEvent::WorldClocks(_)
            | WorldEvent::GameRules(_)
            | WorldEvent::Weather(_)
            | WorldEvent::Audio(_)
            | WorldEvent::Camera(_)
            | WorldEvent::ActorPropertySync(_)
            | WorldEvent::BlockCrack(_)
            | WorldEvent::Equipment(_)
            | WorldEvent::ArmorEquipment(_)
            | WorldEvent::Inventory(_)
            | WorldEvent::ItemActor(_)
            | WorldEvent::TransactionRequest(_)
            | WorldEvent::Particle(_)) => self.ignore(&event),
            WorldEvent::PrimitiveShapes(event) => {
                self.skipped_shapes += u64::from(event.skipped_entries);
                for change in event.changes {
                    match change {
                        PrimitiveShapeChange::Upsert(shape) => {
                            self.shapes.insert(shape.network_id);
                        }
                        PrimitiveShapeChange::Remove { network_id } => {
                            self.shapes.remove(&network_id);
                        }
                    }
                }
            }
            WorldEvent::Ui(UiEvent::Form(form)) if Forms::shows(form.kind) => {
                self.forms.receive(form, self.items.is_open());
            }
            WorldEvent::Ui(event) => self.ignore(&event),
        }
        let actor = self.authority.local_player_runtime_id();
        for control in self.authority.take_committed_controls() {
            if self.lifecycle.consume(
                &control,
                actor,
                self.elapsed,
                &mut self.motion,
                &mut self.interactions.item_use,
            ) {
                continue;
            }
            self.motion.apply(
                control,
                &collision_world(&self.authority, physics),
                &mut self.items.player.facts,
                self.authority.current_dimension(),
                self.lifecycle.transferring(),
            );
        }
        Ok(())
    }

    /// Commits an event through the world authority at the current sequence.
    fn apply_ordered(&mut self, event: WorldEvent) {
        self.authority
            .apply_ordered_event(event, Some(self.motion.sequence))
            .expect("ordered control event");
        self.settle_committed();
    }

    /// Keeps the player facts in committed output and drops what a renderer or mixer would
    /// consume.
    fn settle_committed(&mut self) {
        let session = self.motion.ticker.session_generation();
        for event in self.authority.take_committed_ui() {
            self.items.commit(session, event);
        }
        self.authority.take_committed_particles();
        self.authority.take_committed_audio();
        self.authority.take_committed_camera();
    }

    pub fn step(
        &mut self,
        physics: &PhysicsCollisionRegistries,
        net: &NetworkHandle<usize>,
    ) -> Result<()> {
        self.elapsed += TICK_DURATION;
        let session = self.items.player.inventory.session_id();
        self.forms
            .flush(|packet| net.send_form_packet(session, packet))?;
        let destination_ready = self.lifecycle.transferring()
            && self
                .authority
                .dimension_transfer_area_ready(self.authority.resolved_server_position().position);
        self.lifecycle.advance(
            self.authority.local_player_runtime_id(),
            self.elapsed,
            destination_ready,
            net,
        )?;
        let withhold_input = self.lifecycle.input_held();
        let hold = (withhold_input || self.lifecycle.transferring()).then(|| PhysicsFrameHold {
            registry: physics
                .registry(self.authority.network_id_mode())
                .identity(),
            withhold_input,
        });
        ensure!(
            self.motion.ticker.physics_is_authorized(),
            "lost physics authority"
        );
        if self.motion.ticker.can_advance_physics_frame() {
            self.simulate(physics, net, hold)?;
        } else {
            self.motion.flush(
                net,
                &mut self.authority,
                &self.items.player,
                &mut self.interactions,
            )?;
        }
        // Actor colliders follow the interpolated pose, one tick behind local movement.
        self.authority.advance_actor_interpolation_ticks(1);
        self.settle_committed();
        self.dispatch(|packet| net.send_movement_packet(packet))
    }

    /// Runs one tick's input, movement and interactions; `hold` freezes the player instead.
    fn simulate(
        &mut self,
        physics: &PhysicsCollisionRegistries,
        net: &NetworkHandle<usize>,
        hold: Option<PhysicsFrameHold>,
    ) -> Result<()> {
        let interactions = &mut self.interactions;
        let actions = self.motion.controls.frame(&mut self.motion.rotation)?;
        let frozen = hold.is_some();
        if frozen {
            interactions.suspend();
            self.motion.controls.take_drops();
            self.motion.controls.take_offhand_swap();
        }
        let mut scene = Scene {
            world: &mut self.authority,
            collisions: physics,
            items: &mut self.items,
            motion: &mut self.motion,
            net,
            actions: &actions,
            form_open: self.forms.is_open(),
            now: self.elapsed,
        };
        let use_waits = !frozen && interactions.before_movement(&mut scene)?;
        scene.motion.advance(
            &actions,
            &collision_world(scene.world, physics),
            scene.world,
            &scene.items.player,
            &interactions.item_use,
            hold,
        )?;
        // Piston arms and shulker box lids move with the player's own ticks.
        if let Some(state) = scene.motion.physics.state() {
            scene.world.set_simulation_tick(state.tick)?;
        }
        if !frozen {
            interactions.attack(&mut scene)?;
        }
        scene
            .motion
            .flush(net, scene.world, &scene.items.player, interactions)?;
        if use_waits {
            interactions.use_item(&mut scene);
        }
        if !frozen {
            interactions.finish(scene.motion);
        }
        scene
            .motion
            .sync_prediction(scene.world, &scene.items.player, net);
        Ok(())
    }
}

/// Borrows terrain for movement: absent columns are solid barriers and solid actors collide.
fn collision_world<'a>(
    authority: &'a WorldAuthority,
    physics: &'a PhysicsCollisionRegistries,
) -> sim::PaletteWorld<'a> {
    let dimension = authority.current_dimension();
    let point = |v: [f32; 3]| sim::Vec3::new(v[0].into(), v[1].into(), v[2].into());
    let colliders = authority
        .movement_actor_colliders()
        .iter()
        .map(|collider| sim::ActorCollider {
            bounds: sim::Aabb::new(point(collider.bounds.0), point(collider.bounds.1)),
            collidable: collider.collidable,
            stackable: collider.stackable,
            falling_block: collider.falling_block,
            ejection_limit: collider.ejection_limit,
        })
        .collect::<Vec<_>>();
    let world = sim::PaletteWorld::for_movement(
        authority.terrain(),
        physics.registry(authority.network_id_mode()),
        dimension,
    )
    .with_actor_colliders(colliders);
    match authority.dimension_range(dimension) {
        Some(range) => world.with_dimension_rows(range.block_rows()),
        None => world,
    }
}

#[cfg(test)]
pub(crate) mod tests;
