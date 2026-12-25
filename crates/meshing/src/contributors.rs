use assets::{
    BLOCK_VISUAL_VARIANT_TOP_SNOW, BlockFace, BlockFlags, ContributorRole, DIAGNOSTIC_MATERIAL,
    NO_MODEL_TEMPLATE, NetworkIdMode, RuntimeAssets, TerrainMarker, VisualKind,
    seasonal_foliage::SeasonalFoliageBlock, seasonal_foliage::seasonal_foliage_cell_shelters,
};
use world::{PalettedStorage, SubChunk};

use crate::{BlockClassifier, Face, SIDE};

#[path = "contributors/mesh_inputs.rs"]
pub(crate) mod mesh_inputs;

#[derive(Debug, Clone, Copy)]
pub(crate) struct ResolvedPaletteEntry {
    pub(crate) network_value: u32,
    pub(crate) sequential_id: Option<u32>,
    pub(crate) contributor_role: ContributorRole,
    pub(crate) flags: BlockFlags,
    pub(crate) faces: [u32; Face::ALL.len()],
    pub(crate) kind: VisualKind,
    pub(crate) model_template: u32,
    pub(crate) variant: u32,
}

impl ResolvedPaletteEntry {
    pub(crate) const AIR: Self = Self {
        network_value: 0,
        sequential_id: None,
        contributor_role: ContributorRole::Air,
        flags: BlockFlags::AIR,
        faces: [DIAGNOSTIC_MATERIAL; Face::ALL.len()],
        kind: VisualKind::Invisible,
        model_template: NO_MODEL_TEMPLATE,
        variant: 0,
    };
    const DIAGNOSTIC: Self = Self {
        network_value: 0,
        sequential_id: None,
        contributor_role: ContributorRole::Primary,
        flags: BlockFlags::empty(),
        faces: [DIAGNOSTIC_MATERIAL; Face::ALL.len()],
        kind: VisualKind::Diagnostic,
        model_template: NO_MODEL_TEMPLATE,
        variant: 0,
    };

    const fn air(network_value: u32) -> Self {
        Self {
            network_value,
            ..Self::AIR
        }
    }

    const fn diagnostic(network_value: u32, sequential_id: Option<u32>) -> Self {
        Self {
            network_value,
            sequential_id,
            ..Self::DIAGNOSTIC
        }
    }

    pub(crate) const fn emits_cube_geometry(self) -> bool {
        self.flags.contains(BlockFlags::CUBE_GEOMETRY)
            || matches!(self.kind, VisualKind::Diagnostic)
    }

    /// Whether a voxel holding only this entry fully occludes its faces, as its
    /// [`ResolvedContributors::geometry_entry`] would answer.
    const fn occludes_alone(&self) -> bool {
        matches!(self.contributor_role, ContributorRole::Primary)
            && self.flags.contains(BlockFlags::OCCLUDES_FULL_FACE)
            && !self.flags.contains(BlockFlags::AIR)
    }
}

/// Palette-native contributors resolved for one sub-chunk coordinate.
///
/// A diagnostic is mutually exclusive with real contributors. A second,
/// model-routed block (a plant under top snow or under a placed block) is kept
/// beside the primary so both are tessellated. Liquid geometry is meshed
/// separately, but its exact network value is retained here so layered
/// plants/solids do not erase it.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResolvedContributors {
    primary: Option<ResolvedPaletteEntry>,
    extra_model: Option<ResolvedPaletteEntry>,
    liquid: Option<ResolvedPaletteEntry>,
    diagnostic: Option<ResolvedPaletteEntry>,
}

impl ResolvedContributors {
    pub(crate) const fn primary_entry(self) -> Option<ResolvedPaletteEntry> {
        self.primary
    }

    pub(crate) const fn liquid_entry(self) -> Option<ResolvedPaletteEntry> {
        self.liquid
    }

    #[must_use]
    pub const fn primary_network_value(self) -> Option<u32> {
        match self.primary {
            Some(entry) => Some(entry.network_value),
            None => None,
        }
    }

    #[must_use]
    pub const fn liquid_network_value(self) -> Option<u32> {
        match self.liquid {
            Some(entry) => Some(entry.network_value),
            None => None,
        }
    }

    #[must_use]
    pub const fn diagnostic_network_value(self) -> Option<u32> {
        match self.diagnostic {
            Some(entry) => Some(entry.network_value),
            None => None,
        }
    }

