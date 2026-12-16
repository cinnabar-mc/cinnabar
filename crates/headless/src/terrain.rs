use crate::motion::Motion;
use anyhow::{Result, bail, ensure};
use assets::NetworkIdMode;
use client_session::NetworkHandle;
use gameplay::movement::PhysicsCollisionRegistries;
use gameplay::movement::{ServerTeleportKind, reconcile_prediction_correction};
use protocol::{DimensionRange, LevelChunkEvent, LevelChunkMode, SubChunkResult, WorldEvent};
use world::{BlockIds, ChunkKey, ChunkStore, SubChunkKey};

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

pub struct Terrain {
    store: ChunkStore,
    ids: Palette,
    mode: NetworkIdMode,
    range: DimensionRange,
    id: u64,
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
        Ok(Self {
            store: ChunkStore::new(),
            ids: Palette {
                air: world.air_network_id,
                remap,
            },
            mode: if world.block_network_ids_are_hashes {
                NetworkIdMode::Hashed
            } else {
                NetworkIdMode::Sequential
            },
            range,
            id: world.local_player_runtime_id,
            motion,
            packs,
        })
    }
    pub fn column(
        &mut self,
        event: &LevelChunkEvent,
        payload: &[u8],
        net: &NetworkHandle<usize>,
    ) -> Result<()> {
        let key = ChunkKey::new(event.dimension, event.x, event.z);
        let base = self.range.base_sub_chunk_y;
        let height = self.range.sub_chunk_count;
        if let LevelChunkMode::Inline { count } = event.mode {
            self.store
                .apply_level_chunk(key, base, count, payload, &self.ids)?;
            self.store.mark_chunk_loaded(key)?;
            return Ok(());
        }
        let (count, _) = event.mode.requests(height).expect("handled inline column");
        for offset in count..height {
            let section =
                SubChunkKey::new(key.dimension, key.x, base + i32::try_from(offset)?, key.z);
            self.store.apply_request_mode_air(section)?;
            self.store.mark_sub_chunk_loaded(section)?;
        }
        if count > 0 {
            let packet =
                protocol::request_sub_chunk_column(key.dimension, key.x, key.z, base, count)?;
            net.send_movement_packet(packet)
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        }
        Ok(())
    }
    pub fn apply(
        &mut self,
        event: WorldEvent,
        net: &NetworkHandle<usize>,
        physics: &PhysicsCollisionRegistries,
    ) -> Result<()> {
        match event {
            WorldEvent::LevelChunk(event) => self.column(&event, &event.payload, net)?,
            WorldEvent::SubChunks(batch) => {
                for entry in batch.entries {
                    let [x, y, z] = entry.position;
                    let key = SubChunkKey::new(batch.dimension, x, y, z);
                    match entry.result {
                        SubChunkResult::Success { payload } => {
                            self.store.apply_sub_chunk(key, &payload, &self.ids)?;
                        }
                        SubChunkResult::AllAir => {
                            self.store.apply_all_air(key)?;
                        }
                        SubChunkResult::Unavailable(_) => continue,
                    }
                    self.store.mark_sub_chunk_loaded(key)?;
                }
            }
            WorldEvent::BlockUpdates(updates) => {
                for update in updates {
                    let [x, y, z] = update.position;
                    let key = SubChunkKey::new(update.dimension, x >> 4, y >> 4, z >> 4);
                    if self.store.is_sub_chunk_loaded(key) {
                        self.store.update_block(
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
                }
            }
            WorldEvent::MovePlayer(m) if m.runtime_id == self.id => {
                self.motion.rotation = [m.pitch, m.yaw];
                if m.mode.is_rotation_only() {
                    return Ok(());
                }
                self.motion.anchor(
                    m.position,
                    m.on_ground,
                    m.teleported.then_some(ServerTeleportKind::MovePlayer),
                );
            }
            WorldEvent::PlayerMovementCorrection(m) if m.subject.is_player() => {
                let world = sim::PaletteWorld::new(
                    &self.store,
                    physics.registry(self.mode),
                    0,
                    Default::default(),
                )
                .with_dimension_floor(self.range.base_sub_chunk_y * 16);
                if let Some(outcome) = reconcile_prediction_correction(
                    &mut self.motion.ticker,
                    &mut self.motion.physics,
                    m.position,
                    m.tick,
                    m.on_ground,
                    m.delta,
                    &world,
                )
                .map_err(|e| anyhow::anyhow!("{e:?}"))?
                {
                    self.motion
                        .ticker
                        .note_committed_correction_outcome(outcome);
                }
            }
            WorldEvent::ChangeDimension(_) | WorldEvent::Respawn(_) => {
                bail!("world transition unsupported")
            }
            _ => {}
        }
        Ok(())
    }
    pub fn step(
        &mut self,
        physics: &PhysicsCollisionRegistries,
        net: &NetworkHandle<usize>,
    ) -> Result<()> {
        let world = sim::PaletteWorld::new(
            &self.store,
            physics.registry(self.mode),
            0,
            Default::default(),
        )
        .with_dimension_floor(self.range.base_sub_chunk_y * 16);
        self.motion.step(&world, net)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gameplay::movement::bootstrap::StartGamePhysics;
    use protocol::{SubChunkBatchEvent, SubChunkEntryEvent, SubChunkUnavailable};

    #[test]
    fn unavailable_sections_stay_unknown_until_air_is_confirmed() -> Result<()> {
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
        let mut terrain = Terrain {
            store: ChunkStore::new(),
            ids: Palette {
                air: 0,
                remap: Default::default(),
            },
            mode: NetworkIdMode::Sequential,
            range: protocol::MODERN_OVERWORLD_RANGE,
            id: 1,
            motion,
            packs: 0,
        };
        let physics = registries()?;
        let key = SubChunkKey::new(0, 0, -1, 0);
        for (result, known) in [
            (
                SubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
                false,
            ),
            (SubChunkResult::AllAir, true),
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
                &network,
                &physics,
            )?;
            assert_eq!(terrain.store.is_sub_chunk_loaded(key), known);
        }
        Ok(())
    }
}
