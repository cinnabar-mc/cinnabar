use crate::motion::Motion;
use anyhow::{Result, bail, ensure};
use client_session::{NetworkHandle, PacketSendError};
use client_world::WorldAuthority;
use gameplay::movement::PhysicsCollisionRegistries;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use protocol::{DimensionRange, LevelChunkEvent, LevelChunkMode, SubChunkResult, WorldEvent};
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

struct Palette {
    air: u32,
    remap: assets::SequentialIdRemap,
}
impl BlockIds for Palette {
    fn air(&self) -> u32 {
        self.air
    }
    fn resolve(&self, id: u32) -> u32 {
        self.remap.to_internal(id)
    }
}

struct ColumnReplies {
    pending: BTreeSet<i32>,
    retired: bool,
    deadline: Instant,
}

const MAX_QUEUED_COLUMNS: usize = 4096;

pub struct Terrain {
    pub authority: WorldAuthority,
    requests: BTreeMap<ChunkKey, VecDeque<i32>>,
    order: VecDeque<ChunkKey>,
    replies: BTreeMap<ChunkKey, ColumnReplies>,
    ids: Palette,
    pub motion: Motion,
    pub packs: usize,
}

impl Terrain {
    pub fn new(
        world: protocol::WorldBootstrap,
        motion: Motion,
        range: DimensionRange,
        packs: usize,
        remap: assets::SequentialIdRemap,
    ) -> Result<Self> {
        ensure!(
            world.dimension == 0,
            "only overworld fixtures are supported"
        );
        let air = world.air_network_id;
        let position = world.player_position;
        let mut authority = WorldAuthority::new(
            world,
            Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            position,
            None,
        );
        authority.set_start_game_overworld_range(range);
        Ok(Self {
            ids: Palette { air, remap },
            authority,
            requests: Default::default(),
            order: Default::default(),
            replies: Default::default(),
            motion,
            packs,
        })
    }
    pub fn column(&mut self, event: &LevelChunkEvent, payload: &[u8]) -> Result<()> {
        let key = ChunkKey::new(event.dimension, event.x, event.z);
        ensure!(key.dimension == 0, "unexpected column outside overworld");
        let range = self
            .authority
            .admit_dimension_range(key.dimension)
            .expect("overworld range");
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
            self.authority.commit_level_chunk(
                key,
                world::DecodedLevelChunk::decode(base, count, payload, &self.ids),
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
        let now = Instant::now();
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
                        deadline: now + Duration::from_secs(5),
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
            self.authority.update_block(
                key,
                world::BlockUpdate {
                    x: (x & 15) as u8,
                    y: (y & 15) as u8,
                    z: (z & 15) as u8,
                    layer: update.layer.try_into()?,
                    runtime_id: self.ids.resolve(update.network_id),
                },
                self.ids.air,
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
                            self.authority.commit_sub_chunk(
                                key,
                                world::SubChunk::decode(&payload, &self.ids),
                            )?;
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
            | WorldEvent::Actor(_)) => {
                self.authority
                    .apply_ordered_event(event, Some(self.motion.sequence))
                    .expect("ordered control event");
                self.authority.take_committed_ui();
                self.authority.take_committed_particles();
                self.authority.take_committed_audio();
                self.authority.take_committed_camera();
            }
            WorldEvent::ChangeDimension(_) | WorldEvent::Respawn(_) => {
                bail!("world transition unsupported")
            }
            _ => {}
        }
        for control in self.authority.take_committed_controls() {
            self.motion
                .apply(control, &collision_world(&self.authority, physics));
        }
        Ok(())
    }
    pub fn step(
        &mut self,
        physics: &PhysicsCollisionRegistries,
        net: &NetworkHandle<usize>,
    ) -> Result<()> {
        let world = collision_world(&self.authority, physics);
        self.motion.step(&world, &self.authority, net)?;
        self.dispatch(|packet| net.send_movement_packet(packet))
    }
}