    /// Certifies a full opaque cube using the same resolved contributor as terrain meshing.
    pub fn is_opaque_cube(self, assets: &RuntimeAssets) -> bool {
        let entry = self.geometry_entry();
        self.diagnostic.is_none()
            && entry
                .flags
                .contains(BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE)
            && matches!(entry.kind, VisualKind::Cube)
            && entry.faces.into_iter().all(|id| {
                // Runtime asset validation requires all positional variants to share flags.
                assets.materials().get(id as usize).is_some_and(|material| {
                    material.flags
                        & (assets::MATERIAL_FLAG_ALPHA_BLEND
                            | assets::MATERIAL_FLAG_ALPHA_CUTOUT
                            | assets::MATERIAL_FLAG_TWO_SIDED)
                        == 0
                })
            })
    }

    /// Whether resolution retained no geometry, liquid or diagnostic contributor.
    pub const fn is_empty(self) -> bool {
        self.primary.is_none() && self.liquid.is_none() && self.diagnostic.is_none()
    }

    pub(crate) const fn geometry_entry(self) -> ResolvedPaletteEntry {
        match (self.diagnostic, self.primary, self.liquid) {
            (Some(entry), _, _) | (None, Some(entry), _) => entry,
            (None, None, Some(_)) | (None, None, None) => ResolvedPaletteEntry::AIR,
        }
    }

    fn push(&mut self, entry: ResolvedPaletteEntry) {
        if self.diagnostic.is_some() || entry.flags.contains(BlockFlags::AIR) {
            return;
        }
        match entry.contributor_role {
            ContributorRole::Primary => {
                match self.primary {
                    None => self.primary = Some(entry),
                    Some(primary) if self.extra_model.is_none() => {
                        // TopSnow tessellates the underlying crossed plant on
                        // that plant's own render layer, independently of its
                        // opaque snow surface.
                        if primary.variant & BLOCK_VISUAL_VARIANT_TOP_SNOW != 0
                            && entry.kind == VisualKind::Cross
                        {
                            self.extra_model = Some(entry);
                        } else if entry.variant & BLOCK_VISUAL_VARIANT_TOP_SNOW != 0
                            && primary.kind == VisualKind::Cross
                        {
                            self.primary = Some(entry);
                            self.extra_model = Some(primary);
                        // The chunk builder also tessellates any other extra
                        // block in its own layer, such as a plant left under a
                        // block placed over covering snow. Model geometry has
                        // its own route; two cube contributors stay unsupported.
                        } else if is_model_kind(entry) {
                            self.extra_model = Some(entry);
                        } else if is_model_kind(primary) {
                            self.primary = Some(entry);
                            self.extra_model = Some(primary);
                        } else {
                            self.fail_closed(entry.network_value, entry.sequential_id);
                        }
                    }
                    Some(_) => self.fail_closed(entry.network_value, entry.sequential_id),
                }
            }
            ContributorRole::LiquidAdditional if matches!(entry.kind, VisualKind::Liquid) => {
                if self
                    .liquid
                    .is_some_and(|liquid| liquid.network_value != entry.network_value)
                {
                    self.fail_closed(entry.network_value, entry.sequential_id);
                } else if self.liquid.is_none() {
                    self.liquid = Some(entry);
                }
            }
            ContributorRole::LiquidAdditional | ContributorRole::Air => {
                self.fail_closed(entry.network_value, entry.sequential_id);
            }
        }
    }

    fn fail_closed(&mut self, network_value: u32, sequential_id: Option<u32>) {
        self.primary = None;
        self.extra_model = None;
        self.liquid = None;
        self.diagnostic = Some(ResolvedPaletteEntry::diagnostic(
            network_value,
            sequential_id,
        ));
    }
}

pub(crate) enum PaletteSource<'a> {
    Air,
    Uniform(ResolvedContributors),
    Mixed(&'a [PalettedStorage]),
}

/// Block flags and six-face materials parallel to storage palettes, never to
/// the 4,096 voxel positions.
pub(crate) struct PaletteFacts<'a> {
    pub(crate) source: PaletteSource<'a>,
    uniform_seasonal_shelter: bool,
    /// Per-voxel answers of a mixed section, decoded once by [`PaletteFacts::decode_voxels`].
    decoded: bool,
    pub(crate) scratch: PaletteScratch,
}

