//! Finds each cell's solid, water and translucent spans in already-decoded column data.

use std::{collections::BTreeMap, sync::Arc};

use assets::{BLOCK_VISUAL_VARIANT_TOP_SNOW, BlockFlags, NetworkIdMode, RuntimeAssets, VisualKind};
use world::{
    BLOCKS_PER_SUB_CHUNK, BiomeStorage, Chunk, LightChannel, PalettedStorage, SubChunk,
    SubChunkLight,
};

use crate::{
    ColumnSpan, ColumnSummary, MAX_COLUMN_SPANS, MaterialId, SpanKind, SpanLight, SurfaceColours,
    SurfaceSlice,
    config::{BURIED_DEPTH_BLOCKS, COVERED_SKY_LOSS},
    summary::{COLUMN_CELLS, COLUMN_SIDE},
    surface_slice::SectionLight,
};

/// Block layers that can contribute to a surface, including water above a base layer.
pub(crate) const SURFACE_LAYERS: usize = 2;

/// Shared, immutable sections, biomes and light of one column, taken without copying them.
#[derive(Clone, Debug)]
pub struct ColumnSnapshot {
    pub(crate) sections: Arc<BTreeMap<i32, Arc<SubChunk>>>,
    pub(crate) biomes: Vec<(i32, Arc<BiomeStorage>)>,
    pub(crate) light: Vec<(i32, Arc<SubChunkLight>)>,
}

impl ColumnSnapshot {
    /// Sections keyed by absolute sub-chunk Y, with the biome storage of any of them.
    #[must_use]
    pub fn new(
        sections: Arc<BTreeMap<i32, Arc<SubChunk>>>,
        biomes: Vec<(i32, Arc<BiomeStorage>)>,
    ) -> Self {
        Self {
            sections,
            biomes,
            light: Vec::new(),
        }
    }

    /// Captures shared terrain and biome allocations without copying their storage.
    #[must_use]
    pub fn of(chunk: &Chunk) -> Self {
        let sections = chunk.shared_sub_chunks();
        let biomes = sections
            .keys()
            .filter_map(|&y| Some((y, chunk.biome_storage(y)?)))
            .collect();
        Self::new(sections, biomes)
    }

    /// Adds light by absolute sub-chunk Y. Sections left out are lit from the heightmap, so
    /// pass solved light only.
    #[must_use]
    pub fn with_light(mut self, light: Vec<(i32, Arc<SubChunkLight>)>) -> Self {
        self.light = light;
        self
    }

    /// Returns the captured biome storage for one absolute section.
    pub(crate) fn biome(&self, y: i32) -> Option<&BiomeStorage> {
        self.biomes
            .iter()
            .find(|(section, _)| *section == y)
            .map(|(_, storage)| storage.as_ref())
    }

    /// The light spans of section `y` read, sharing the packed nibbles.
    pub(crate) fn section_light(&self, y: i32) -> SectionLight {
        let at = |y: i32| {
            self.light
                .iter()
                .find(|(section, _)| *section == y)
                .map(|(_, light)| light.as_ref().clone())
        };
        SectionLight {
            own: at(y),
            above: at(y + 1),
        }
    }
}

/// What a dimension's terrain stands on, which decides how deep columns are followed and how
/// they are lit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TerrainForm {
    /// Ground down to the world's bottom under an open sky.
    #[default]
    Ground,
    /// Islands over the void without sky light, each followed to its true underside.
    Islands,
}

/// Session registries a summary resolves blocks and biomes against.
#[derive(Clone)]
pub struct SurfaceContext {
    /// The session's air runtime ID, which resolves as unknown in diagnostic assets.
    pub air: u32,
    pub assets: Arc<RuntimeAssets>,
    pub mode: NetworkIdMode,
    pub colours: Arc<SurfaceColours>,
    pub default_biome: u32,
    pub form: TerrainForm,
}

/// What extraction needs to know of one block state.
#[derive(Clone, Copy)]
struct Block {
    /// `None` for air, plants and thin decorations, seen through from above.
    kind: Option<SpanKind>,
    material: MaterialId,
    emission: u8,
    filter: u8,
}

impl Block {
    const AIR: Self = Self {
        kind: None,
        material: MaterialId::UNKNOWN,
        emission: 0,
        filter: 0,
    };

