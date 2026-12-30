use super::super::*;
use super::overlays::OverlayHosts;

pub(in crate::stream) struct MeshSnapshot {
    pub(in crate::stream) surface_rules: Arc<[::meshing::surface::SurfaceRule]>,
    pub(in crate::stream) rendering: ::meshing::MeshRenderSettings,
    pub(in crate::stream) center: Arc<SubChunk>,
    pub(in crate::stream) biomes: BiomeNeighbourhood,
    pub(in crate::stream) adjacent: [Option<Arc<SubChunk>>; 27],
    pub(in crate::stream) column: Option<Arc<BTreeMap<i32, Arc<SubChunk>>>>,
    pub(in crate::stream) center_y: i32,
    pub(in crate::stream) light_halo: MeshLightHalo,
    /// Java meshing for shader packs ([`WorldStream::set_java_meshing`]): every leaf cutout,
    /// and no water faces toward these sorted water-filled network values.
    pub(in crate::stream) java_meshing: Option<Arc<[u32]>>,
    /// The sub-chunk's overlay hosts, whose block-state overlays the mesh draws.
    pub(in crate::stream) overlays: OverlayHosts,
}

pub(in crate::stream) type BiomeNeighbourhood =
    [Option<Arc<BiomeStorage>>; BIOME_NEIGHBOUR_SLOT_COUNT];

#[derive(Debug, Clone)]
pub(in crate::stream) struct MeshLightSlot {
    pub(in crate::stream) key: SubChunkKey,
    pub(in crate::stream) block_generation: u64,
    pub(in crate::stream) light_revision: u64,
    pub(in crate::stream) light: Arc<SubChunkLight>,
}

#[derive(Debug, Clone, Default)]
pub(in crate::stream) struct MeshLightHalo {
    pub(in crate::stream) center: Option<SubChunkKey>,
    pub(in crate::stream) slots: [Option<MeshLightSlot>; 27],
}

impl MeshLightHalo {
    pub(in crate::stream) fn sample_channels(&self, coordinate: [i32; 3]) -> [u8; 2] {
        let offset = coordinate.map(|value| value.div_euclid(16));
        if offset.into_iter().any(|value| !(-1..=1).contains(&value)) {
            return [0, 0];
        }
        let offset = offset.map(|value| value as i8);
        let local = coordinate.map(|value| value.rem_euclid(16) as u8);
        let Some(slot) = self.slots[mesh_offset_index(offset)].as_ref() else {
            return self.absent_light();
        };
        [
            slot.light
                .get(LightChannel::Block, local[0], local[1], local[2])
                .unwrap_or(0),
            slot.light
                .get(LightChannel::Sky, local[0], local[1], local[2])
                .unwrap_or(0),
        ]
    }

    /// Vanilla reads an absent chunk at the dimension's default brightness
    /// (block 0, sky 15); Nether and End store no sky light, so only the Overworld is sky-lit.
    fn absent_light(&self) -> [u8; 2] {
        self.center.map_or([0, 0], |center| {
            super::super::light_queries::dimension_default_light(center.dimension)
        })
    }

    #[cfg(test)]
    pub(in crate::stream) fn occupied_slot_count(&self) -> usize {
        self.slots.iter().flatten().count()
    }
}

impl MeshLightSampler for MeshLightHalo {
    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample {
        let [block, sky] = self.sample_channels(coordinate);
        MeshLightSample::try_new(block, sky)
            .expect("world light storage exposes only bounded four-bit channels")
    }
}

impl MeshSnapshot {
    pub(in crate::stream) fn neighbourhood(&self) -> MeshNeighbourhood<'_> {
        let origin = self.light_halo.center.map_or([0; 3], |key| {
            [key.x, key.y, key.z].map(|value| value.wrapping_mul(world::SUB_CHUNK_SIDE as i32))
        });
        let mut neighbourhood = MeshNeighbourhood::new(&self.center).with_block_origin(origin);
        for offset in MeshNeighbourhood::adjacent_offsets() {
            if let Some(sub_chunk) = self.adjacent[mesh_offset_index(offset)].as_deref() {
                let inserted = neighbourhood.insert(offset, sub_chunk);
                debug_assert!(inserted);
            }
        }
        if let Some(column) = &self.column {
            neighbourhood = neighbourhood.with_shared_column(self.center_y, column);
        }
        neighbourhood
    }

    /// Meshes with tinted faces split per block when `biome` is a mixed record.
    pub(in crate::stream) fn mesh(
        &self,
        classifier: BlockClassifier,
        runtime_assets: &RuntimeAssets,
        network_id_mode: NetworkIdMode,
        biome: &PackedBiomeRecord,
        scratch: &mut ::meshing::MeshScratch,
    ) -> ChunkMesh {
        self.mesh_with_tint(
            classifier,
            runtime_assets,
            network_id_mode,
            || biome.uniform_tint_index().is_none(),
            scratch,
        )
    }

    /// Resolves the split policy on the first exposed plane.
    pub(super) fn mesh_with_tint(
        &self,
        classifier: BlockClassifier,
        runtime_assets: &RuntimeAssets,
        network_id_mode: NetworkIdMode,
        split: impl FnOnce() -> bool,
        scratch: &mut ::meshing::MeshScratch,
    ) -> ChunkMesh {
        let overlays = self.overlays.resolve(&self.center);
        ::meshing::mesh_with_lazy_tint(
            &classifier,
            runtime_assets,
            network_id_mode,
            &self.neighbourhood(),
            &self.light_halo,
            (
                ::meshing::MeshOptions {
                    rendering: self.rendering,
                    split_tinted_faces: false,
                    cutout_leaves: self.java_meshing.is_some(),
                    water_filled: self.java_meshing.as_deref().unwrap_or_default(),
                    overlays: &overlays,
                    surface_rules: &self.surface_rules,
                },
                split,
            ),
            scratch,
        )
    }

    pub(in crate::stream) fn dependency_mask(
        &self,
        classifier: BlockClassifier,
        runtime_assets: &RuntimeAssets,
        network_id_mode: NetworkIdMode,
    ) -> MeshDependencyMask {
        let mut mask =
            mesh_dependency_mask(&classifier, runtime_assets, network_id_mode, &self.center);
        mask.diagonal_ao |= !self.surface_rules.is_empty();
        mask
    }
}

pub(in crate::stream) fn mesh_offset_index([x, y, z]: [i8; 3]) -> usize {
    (usize::from((x + 1) as u8) * 3 + usize::from((y + 1) as u8)) * 3 + usize::from((z + 1) as u8)
}

/// The owner that retains a mesh candidate until dispatch can examine it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::stream) enum MeshCandidateOrigin {
    /// The candidate was removed from the ready heap.
    Queued,
    /// A camera, completion or transfer probe must retain an unexamined candidate.
    Probe,
    /// The FIFO already retains the retry, so no extra heap or wake record is needed.
    Retry,
}

/// Mesh scheduler lanes: resident geometry, and removals for evicted or known-air keys.
pub(in crate::stream) const RESIDENT_MESH_LANE: usize = 0;
pub(in crate::stream) const MESH_REMOVAL_LANE: usize = 1;