/// A mixed section's [`PaletteFacts::at`] and seasonal-shelter answers for all 4,096 voxels, as
/// an index into a table holding one answer per distinct combination of layer palette indices.
#[derive(Default)]
struct DecodedVoxels {
    voxels: Vec<u16>,
    entries: Vec<ResolvedPaletteEntry>,
    shelters: Vec<bool>,
    /// Whether [`PaletteFacts::model_entries_at`] holds a model-template contributor.
    model_candidates: Vec<bool>,
    /// Cached [`PaletteFacts::model_entries_at`] answers per distinct voxel state.
    model_entries: Vec<[Option<ResolvedPaletteEntry>; 2]>,
}

/// Largest table of layer-index combinations a section decodes into; larger palettes keep the
/// packed lookups.
const MAX_DECODED_COMBINATIONS: usize = 1 << 12;

/// Owned palette answers and decode storage; no section or asset references survive a job.
#[derive(Default)]
pub(crate) struct PaletteScratch {
    entries: Vec<ResolvedPaletteEntry>,
    offsets: Vec<usize>,
    decoded: DecodedVoxels,
    indices: Vec<u16>,
    answer_of: Vec<u16>,
}

impl PaletteScratch {
    /// Counts the owned allocations without including any current mesh output.
    pub(crate) fn retained_bytes(&self) -> usize {
        self.entries.capacity() * size_of::<ResolvedPaletteEntry>()
            + self.offsets.capacity() * size_of::<usize>()
            + self.decoded.voxels.capacity() * size_of::<u16>()
            + self.decoded.entries.capacity() * size_of::<ResolvedPaletteEntry>()
            + self.decoded.shelters.capacity() * size_of::<bool>()
            + self.decoded.model_candidates.capacity() * size_of::<bool>()
            + self.decoded.model_entries.capacity() * size_of::<[Option<ResolvedPaletteEntry>; 2]>()
            + self.indices.capacity() * size_of::<u16>()
            + self.answer_of.capacity() * size_of::<u16>()
    }

    /// Clears job data and discards capacities above the ordinary section retention bounds.
    pub(crate) fn reset(&mut self) {
        use crate::scratch::{RETAIN_MULTIPLIER, reset_buffer};
        let palette = SIDE * SIDE * RETAIN_MULTIPLIER;
        reset_buffer(&mut self.entries, palette);
        reset_buffer(&mut self.offsets, 3 * RETAIN_MULTIPLIER);
        reset_buffer(&mut self.decoded.voxels, SIDE * SIDE * SIDE);
        reset_buffer(&mut self.decoded.entries, palette);
        reset_buffer(&mut self.decoded.shelters, palette);
        reset_buffer(&mut self.decoded.model_candidates, palette);
        reset_buffer(&mut self.decoded.model_entries, palette);
        reset_buffer(&mut self.indices, SIDE * SIDE * SIDE);
        reset_buffer(&mut self.answer_of, MAX_DECODED_COMBINATIONS);
    }
}

impl<'a> PaletteFacts<'a> {
    /// Resolves this section's palettes into newly owned working storage.
    pub(crate) fn new(
        classifier: BlockClassifier,
        visuals: &RuntimeAssets,
        network_id_mode: NetworkIdMode,
        sub_chunk: &'a SubChunk,
    ) -> Self {
        Self::with_scratch(
            classifier,
            visuals,
            network_id_mode,
            sub_chunk,
            PaletteScratch::default(),
        )
    }

    /// Resolves current palettes using owned storage from an earlier section.
    pub(crate) fn with_scratch(
        classifier: BlockClassifier,
        visuals: &RuntimeAssets,
        network_id_mode: NetworkIdMode,
        sub_chunk: &'a SubChunk,
        mut scratch: PaletteScratch,
    ) -> Self {
        scratch.reset();
        let mut contributors = ResolvedContributors::default();
        let mut main = Some(SeasonalFoliageBlock::AIR);
        let mut extra = None;
        let mut unsupported_extra = false;
        for (layer, storage) in sub_chunk.storages().iter().enumerate() {
            let Some(network_value) = storage.uniform_runtime_id() else {
                return Self::mixed(classifier, visuals, network_id_mode, sub_chunk, scratch);
            };
            let entry = resolve_palette_entry(classifier, visuals, network_id_mode, network_value);
            match layer {
                0 => main = Some(seasonal_block(entry)),
                1 => extra = Some(seasonal_block(entry)),
                _ => unsupported_extra |= !entry.flags.contains(BlockFlags::AIR),
            }
            contributors.push(entry);
        }

        let uniform_seasonal_shelter =
            unsupported_extra || seasonal_foliage_cell_shelters(main, extra);

        if contributors.is_empty() {
            Self {
                source: PaletteSource::Air,
                uniform_seasonal_shelter,
                decoded: false,
                scratch,
            }
        } else {
            Self {
                source: PaletteSource::Uniform(contributors),
                uniform_seasonal_shelter,
                decoded: false,
                scratch,
            }
        }
    }