fn collision_world<'a>(
    authority: &'a WorldAuthority,
    physics: &'a PhysicsCollisionRegistries,
) -> sim::PaletteWorld<'a> {
    let range = authority.dimension_range(0).expect("overworld range");
    sim::PaletteWorld::new(
        authority.terrain(),
        physics.registry(authority.network_id_mode()),
        0,
        Default::default(),
    )
    .with_dimension_floor(range.base_sub_chunk_y * 16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gameplay::movement::bootstrap::StartGamePhysics;
    use protocol::{SubChunkBatchEvent, SubChunkEntryEvent, SubChunkUnavailable};

    fn fixture() -> Result<Terrain> {
        let network = NetworkHandle::disconnected();
        let start = StartGamePhysics {
            session_generation: 1,
            position: [0.5, 1.62, 0.5],
            rewind_history_size: 0,
            base_game_version: Default::default(),
            auto_fly: false,
            collision_registry_complete: true,
        };
        let motion = Motion::new(&network, start, [0.; 2])?;
        Terrain::new(
            protocol::WorldBootstrap {
                local_player_unique_id: 1,
                local_player_runtime_id: 1,
                dimension: 0,
                player_position: [0.5, 1.62, 0.5],
                world_spawn_position: [0; 3],
                air_network_id: 0,
                block_network_ids_are_hashes: false,
            },
            motion,
            protocol::MODERN_OVERWORLD_RANGE,
            0,
            Default::default(),
        )
    }

    fn column() -> LevelChunkEvent {
        LevelChunkEvent {
            dimension: 0,
            x: 0,
            z: 0,
            mode: LevelChunkMode::LimitlessRequests,
            payload: Vec::new(),
        }
    }

    #[test]
    fn a_fenced_frame_does_not_consume_an_input_edge() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        let network = NetworkHandle::disconnected();
        let motion = &mut terrain.motion;
        motion.controls.apply(
            &developer_control::protocol::InputCommand {
                press: vec!["key.jump".into()],
                press_frames: Some(1),
                ..Default::default()
            },
            motion.rotation,
        )?;
        motion.ticker.set_control_fence_pending(true);
        terrain.step(&physics, &network)?;
        assert!(terrain.motion.controls.driven());
        assert!(terrain.motion.ticker.physics_is_authorized());
        terrain.motion.ticker.set_control_fence_pending(false);
        assert!(terrain.motion.ticker.can_advance_physics_frame());
        Ok(())
    }

    #[test]
    fn column_requests_survive_backpressure_and_replace_stale_collision() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        terrain.apply(
            WorldEvent::DimensionHeights(vec![protocol::DimensionHeightDiagnostic {
                name: Arc::from("minecraft:overworld"),
                dimension: 0,
                minimum_y: 0,
                maximum_y: 256,
                generator: 1,
            }]),
            &physics,
        )?;
        let key = SubChunkKey::new(0, 0, 0, 0);
        terrain.authority.apply_all_air(key)?;
        terrain.authority.mark_sub_chunk_loaded(key)?;
        terrain.apply(
            WorldEvent::SyncedBlockUpdates(vec![protocol::SyncedBlockUpdateEvent {
                update: protocol::BlockUpdateEvent {
                    dimension: 0,
                    position: [0; 3],
                    layer: 0,
                    network_id: 12,
                },
                flags: 0,
                sync: protocol::ActorBlockSyncMessage {
                    actor_unique_id: 1,
                    message: 0,
                },
            }]),
            &physics,
        )?;
        assert_eq!(
            terrain
                .authority
                .terrain()
                .sub_chunk_ref(key)
                .unwrap()
                .runtime_id(0, 0, 0, 0),
            Some(12)
        );
        terrain.column(&column(), &[])?;
        assert!(!terrain.authority.terrain().is_sub_chunk_loaded(key));
        assert!(terrain.authority.terrain().sub_chunk_ref(key).is_none());
        terrain.apply(
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries: vec![SubChunkEntryEvent {
                    position: [0; 3],
                    result: SubChunkResult::AllAir,
                    diagnostics: None,
                }],
            }),
            &physics,
        )?;
        assert!(!terrain.authority.terrain().is_sub_chunk_loaded(key));
        terrain.dispatch(|packet| Err(PacketSendError::Full(packet)))?;
        assert_eq!(
            terrain.requests[&key.chunk()],
            (0..16).collect::<VecDeque<_>>()
        );
        let mut sent = 0;
        terrain.dispatch(|_| {
            sent += 1;
            Ok(())
        })?;
        assert_eq!(sent, 1);
        assert!(terrain.requests.is_empty());
        terrain.column(
            &LevelChunkEvent {
                mode: LevelChunkMode::LimitedRequests { highest: 1 },
                ..column()
            },
            &[],
        )?;
        terrain.apply(
            WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                dimension: 0,
                position: [0, 32, 0],
                layer: 0,
                network_id: 12,
            }]),
            &physics,
        )?;
        terrain.apply(
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries: vec![SubChunkEntryEvent {
                    position: [0, 2, 0],
                    result: SubChunkResult::AllAir,
                    diagnostics: None,
                }],
            }),
            &physics,
        )?;
        assert_eq!(
            terrain
                .authority
                .terrain()
                .sub_chunk_ref(SubChunkKey::new(0, 0, 2, 0))
                .unwrap()
                .runtime_id(0, 0, 0, 0),
            Some(12)
        );
        Ok(())
    }

    #[test]
    fn tall_columns_and_retries_yield_to_waiting_columns() -> Result<()> {
        let mut terrain = fixture()?;
        let last = ChunkKey::new(0, 16, 0);
        for x in 0..17 {
            terrain.queue(ChunkKey::new(0, x, 0), -4..252)?;
        }
        terrain.dispatch(|_| Ok(()))?;
        assert_eq!(terrain.order.front(), Some(&last));
        for x in 0..16 {
            terrain.queue(ChunkKey::new(0, x, 0), [-4])?;
        }
        let mut sent = 0;
        terrain.dispatch(|_| {
            sent += 1;
            Ok(())
        })?;
        assert_eq!(sent, 16);
        assert_eq!(terrain.requests[&last], (124..252).collect::<VecDeque<_>>());
        assert_eq!(terrain.requests[&ChunkKey::new(0, 0, 0)], [-4]);
        Ok(())
    }

    #[test]
    fn stale_corrections_and_rotation_leave_the_last_server_position_intact() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        for (tick, x) in [(10, 4.5), (9, 2.5)] {
            terrain.motion.sequence += 1;
            terrain.apply(
                WorldEvent::PlayerMovementCorrection(protocol::PlayerMovementCorrectionEvent {
                    subject: protocol::MovementCorrectionSubject::Player,
                    tick,
                    position: [x, 1.62, 0.5],
                    on_ground: false,
                    yaw: 0.,
                    pitch: 0.,
                    delta: [0.; 3],
                    vehicle_angular_velocity: None,
                }),
                &physics,
            )?;
        }
        terrain.motion.sequence += 1;
        terrain.apply(
            WorldEvent::MovePlayer(protocol::MovePlayerEvent {
                runtime_id: 1,
                position: [0.; 3],
                mode: protocol::MovePlayerMode::Rotation,
                pitch: 4.,
                yaw: 16.,
                head_yaw: 16.,
                on_ground: true,
                teleported: false,
                source_tick: 11,
                riding_runtime_id: 0,
                teleport_cause: None,
            }),
            &physics,
        )?;
        assert_eq!(
            terrain.authority.resolved_server_position().position,
            [4.5, 1.62, 0.5]
        );
        assert_eq!(terrain.motion.rotation, [4., 16.]);
        assert!(terrain.motion.physics.state().unwrap().on_ground);
        Ok(())
    }

    #[test]
    fn unavailable_sections_stay_unknown_until_air_is_confirmed() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        let key = SubChunkKey::new(0, 0, -1, 0);
        terrain.queue(key.chunk(), [key.y])?;
        terrain.dispatch(|_| Ok(()))?;
        for (result, known) in [
            (
                SubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
                false,
            ),
            (
                SubChunkResult::Unavailable(SubChunkUnavailable::YIndexOutOfBounds),
                true,
            ),
        ] {
            terrain.apply(
                WorldEvent::SubChunks(SubChunkBatchEvent {
                    dimension: 0,
                    entries: vec![SubChunkEntryEvent {
                        position: [0, -1, 0],
                        result,
                        diagnostics: None,
                    }],
                }),
                &physics,
            )?;
            assert_eq!(terrain.authority.terrain().is_sub_chunk_loaded(key), known);
            assert_eq!(terrain.requests.is_empty(), known);
            if !known {
                terrain.dispatch(|_| Ok(()))?;
            }
        }
        Ok(())
    }

    #[test]
    fn a_retired_reply_cannot_complete_the_replacement() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        let key = SubChunkKey::new(0, 0, -4, 0);
        let reply = || {
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries: vec![SubChunkEntryEvent {
                    position: [0, -4, 0],
                    result: SubChunkResult::AllAir,
                    diagnostics: None,
                }],
            })
        };
        let replacement = LevelChunkEvent {
            mode: LevelChunkMode::LimitedRequests { highest: 1 },
            ..column()
        };
        terrain.column(&replacement, &[])?;
        terrain.dispatch(|_| Ok(()))?;
        terrain.column(&replacement, &[])?;
        terrain.dispatch(|_| Ok(()))?;
        terrain.apply(reply(), &physics)?;
        assert!(!terrain.authority.terrain().is_sub_chunk_loaded(key));
        terrain.dispatch(|_| Ok(()))?;
        terrain.apply(reply(), &physics)?;
        assert!(terrain.authority.terrain().is_sub_chunk_loaded(key));
        Ok(())
    }

    #[test]
    fn unsolicited_air_cannot_load_an_unknown_section() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        terrain.apply(
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries: vec![SubChunkEntryEvent {
                    position: [0, -4, 0],
                    result: SubChunkResult::AllAir,
                    diagnostics: None,
                }],
            }),
            &physics,
        )?;
        assert!(
            !terrain
                .authority
                .terrain()
                .is_sub_chunk_loaded(SubChunkKey::new(0, 0, -4, 0))
        );
        Ok(())
    }

    #[test]
    fn an_unanswered_section_fails_the_fixture() -> Result<()> {
        let mut terrain = fixture()?;
        terrain.column(&column(), &[])?;
        terrain.dispatch(|_| Ok(()))?;
        terrain.replies.values_mut().next().unwrap().deadline = Instant::now();
        assert!(terrain.dispatch(|_| Ok(())).is_err());
        Ok(())
    }

    #[test]
    fn a_custom_run_before_air_shifts_only_incoming_ids() {
        let air = protocol::air_network_id(false);
        let ids = Palette {
            air,
            remap: assets::SequentialIdRemap::new([(0, 1, 90000)]),
        };
        assert_eq!(ids.resolve(air + 1), ids.air());
    }

    #[test]
    fn a_full_physics_queue_retains_the_unsent_input() -> Result<()> {
        let mut terrain = fixture()?;
        let physics = registries()?;
        for x in -1..=1 {
            for z in -1..=1 {
                terrain.column(
                    &LevelChunkEvent {
                        x,
                        z,
                        mode: LevelChunkMode::LimitedRequests { highest: 0 },
                        ..column()
                    },
                    &[],
                )?;
            }
        }
        let (full, _receiver) = NetworkHandle::with_command_capacity(1);
        terrain.step(&physics, &full)?;
        full.send_latency_reply(1).unwrap();
        terrain.step(&physics, &full)?;
        assert!(terrain.motion.ticker.has_unsent_inputs());
        assert!(terrain.motion.ticker.physics_is_authorized());
        Ok(())
    }
}
