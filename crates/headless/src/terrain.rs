use crate::{lifecycle::Lifecycle, motion::Motion};
use anyhow::{Result, bail, ensure};
use client_session::{BatchSendError, NetworkHandle, PacketSendError};
use client_world::WorldAuthority;
use gameplay::movement::{
    PhysicsCollisionRegistries, PhysicsFrameHold, session_blocks::SessionBlockRegistration,
};
use simulation_clock::TICK_DURATION;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt::{self, Write},
    sync::Arc,
    time::Duration,
};

use protocol::{
    ChangeDimensionEvent, DimensionRange, HudEvent, LevelChunkEvent, LevelChunkMode,
    SubChunkResult, UiEvent, WorldEvent,
};
use world::{BlockIds, ChunkKey, SubChunkKey};

pub fn registries() -> Result<PhysicsCollisionRegistries> {
    let bytes = assets::pinned_block_registry_bytes();
    let version = assets::active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(bytes, version)?;
    Ok(PhysicsCollisionRegistries::from_assets(
        bytes,
        &records,
        include_bytes!("../../assets/data/block-physics-v2259.bin"),
        version,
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
/// How long a column's first request may wait for its last reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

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
    pub packs: usize,
}

impl Terrain {
    pub fn new(
        world: protocol::WorldBootstrap,
        motion: Motion,
        range: DimensionRange,
        packs: usize,
        blocks: SessionBlockRegistration,
        custom: &protocol::CustomBlocks,
    ) -> Result<Self> {
        let position = world.player_position;
        let mut authority = WorldAuthority::new(
            world,
            Arc::new(assets::RuntimeAssets::registry_only()),
            None,
            position,
            None,
        );
        authority.set_start_game_overworld_range(range);
        authority.set_custom_block_ids(blocks.custom_ids.unwrap_or_default());
        authority.set_sequential_id_remap(blocks.remap);
        authority.set_custom_block_identities(custom);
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
            packs,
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
        self.authority
            .commit_dimension_change(self.motion.sequence, change);
        self.discard_presentation();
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
        for offset in count..height {
            let section =
                SubChunkKey::new(key.dimension, key.x, base + i32::try_from(offset)?, key.z);
            self.authority.apply_request_mode_air(section)?;
            self.authority.mark_sub_chunk_loaded(section)?;
        }
        if count > 0 {
            self.queue(key, base..base + i32::try_from(count)?)?;
        }
        Ok(())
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
        for _ in 0..self.order.len().min(16) {
            let key = self.order[0];
            if self.replies.get(&key).is_some_and(|col| col.retired) {
                self.order.rotate_left(1);
                continue;
            }
            ensure!(
                self.replies.contains_key(&key) || self.replies.len() < MAX_QUEUED_COLUMNS,
                "terrain reply backlog exceeded"
            );
            let ys = self.requests.get_mut(&key).expect("queued request");
            let first = ys[0];
            let count = ys
                .iter()
                .take_while(|y| i8::try_from(y.abs_diff(first)).is_ok())
                .count();
            let packet = protocol::request_sub_chunks(
                key.dimension,
                [key.x, first, key.z],
                ys.iter().take(count).map(|&y| [key.x, y, key.z]),
            )?;
            match send(packet) {
                Ok(()) => {
                    self.order.pop_front();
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
                Err(PacketSendError::Full(_)) => break,
                Err(e) => bail!(e),
            }
        }
        Ok(())
    }

    fn update(&mut self, update: protocol::BlockUpdateEvent) -> Result<()> {
        let [x, y, z] = update.position;
        let key = SubChunkKey::new(update.dimension, x >> 4, y >> 4, z >> 4);
        if self.authority.terrain().is_sub_chunk_loaded(key) {
            let ids = self.authority.decode_ids(update.dimension);
            self.authority.update_block(
                key,
                world::BlockUpdate {
                    x: (x & 15) as u8,
                    y: (y & 15) as u8,
                    z: (z & 15) as u8,
                    layer: update.layer.try_into()?,
                    runtime_id: ids.resolve(update.network_id),
                },
                ids.air(),
            )?;
        }
        Ok(())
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
                            self.authority
                                .commit_sub_chunk(key, world::SubChunk::decode(&payload, &ids))?;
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
            | WorldEvent::Ui(UiEvent::Hud(HudEvent::Health { .. }))
            | WorldEvent::Actor(_)) => self.apply_ordered(event),
            // Links keep mounts and riders out of the actor colliders; riding is not simulated.
            event @ WorldEvent::ActorLink(_) => {
                self.ignore(&event);
                self.apply_ordered(event);
            }
            WorldEvent::NetworkStackLatency(time) => self.latency_probe = Some(time),
            WorldEvent::ChangeDimension(change) => self.change_dimension(change),
            WorldEvent::Respawn(respawn) => {
                self.authority.commit_respawn(self.motion.sequence, respawn);
                self.discard_presentation();
            }
            event @ (WorldEvent::Experience(_)
            | WorldEvent::ServerPolicy(_)
            | WorldEvent::Abilities(_)
            | WorldEvent::BiomeDefinitions(_)
            | WorldEvent::ChunkResync(_)
            | WorldEvent::SubChunkReplyAdmission(_)
            | WorldEvent::BlockEntityUpdate(_)
            | WorldEvent::BlockEvent(_)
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
            | WorldEvent::Ui(_)
            | WorldEvent::BlockCrack(_)
            | WorldEvent::Equipment(_)
            | WorldEvent::ArmorEquipment(_)
            | WorldEvent::Inventory(_)
            | WorldEvent::ItemActor(_)
            | WorldEvent::ItemCooldown(_)
            | WorldEvent::Particle(_)
            | WorldEvent::PrimitiveShapes(_)) => self.ignore(&event),
        }
        let actor = self.authority.local_player_runtime_id();
        for control in self.authority.take_committed_controls() {
            if self
                .lifecycle
                .consume(&control, actor, self.elapsed, &mut self.motion)
            {
                continue;
            }
            self.motion.apply(
                control,
                &collision_world(&self.authority, physics),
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
        self.discard_presentation();
    }

    /// Drops committed output that only a renderer or mixer would consume.
    fn discard_presentation(&mut self) {
        self.authority.take_committed_ui();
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
        let world = collision_world(&self.authority, physics);
        self.motion.step(&world, &self.authority, net, hold)?;
        // Actor colliders follow the interpolated pose, one tick behind local movement.
        self.authority.advance_actor_interpolation_ticks(1);
        self.discard_presentation();
        self.dispatch(|packet| net.send_movement_packet(packet))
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
        Some(range) => world.with_dimension_floor(range.base_sub_chunk_y.saturating_mul(16)),
        None => world,
    }
}

#[cfg(test)]
pub(crate) mod tests;