    /// Resolves each storage palette into one flat table with layer offsets.
    fn mixed(
        classifier: BlockClassifier,
        visuals: &RuntimeAssets,
        network_id_mode: NetworkIdMode,
        sub_chunk: &'a SubChunk,
        mut scratch: PaletteScratch,
    ) -> Self {
        scratch.offsets.push(0);
        for storage in sub_chunk.storages() {
            scratch.entries.extend(
                storage.palette().values().iter().copied().map(|value| {
                    resolve_palette_entry(classifier, visuals, network_id_mode, value)
                }),
            );
            scratch.offsets.push(scratch.entries.len());
        }
        Self {
            source: PaletteSource::Mixed(sub_chunk.storages()),
            uniform_seasonal_shelter: true,
            decoded: false,
            scratch,
        }
    }

    /// Answers for a single storage layer in the flat palette table.
    fn layer_entries(&self, layer: usize) -> &[ResolvedPaletteEntry] {
        &self.scratch.entries[self.scratch.offsets[layer]..self.scratch.offsets[layer + 1]]
    }

    /// Decodes a mixed section's per-voxel answers once, for the section a mesher asks about
    /// every voxel and its neighbours; each distinct combination of layer palette indices is
    /// answered by the same lookups [`Self::at`] makes. Truncated storage stays undecoded.
    pub(crate) fn decode_voxels(&mut self) {
        let PaletteSource::Mixed(storages) = &self.source else {
            return;
        };
        // A combination of layer indices is a mixed-radix number, each layer's digit below
        // `1 << bits`, so it addresses a dense table with no hashing.
        let mut combinations = 1_usize;
        for storage in storages.iter() {
            combinations = combinations.saturating_mul(1 << storage.bits_per_index());
        }
        if combinations > MAX_DECODED_COMBINATIONS {
            return;
        }
        self.decoded = false;
        let mut decoded = std::mem::take(&mut self.scratch.decoded);
        decoded.voxels.clear();
        decoded.voxels.resize(SIDE * SIDE * SIDE, 0);
        decoded.entries.clear();
        decoded.shelters.clear();
        decoded.model_candidates.clear();
        decoded.model_entries.clear();
        let mut radix = 1_u16;
        for storage in storages.iter() {
            if !unpack_indices(storage, &mut self.scratch.indices) {
                self.scratch.decoded = decoded;
                return;
            }
            for (key, index) in decoded.voxels.iter_mut().zip(&self.scratch.indices) {
                *key += index * radix;
            }
            radix <<= storage.bits_per_index();
        }
        self.scratch.answer_of.clear();
        self.scratch.answer_of.resize(combinations, u16::MAX);
        for (linear, voxel) in decoded.voxels.iter_mut().enumerate() {
            let key = usize::from(*voxel);
            if self.scratch.answer_of[key] == u16::MAX {
                let (x, y, z) = (linear >> 8, linear & 15, (linear >> 4) & 15);
                self.scratch.answer_of[key] = decoded.entries.len() as u16;
                decoded.entries.push(self.at(x, y, z));
                decoded.shelters.push(self.seasonal_shelters_at(x, y, z));
                let model_entries = self.model_entries_at(x, y, z);
                decoded
                    .model_candidates
                    .push(model_entries.into_iter().flatten().any(is_model_entry));
                decoded.model_entries.push(model_entries);
            }
            *voxel = self.scratch.answer_of[key];
        }
        self.scratch.decoded = decoded;
        self.decoded = true;
    }

    /// False only when the voxel provably has no [`is_model_entry`] contributor in
    /// [`Self::model_entries_at`]; undecoded sections answer true.
    pub(crate) fn may_have_model_at(&self, x: usize, y: usize, z: usize) -> bool {
        self.decoded_slot(x, y, z)
            .is_none_or(|(decoded, slot)| decoded.model_candidates[slot])
    }

    /// The decoded table and answer slot of a voxel inside the section.
    fn decoded_slot(&self, x: usize, y: usize, z: usize) -> Option<(&DecodedVoxels, usize)> {
        if !self.decoded {
            return None;
        }
        let decoded = &self.scratch.decoded;
        if x >= SIDE || y >= SIDE || z >= SIDE {
            return None;
        }
        Some((
            decoded,
            usize::from(decoded.voxels[(x << 8) | (z << 4) | y]),
        ))
    }