    /// True when a section of only such blocks changes nothing but which spans are open.
    fn is_clear(&self) -> bool {
        self.kind.is_none() && self.emission == 0 && self.filter == 0
    }
}

impl SurfaceContext {
    fn classify(&self, runtime_id: u32) -> Block {
        if runtime_id == self.air {
            return Block::AIR;
        }
        let block = self.assets.resolve(self.mode, runtime_id);
        if block.is_known() && block.flags().contains(BlockFlags::AIR) {
            return Block::AIR;
        }
        let covers = || {
            block
                .model_template()
                .is_some_and(|template| self.colours.model_covers_top(template))
        };
        let kind = match block.kind() {
            _ if !block.is_known() => Some(SpanKind::Solid),
            VisualKind::Invisible | VisualKind::Cross => None,
            VisualKind::Liquid if self.colours.is_water(self.colours.top_material(block)) => {
                Some(SpanKind::Water)
            }
            VisualKind::Model
                if block.variant() & BLOCK_VISUAL_VARIANT_TOP_SNOW == 0 && !covers() =>
            {
                None
            }
            _ if self
                .colours
                .is_translucent(self.colours.top_material(block)) =>
            {
                Some(SpanKind::Translucent)
            }
            _ => Some(SpanKind::Solid),
        };
        let light = block.light_properties();
        Block {
            kind,
            material: self.colours.material_id(self.mode, runtime_id),
            emission: light.emission(),
            filter: light.filter(),
        }
    }

    fn biome(&self, biome: Option<&BiomeStorage>, x: u8, y: u8, z: u8) -> u16 {
        // Biome IDs are 16 bits on the wire.
        biome
            .and_then(|storage| storage.biome_id(x, y, z))
            .unwrap_or(self.default_biome) as u16
    }
}

/// Tells which spans of a column [`SurfaceScan`] stopped following before their true bottom:
/// those that end with a section as deep as [`SurfaceScan::finish_buried`] waits for. Islands
/// are always followed to theirs.
pub(crate) fn stopped_short(
    column: &ColumnSummary,
    form: TerrainForm,
) -> impl Fn(&ColumnSpan) -> bool + use<> {
    let lowest = column
        .cells()
        .map(|spans| spans.first().map(|top| i32::from(top.max_y) + 1))
        .min()
        .flatten()
        .filter(|_| form == TerrainForm::Ground);
    move |span| {
        lowest.is_some_and(|lowest| i32::from(span.min_y) <= lowest - BURIED_DEPTH_BLOCKS)
            && span.min_y.rem_euclid(COLUMN_SIDE as i16) == 0
    }
}

/// Summarises the spans of every cell from the highest visible block down.
#[must_use]
pub fn summarise_column(context: &SurfaceContext, column: &ColumnSnapshot) -> ColumnSummary {
    let mut scan = SurfaceScan::default();
    for (&y, section) in column.sections.iter().rev() {
        if scan.is_complete() {
            break;
        }
        let light = column.section_light(y);
        scan.section(context, y, section.storages(), column.biome(y), &light);
    }
    scan.finish()
}

/// One cell's spans so far and the state its next lower block continues from.
#[derive(Clone, Copy)]
struct CellScan {
    spans: [ColumnSpan; MAX_COLUMN_SPANS],
    len: u8,
    /// The last span reaches the lowest block visited.
    open: bool,
    /// Nothing lower is recorded.
    done: bool,
    /// The cell has no usable solved light, so its sky light comes from `sky`.
    unlit: bool,
    /// Sky light estimated from the blocks above alone.
    sky: u8,
    /// Light given off by the block just above.
    emission_above: u8,
}

impl CellScan {
    const NEW: Self = Self {
        spans: [ColumnSpan {
            min_y: 0,
            max_y: 0,
            material: MaterialId::UNKNOWN,
            biome: 0,
            light: SpanLight::new(0, 0),
            kind: SpanKind::Solid,
        }; MAX_COLUMN_SPANS],
        len: 0,
        open: false,
        done: false,
        unlit: false,
        sky: 15,
        emission_above: 0,
    };

    fn spans(&self) -> &[ColumnSpan] {
        &self.spans[..usize::from(self.len)]
    }

    /// The last span, if it is of `kind` and the next lower block may extend it.
    fn open_span(&mut self, kind: SpanKind) -> Option<&mut ColumnSpan> {
        if !self.open {
            return None;
        }
        self.spans[..usize::from(self.len)]
            .last_mut()
            .filter(|span| span.kind == kind)
    }