    pub(crate) const fn is_air(&self) -> bool {
        matches!(self.source, PaletteSource::Air)
    }

    /// Native seasonal selection uses storage zero and its extra block, not
    /// the reordered surface/covered-plant rendering contributors.
    pub(crate) fn seasonal_shelters_at(&self, x: usize, y: usize, z: usize) -> bool {
        if let Some((decoded, slot)) = self.decoded_slot(x, y, z) {
            return decoded.shelters[slot];
        }
        let PaletteSource::Mixed(storages) = &self.source else {
            return self.uniform_seasonal_shelter;
        };
        let entry_at = |layer: usize| {
            packed_palette_index(&storages[layer], x, y, z)
                .and_then(|index| self.layer_entries(layer).get(index))
                .copied()
        };
        let main = (!storages.is_empty())
            .then(|| entry_at(0))
            .flatten()
            .map(seasonal_block);
        let extra = if storages.len() > 1 {
            let Some(entry) = entry_at(1) else {
                return true;
            };
            Some(seasonal_block(entry))
        } else {
            None
        };
        // Update packets can address layers beyond vanilla's two wire layers.
        // Unclassified non-air extras cannot prove an exposed seasonal cell.
        (2..storages.len())
            .any(|layer| entry_at(layer).is_none_or(|entry| !entry.flags.contains(BlockFlags::AIR)))
            || seasonal_foliage_cell_shelters(main, extra)
    }

    /// Whether any palette entry is a barrier, light-block or structure-void marker.
    pub(crate) fn has_terrain_markers(&self) -> bool {
        let is_marker = |entry: ResolvedPaletteEntry| {
            TerrainMarker::from_variant(entry.kind, entry.variant).is_some()
        };
        match &self.source {
            PaletteSource::Air => false,
            PaletteSource::Uniform(contributors) => is_marker(contributors.geometry_entry()),
            PaletteSource::Mixed(_) => self.scratch.entries.iter().copied().any(is_marker),
        }
    }

    pub(crate) fn has_model_geometry(&self) -> bool {
        match &self.source {
            PaletteSource::Air => false,
            PaletteSource::Uniform(contributors) => {
                is_model_entry(contributors.geometry_entry())
                    || contributors.extra_model.is_some_and(is_model_entry)
            }
            PaletteSource::Mixed(_) => self.scratch.entries.iter().copied().any(is_model_entry),
        }
    }

    /// Whether any resolved palette entry satisfies `pred`.
    pub(crate) fn has_liquid_entry(&self, pred: impl FnMut(ResolvedPaletteEntry) -> bool) -> bool {
        match &self.source {
            PaletteSource::Air => false,
            PaletteSource::Uniform(contributors) => contributors.liquid_entry().is_some_and(pred),
            PaletteSource::Mixed(_) => self.scratch.entries.iter().copied().any(pred),
        }
    }

    pub(crate) fn contributors_at(&self, x: usize, y: usize, z: usize) -> ResolvedContributors {
        match &self.source {
            PaletteSource::Air => ResolvedContributors::default(),
            PaletteSource::Uniform(contributors) => *contributors,
            PaletteSource::Mixed(storages) => {
                let mut contributors = ResolvedContributors::default();
                for (layer, storage) in storages.iter().enumerate() {
                    let Some(index) = packed_palette_index(storage, x, y, z) else {
                        contributors.fail_closed(0, None);
                        return contributors;
                    };
                    let Some(&entry) = self.layer_entries(layer).get(index) else {
                        contributors.fail_closed(0, None);
                        return contributors;
                    };
                    contributors.push(entry);
                }
                contributors
            }
        }
    }

    /// The primary contributor plus at most one extra model-routed block, such
    /// as a plant under top snow or under a placed block. The primary remains
    /// the sole neighbour-occlusion participant.
    pub(crate) fn model_entries_at(
        &self,
        x: usize,
        y: usize,
        z: usize,
    ) -> [Option<ResolvedPaletteEntry>; 2] {
        if let Some((decoded, slot)) = self.decoded_slot(x, y, z) {
            return decoded.model_entries[slot];
        }
        let contributors = self.contributors_at(x, y, z);
        [contributors.primary, contributors.extra_model]
    }

    /// Visits every voxel with `classify` applied to its [`Self::at`] answer. A decoded section
    /// classifies each distinct answer once instead of once per voxel.
    pub(crate) fn for_each_voxel_class<T: Copy>(
        &self,
        classify: impl Fn(&ResolvedPaletteEntry) -> T,
        mut visit: impl FnMut(usize, usize, usize, T),
    ) {
        if self.decoded {
            let decoded = &self.scratch.decoded;
            let classes = decoded.entries.iter().map(&classify).collect::<Vec<_>>();
            for (linear, &slot) in decoded.voxels.iter().enumerate() {
                visit(
                    linear >> 8,
                    linear & 15,
                    (linear >> 4) & 15,
                    classes[usize::from(slot)],
                );
            }
            return;
        }
        for x in 0..SIDE {
            for y in 0..SIDE {
                for z in 0..SIDE {
                    visit(x, y, z, classify(&self.at(x, y, z)));
                }
            }
        }
    }

    /// The class every voxel's [`Self::at`] answer shares, when a decoded section has just one.
    pub(crate) fn shared_class<T: PartialEq>(
        &self,
        classify: impl Fn(&ResolvedPaletteEntry) -> T,
    ) -> Option<T> {
        if !self.decoded {
            return None;
        }
        let (first, rest) = self.scratch.decoded.entries.split_first()?;
        let class = classify(first);
        rest.iter()
            .all(|entry| classify(entry) == class)
            .then_some(class)
    }

    /// Packs both classes of every voxel's [`Self::at`] answer into Y columns, indexed `[x][z]`
    /// with bit `y` for height `y`.
    pub(crate) fn y_columns(
        &self,
        classify: impl Fn(&ResolvedPaletteEntry) -> [bool; 2],
    ) -> [[[u64; SIDE]; SIDE]; 2] {
        let mut columns = [[[0; SIDE]; SIDE]; 2];
        if !self.decoded {
            self.for_each_voxel_class(classify, |x, y, z, [low, high]| {
                if low {
                    columns[0][x][z] |= 1 << y;
                }
                if high {
                    columns[1][x][z] |= 1 << y;
                }
            });
            return columns;
        }
        let decoded = &self.scratch.decoded;
        let classes = decoded
            .entries
            .iter()
            .map(|entry| {
                let [low, high] = classify(entry);
                u64::from(low) | u64::from(high) << 32
            })
            .collect::<Vec<_>>();
        for (column, voxels) in decoded.voxels.as_chunks::<SIDE>().0.iter().enumerate() {
            let packed = voxels.iter().enumerate().fold(0, |packed, (y, &slot)| {
                packed | classes[usize::from(slot)] << y
            });
            let (x, z) = (column / SIDE, column % SIDE);
            columns[0][x][z] = packed & u64::from(u32::MAX);
            columns[1][x][z] = packed >> 32;
        }
        columns
    }

    /// Keeps bit `u` of row `v` of `wanted` where the voxel at `coordinate(u, v)` fully occludes
    /// its faces, as [`Self::at`] answers it. Only wanted voxels are resolved, and a section of
    /// one layer reads only its packed indices.
    pub(crate) fn occluding_rows(
        &self,
        wanted: [u16; SIDE],
        coordinate: impl Fn(usize, usize) -> [usize; 3],
    ) -> [u16; SIDE] {
        let occludes =
            |entry: ResolvedPaletteEntry| entry.flags.contains(BlockFlags::OCCLUDES_FULL_FACE);
        match &self.source {
            PaletteSource::Air => [0; SIDE],
            PaletteSource::Uniform(contributors) => {
                if occludes(contributors.geometry_entry()) {
                    wanted
                } else {
                    [0; SIDE]
                }
            }
            PaletteSource::Mixed(_) if !self.scratch.entries.iter().copied().any(occludes) => {
                [0; SIDE]
            }
            PaletteSource::Mixed([storage]) => filter_rows(wanted, |u, v| {
                let [x, y, z] = coordinate(u, v);
                packed_palette_index(storage, x, y, z)
                    .and_then(|index| self.scratch.entries.get(index))
                    .is_some_and(ResolvedPaletteEntry::occludes_alone)
            }),
            PaletteSource::Mixed(_) => filter_rows(wanted, |u, v| {
                let [x, y, z] = coordinate(u, v);
                occludes(self.at(x, y, z))
            }),
        }
    }