    /// Runs the open solid span down to `bottom`, if there is one.
    fn extend_solid(&mut self, bottom: i16) -> bool {
        let Some(span) = self.open_span(SpanKind::Solid) else {
            return false;
        };
        span.min_y = bottom;
        self.emission_above = 0;
        true
    }

    /// Ends the open span above blocks that are all clear.
    fn pass_clear(&mut self) {
        self.open = false;
        self.emission_above = 0;
    }

    /// Visits the next lower block, reading biome and light only for a new span.
    fn visit(
        &mut self,
        block: Block,
        y: i16,
        form: TerrainForm,
        biome: impl FnOnce() -> u16,
        light: impl FnOnce() -> Option<SpanLight>,
    ) {
        if let Some(kind) = block.kind {
            if let Some(span) = self.open_span(kind) {
                span.min_y = y;
            } else {
                let light = self.span_light(block, light(), form);
                self.push(ColumnSpan {
                    min_y: y,
                    max_y: y,
                    material: block.material,
                    biome: biome(),
                    light,
                    kind,
                });
                if kind == SpanKind::Solid {
                    self.sky = self.sky.saturating_sub(COVERED_SKY_LOSS);
                }
            }
        } else {
            self.open = false;
        }
        if block.kind != Some(SpanKind::Solid) {
            self.sky = self.sky.saturating_sub(block.filter);
        }
        self.emission_above = block.emission;
    }

    /// Light above a new span: the solved sample, or an estimate from the blocks around it.
    /// Dark sky over the highest span means its light was never solved, except where there is
    /// no sky light at all.
    fn span_light(
        &mut self,
        block: Block,
        solved: Option<SpanLight>,
        form: TerrainForm,
    ) -> SpanLight {
        let sunlit = form == TerrainForm::Ground;
        if self.len == 0 {
            self.unlit = solved.is_none_or(|light| sunlit && light.sky() == 0);
        }
        match solved {
            Some(light) if !self.unlit => light,
            _ => SpanLight::new(
                if sunlit { self.sky } else { 0 },
                solved
                    .map_or(0, SpanLight::block)
                    .max(self.emission_above)
                    .max(block.emission.saturating_sub(1)),
            ),
        }
    }

    /// Records a span. A full cell keeps its highest ones and this, the deepest so far.
    fn push(&mut self, span: ColumnSpan) {
        let slot = usize::from(self.len).min(MAX_COLUMN_SPANS - 1);
        self.spans[slot] = span;
        self.len = slot as u8 + 1;
        self.open = true;
    }
}

/// Resumable top-down extraction.
pub struct SurfaceScan {
    cells: [CellScan; COLUMN_CELLS],
    /// The section below the last one visited; missing sections are air.
    next: Option<i32>,
    complete: bool,
    indices: [[u32; BLOCKS_PER_SUB_CHUNK]; SURFACE_LAYERS],
}

impl Default for SurfaceScan {
    fn default() -> Self {
        Self {
            cells: [CellScan::NEW; COLUMN_CELLS],
            next: None,
            complete: false,
            indices: [[0; BLOCKS_PER_SUB_CHUNK]; SURFACE_LAYERS],
        }
    }
}

impl SurfaceScan {
    /// Most heap one summary and its encoding take beside the scan itself.
    pub const OUTPUT_BYTES: usize = COLUMN_CELLS * MAX_COLUMN_SPANS * size_of::<ColumnSpan>()
        + crate::summary::MAX_RAW_BYTES
        + 2 * crate::summary::MAX_ENCODED_BYTES;

    /// True when deeper sections cannot affect any cell.
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Applies a bounded, owned slice in descending section order.
    pub fn apply(&mut self, context: &SurfaceContext, slice: &SurfaceSlice) {
        for section in slice.sections.iter() {
            if self.is_complete() {
                break;
            }
            self.section(
                context,
                section.y,
                &section.storages,
                section.biome.as_ref(),
                &section.light,
            );
        }
    }