    /// Resolves the surface used by cube visibility and neighbour occlusion.
    pub(crate) fn at(&self, x: usize, y: usize, z: usize) -> ResolvedPaletteEntry {
        if let Some((decoded, slot)) = self.decoded_slot(x, y, z) {
            return decoded.entries[slot];
        }
        let PaletteSource::Mixed(storages) = &self.source else {
            return self.contributors_at(x, y, z).geometry_entry();
        };
        let mut contributors = ResolvedContributors::default();
        for (layer, storage) in storages.iter().enumerate() {
            let Some(&entry) = packed_palette_index(storage, x, y, z)
                .and_then(|index| self.layer_entries(layer).get(index))
            else {
                return ResolvedPaletteEntry::diagnostic(0, None);
            };
            contributors.push(entry);
        }
        contributors.geometry_entry()
    }
}

/// Keeps bit `u` of row `v` where `keep(u, v)`, asking only about set bits.
fn filter_rows(mut rows: [u16; SIDE], keep: impl Fn(usize, usize) -> bool) -> [u16; SIDE] {
    for (v, row) in rows.iter_mut().enumerate() {
        let mut unread = *row;
        while unread != 0 {
            let u = unread.trailing_zeros() as usize;
            unread &= unread - 1;
            if !keep(u, v) {
                *row &= !(1 << u);
            }
        }
    }
    rows
}

/// A contributor the model pass tessellates: a crossed or model visual with a template.
pub(crate) const fn is_model_entry(entry: ResolvedPaletteEntry) -> bool {
    is_model_kind(entry) && entry.model_template != NO_MODEL_TEMPLATE
}

/// Whether `entry` draws through the model route rather than as a cube, even
/// before a template is admitted.
const fn is_model_kind(entry: ResolvedPaletteEntry) -> bool {
    matches!(entry.kind, VisualKind::Cross | VisualKind::Model)
}

const fn seasonal_block(entry: ResolvedPaletteEntry) -> SeasonalFoliageBlock {
    SeasonalFoliageBlock {
        flags: entry.flags,
        kind: entry.kind,
        variant: entry.variant,
    }
}

/// Resolves all bounded storage layers without expanding them into a flat
/// 4,096-entry block array.
pub struct ContributorResolver<'a> {
    facts: PaletteFacts<'a>,
    palette_entry_count: usize,
}

impl<'a> ContributorResolver<'a> {
    #[must_use]
    pub fn new(
        classifier: BlockClassifier,
        visuals: &RuntimeAssets,
        network_id_mode: NetworkIdMode,
        sub_chunk: &'a SubChunk,
    ) -> Self {
        Self {
            facts: PaletteFacts::new(classifier, visuals, network_id_mode, sub_chunk),
            palette_entry_count: sub_chunk
                .storages()
                .iter()
                .map(|storage| storage.palette().values().len())
                .sum(),
        }
    }

    /// Number of palette facts retained by this resolver. This is bounded by
    /// storage palette cardinality, never the 4,096 voxel coordinates.
    #[must_use]
    pub const fn palette_entry_count(&self) -> usize {
        self.palette_entry_count
    }

    #[must_use]
    pub fn resolve(&self, coordinate: [u8; 3]) -> ResolvedContributors {
        if coordinate
            .into_iter()
            .any(|coordinate| usize::from(coordinate) >= SIDE)
        {
            let mut contributors = ResolvedContributors::default();
            contributors.fail_closed(0, None);
            return contributors;
        }
        self.facts.contributors_at(
            usize::from(coordinate[0]),
            usize::from(coordinate[1]),
            usize::from(coordinate[2]),
        )
    }

    /// Resolves one coordinate directly from packed storage palettes without
    /// constructing the palette-fact cache. This path performs no heap
    /// allocation and is intended for sparse, per-frame queries such as the
    /// camera eye medium; full sub-chunk meshing should keep using `new`.
    #[must_use]
    pub fn resolve_direct(
        classifier: BlockClassifier,
        visuals: &RuntimeAssets,
        network_id_mode: NetworkIdMode,
        sub_chunk: &SubChunk,
        coordinate: [u8; 3],
    ) -> ResolvedContributors {
        if coordinate
            .into_iter()
            .any(|coordinate| usize::from(coordinate) >= SIDE)
        {
            let mut contributors = ResolvedContributors::default();
            contributors.fail_closed(0, None);
            return contributors;
        }

        let mut contributors = ResolvedContributors::default();
        for layer in 0..sub_chunk.storages().len() {
            let Some(network_value) =
                sub_chunk.runtime_id(layer, coordinate[0], coordinate[1], coordinate[2])
            else {
                contributors.fail_closed(0, None);
                return contributors;
            };
            contributors.push(resolve_palette_entry(
                classifier,
                visuals,
                network_id_mode,
                network_value,
            ));
        }
        contributors
    }
}

pub(crate) fn resolve_palette_entry(
    classifier: BlockClassifier,
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    network_value: u32,
) -> ResolvedPaletteEntry {
    if classifier.is_air(network_value) {
        return ResolvedPaletteEntry::air(network_value);
    }
    palette_entry_of_block(
        visuals,
        network_id_mode,
        network_value,
        visuals.resolve(network_id_mode, network_value),
    )
}

/// The non-air [`resolve_palette_entry`] answer for `block`, which must be
/// `visuals.resolve(network_id_mode, network_value)`; callers that already hold the
/// resolved block reuse it instead of resolving (and counting a miss) twice.
pub(crate) fn palette_entry_of_block(
    visuals: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    network_value: u32,
    block: assets::ResolvedBlock,
) -> ResolvedPaletteEntry {
    let sequential_id = if block.is_known() {
        match network_id_mode {
            NetworkIdMode::Sequential => Some(network_value),
            NetworkIdMode::Hashed => visuals.sequential_id_for_hash(network_value),
        }
    } else {
        None
    };
    let mut flags = block.flags();
    flags.remove(BlockFlags::AIR);
    let faces = if flags.contains(BlockFlags::CUBE_GEOMETRY)
        || matches!(block.kind(), VisualKind::Liquid | VisualKind::Model)
    {
        Face::ALL.map(|face| block.face(block_face(face)).material_id())
    } else {
        flags.remove(BlockFlags::LEAF_MODEL);
        if block.kind() != VisualKind::Model {
            flags.remove(BlockFlags::OCCLUDES_FULL_FACE);
        }
        [DIAGNOSTIC_MATERIAL; Face::ALL.len()]
    };
    ResolvedPaletteEntry {
        network_value,
        sequential_id,
        contributor_role: block.contributor_role(),
        flags,
        faces,
        kind: block.kind(),
        model_template: block.model_template().unwrap_or(NO_MODEL_TEMPLATE),
        variant: block.variant(),
    }
}

pub(crate) const fn pack_model_transform(local: [u8; 3], transform: u32) -> u32 {
    (local[0] as u32)
        | ((local[1] as u32) << 4)
        | ((local[2] as u32) << 8)
        | ((transform << 12) & !crate::MODEL_REF_FLAG_RANDOM_OFFSET)
}

/// Writes every palette index in packed linear order; false when words do not cover the section.
fn unpack_indices(storage: &PalettedStorage, indices: &mut Vec<u16>) -> bool {
    indices.clear();
    let voxels = SIDE * SIDE * SIDE;
    let bits = usize::from(storage.bits_per_index());
    if bits == 0 {
        indices.resize(voxels, 0);
        return true;
    }
    if bits > 16 {
        return false;
    }
    let values_per_word = 32 / bits;
    let words = storage.packed_words();
    if words.len() * values_per_word < voxels {
        return false;
    }
    let mask = (1_u32 << bits) - 1;
    for &word in words {
        for slot in 0..values_per_word {
            if indices.len() == voxels {
                return true;
            }
            indices.push(((word >> (slot * bits)) & mask) as u16);
        }
    }
    true
}

/// Palette index of one voxel in `storage`, `None` outside the section or past its words;
/// the same answer [`PalettedStorage::runtime_id`] looks its palette value up with.
pub(crate) fn packed_palette_index(
    storage: &PalettedStorage,
    x: usize,
    y: usize,
    z: usize,
) -> Option<usize> {
    if x >= SIDE || y >= SIDE || z >= SIDE {
        return None;
    }
    if storage.bits_per_index() == 0 {
        return Some(0);
    }

    let linear = (x << 8) | (z << 4) | y;
    let bits = usize::from(storage.bits_per_index());
    let values_per_word = 32 / bits;
    let word = *storage.packed_words().get(linear / values_per_word)?;
    let shift = (linear % values_per_word) * bits;
    let mask = (1_u32 << storage.bits_per_index()) - 1;
    Some(((word >> shift) & mask) as usize)
}

const fn block_face(face: Face) -> BlockFace {
    match face {
        Face::NegativeX => BlockFace::West,
        Face::PositiveX => BlockFace::East,
        Face::NegativeY => BlockFace::Down,
        Face::PositiveY => BlockFace::Up,
        Face::NegativeZ => BlockFace::North,
        Face::PositiveZ => BlockFace::South,
    }
}

#[cfg(test)]
#[path = "contributors/tests.rs"]
mod tests;