    /// Applies one section using the same classification and scan order as full extraction.
    fn section(
        &mut self,
        context: &SurfaceContext,
        section_y: i32,
        storages: &[PalettedStorage],
        biome: Option<&BiomeStorage>,
        light: &SectionLight,
    ) {
        if self.next.replace(section_y - 1) != Some(section_y) {
            self.pass_clear();
        }
        let blocks: [Vec<Block>; SURFACE_LAYERS] = std::array::from_fn(|layer| {
            storages.get(layer).map_or_else(Vec::new, |storage| {
                storage
                    .palette()
                    .values()
                    .iter()
                    .map(|&id| context.classify(id))
                    .collect()
            })
        });
        if blocks.iter().flatten().all(Block::is_clear) {
            self.pass_clear();
            return;
        }
        let bottom = (section_y * 16) as i16;
        let solid = !blocks[0].is_empty()
            && blocks[0]
                .iter()
                .all(|block| block.kind == Some(SpanKind::Solid));
        // Buried sections usually extend every cell, so they need no block indices.
        let mut unfinished = 0;
        for cell in self.cells.iter_mut().filter(|cell| !cell.done) {
            unfinished += usize::from(!(solid && cell.extend_solid(bottom)));
        }
        if unfinished > 0 {
            self.blocks(context, section_y, storages, &blocks, solid, biome, light);
        }
        if context.form == TerrainForm::Ground {
            self.finish_buried(i32::from(bottom));
        }
    }

    /// Visits every block of a section below the cells still being followed.
    #[allow(clippy::too_many_arguments)]
    fn blocks(
        &mut self,
        context: &SurfaceContext,
        section_y: i32,
        storages: &[PalettedStorage],
        blocks: &[Vec<Block>; SURFACE_LAYERS],
        solid: bool,
        biome: Option<&BiomeStorage>,
        light: &SectionLight,
    ) {
        let Self { cells, indices, .. } = self;
        for (storage, indices) in storages.iter().zip(indices.iter_mut()) {
            storage.palette_indices(indices);
        }
        let block_at = |layer: usize, linear: usize| {
            blocks[layer]
                .get(indices[layer][linear] as usize)
                .copied()
                .unwrap_or(Block::AIR)
        };
        let bottom = (section_y * 16) as i16;
        for (index, cell) in cells.iter_mut().enumerate() {
            if cell.done {
                continue;
            }
            let (x, z) = (index % COLUMN_SIDE, index / COLUMN_SIDE);
            for local_y in (0..16_u8).rev() {
                if solid && cell.extend_solid(bottom) {
                    break;
                }
                let linear = (x << 8) | (z << 4) | usize::from(local_y);
                let mut block = block_at(0, linear);
                if block.kind.is_none() {
                    // A plant or other see-through block can hold water or snow beside it.
                    let second = block_at(1, linear);
                    if second.kind.is_some() {
                        block = second;
                    }
                }
                let (x, z) = (x as u8, z as u8);
                cell.visit(
                    block,
                    bottom + i16::from(local_y),
                    context.form,
                    || context.biome(biome, x, local_y, z),
                    || {
                        let (section, y) = if local_y == 15 {
                            (&light.above, 0)
                        } else {
                            (&light.own, local_y + 1)
                        };
                        let section = section.as_ref()?;
                        Some(SpanLight::new(
                            section.get(LightChannel::Sky, x, y, z)?,
                            section.get(LightChannel::Block, x, y, z)?,
                        ))
                    },
                );
            }
        }
    }

    fn pass_clear(&mut self) {
        self.cells.iter_mut().for_each(CellScan::pass_clear);
    }

    /// Stops following cells that end in a span reaching [`BURIED_DEPTH_BLOCKS`] below the
    /// column's lowest surface, once every cell has one.
    fn finish_buried(&mut self, bottom: i32) {
        let mut lowest = i32::MAX;
        for cell in &self.cells {
            let Some(top) = cell.spans().first() else {
                return;
            };
            lowest = lowest.min(i32::from(top.max_y) + 1);
        }
        if bottom > lowest - BURIED_DEPTH_BLOCKS {
            return;
        }
        self.complete = true;
        for cell in &mut self.cells {
            cell.done |= cell.open;
            self.complete &= cell.done;
        }
    }

    /// The spans found, once the source is exhausted or the scan complete.
    #[must_use]
    pub fn finish(self) -> ColumnSummary {
        let mut summary = ColumnSummary::default();
        for (index, cell) in self.cells.iter().enumerate() {
            summary.set_next(index, cell.spans());
        }
        summary
    }
}
