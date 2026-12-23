//! The visible top of a column in the active pack's colours.

use std::{collections::HashMap, sync::Arc};

use assets::ResolvedBiomeTints;

use crate::{
    COLUMN_CELLS, COLUMN_SIDE, ColumnSpan, ColumnSummary, MaterialId, SpanKind, SurfaceColours,
    config::{
        MAX_WATER_SCAN_DEPTH, UNKNOWN_SURFACE_RGB, WATER_DEPTH_TRANSMITTANCE, WATER_SURFACE_OPACITY,
    },
};

/// The visible top of one block column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SurfaceCell {
    /// Y of the top face of the highest visible block, or [`SurfaceCell::EMPTY_HEIGHT`].
    pub height: i16,
    /// sRGB colour as seen from above, with any water already blended over its floor.
    pub rgb: [u8; 3],
    /// Blocks of water above the floor; zero for dry land.
    pub water_depth: u8,
}

impl SurfaceCell {
    /// Height of a column with no visible block.
    pub const EMPTY_HEIGHT: i16 = i16::MIN;
    pub const EMPTY: Self = Self {
        height: Self::EMPTY_HEIGHT,
        rgb: [0; 3],
        water_depth: 0,
    };

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.height == Self::EMPTY_HEIGHT
    }
}

/// Surface cells of one 16×16 column, indexed `z * 16 + x`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceColumn {
    cells: Box<[SurfaceCell; COLUMN_CELLS]>,
}

impl Default for SurfaceColumn {
    fn default() -> Self {
        Self {
            cells: Box::new([SurfaceCell::EMPTY; COLUMN_CELLS]),
        }
    }
}

impl SurfaceColumn {
    #[must_use]
    pub fn cells(&self) -> &[SurfaceCell; COLUMN_CELLS] {
        &self.cells
    }

    pub fn cells_mut(&mut self) -> &mut [SurfaceCell; COLUMN_CELLS] {
        &mut self.cells
    }

    /// The cell at local `x`, `z`, each below 16.
    #[must_use]
    pub fn cell(&self, x: usize, z: usize) -> SurfaceCell {
        self.cells[z * COLUMN_SIDE + x]
    }
}

/// Colours stored materials and biomes have now. Summaries keep neither colour, so changing
/// the palette recolours them as they are.
#[derive(Clone)]
pub struct SurfacePalette(Source);

#[derive(Clone)]
enum Source {
    Pack {
        colours: Arc<SurfaceColours>,
        tints: Arc<ResolvedBiomeTints>,
    },
    Fixed(Arc<HashMap<MaterialId, [u8; 3]>>),
}

impl Default for SurfacePalette {
    /// Knows no material.
    fn default() -> Self {
        Self::fixed([])
    }
}

impl PartialEq for SurfacePalette {
    /// True for palettes sharing the same tables.
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (
                Source::Pack { colours, tints },
                Source::Pack {
                    colours: other_colours,
                    tints: other_tints,
                },
            ) => Arc::ptr_eq(colours, other_colours) && Arc::ptr_eq(tints, other_tints),
            (Source::Fixed(colours), Source::Fixed(other)) => Arc::ptr_eq(colours, other),
            _ => false,
        }
    }
}

impl SurfacePalette {
    /// The active pack's colours under the session's biome tints.
    #[must_use]
    pub const fn new(colours: Arc<SurfaceColours>, tints: Arc<ResolvedBiomeTints>) -> Self {
        Self(Source::Pack { colours, tints })
    }

    /// Given sRGB colours whatever the biome, for fixtures.
    #[must_use]
    pub fn fixed(colours: impl IntoIterator<Item = (MaterialId, [u8; 3])>) -> Self {
        Self(Source::Fixed(Arc::new(colours.into_iter().collect())))
    }

    /// sRGB of a material's top in a biome, in 0..=1; `None` for one the pack does not know.
    fn colour(&self, material: MaterialId, biome: u16) -> Option<[f32; 3]> {
        match &self.0 {
            Source::Pack { colours, tints } => {
                let record = tints.dense_index(u32::from(biome)) as usize;
                colours.surface(material, tints.records.get(record))
            }
            Source::Fixed(colours) => Some(colours.get(&material)?.map(unit)),
        }
    }
}

/// Resolves columns through one palette, looking each material and biome up once.
pub struct SurfaceResolver<'a> {
    palette: &'a SurfacePalette,
    known: HashMap<(MaterialId, u16), Option<[f32; 3]>>,
}

impl<'a> SurfaceResolver<'a> {
    #[must_use]
    pub fn new(palette: &'a SurfacePalette) -> Self {
        Self {
            palette,
            known: HashMap::new(),
        }
    }

    /// The column's surface, looking through water to its floor.
    #[must_use]
    pub fn column(&mut self, summary: &ColumnSummary) -> SurfaceColumn {
        let mut column = SurfaceColumn::default();
        for (cell, spans) in column.cells.iter_mut().zip(summary.cells()) {
            *cell = self.cell(spans);
        }
        column
    }

    fn cell(&mut self, spans: &[ColumnSpan]) -> SurfaceCell {
        let Some(surface) = Surface::of(spans) else {
            return SurfaceCell::EMPTY;
        };
        let top = self.colour_or_unknown(surface.top);
        let rgb = match surface.floor {
            Some(floor) => {
                let floor = self.colour_or_unknown(floor);
                let opacity = water_opacity(surface.water_depth);
                std::array::from_fn(|channel| {
                    top[channel] * opacity + floor[channel] * (1.0 - opacity)
                })
            }
            None => top,
        };
        SurfaceCell {
            height: surface.top.max_y.saturating_add(1),
            rgb: rgb.map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8),
            water_depth: surface.water_depth,
        }
    }

    fn colour(&mut self, span: &ColumnSpan) -> Option<[f32; 3]> {
        *self
            .known
            .entry((span.material, span.biome))
            .or_insert_with(|| self.palette.colour(span.material, span.biome))
    }

    fn colour_or_unknown(&mut self, span: &ColumnSpan) -> [f32; 3] {
        self.colour(span)
            .unwrap_or_else(|| UNKNOWN_SURFACE_RGB.map(unit))
    }

    /// True when every colour the cell shows is known to the palette.
    fn knows(&mut self, surface: &Surface<'_>) -> bool {
        self.colour(surface.top).is_some()
            && surface
                .floor
                .is_none_or(|floor| self.colour(floor).is_some())
    }
}

/// The spans of a cell that are seen from above.
struct Surface<'a> {
    top: &'a ColumnSpan,
    /// Blocks of water from the top down, at most [`MAX_WATER_SCAN_DEPTH`].
    water_depth: u8,
    /// What shows through the water, unless it is too deep.
    floor: Option<&'a ColumnSpan>,
}

impl<'a> Surface<'a> {
    fn of(spans: &'a [ColumnSpan]) -> Option<Self> {
        let top = spans.first()?;
        let wet = spans
            .iter()
            .take_while(|span| span.kind == SpanKind::Water)
            .count();
        let depth: i32 = spans[..wet]
            .iter()
            .map(|span| i32::from(span.max_y) - i32::from(span.min_y) + 1)
            .sum();
        let deepest = i32::from(MAX_WATER_SCAN_DEPTH);
        Some(Self {
            top,
            water_depth: depth.min(deepest) as u8,
            floor: spans.get(wet).filter(|_| (1..=deepest).contains(&depth)),
        })
    }

    /// True when both show the same blocks in the same biomes. Unknown blocks match nothing,
    /// each other included, as they may be different blocks.
    fn same_blocks(&self, other: &Self) -> bool {
        let look = |span: &ColumnSpan| (span.kind, span.material, span.biome);
        let same = |a: &ColumnSpan, b: &ColumnSpan| {
            a.material != MaterialId::UNKNOWN && look(a) == look(b)
        };
        same(self.top, other.top)
            && match (self.floor, other.floor) {
                (Some(a), Some(b)) => same(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

/// Largest per-channel sRGB gap between equal surfaces: one step of rounding.
const COLOUR_TOLERANCE: u8 = 1;

/// Share of cells whose surfaces agree within a block in height and either show the same
/// blocks or look the same in `palette`, empty cells agreeing only with empty.
#[must_use]
pub fn surface_similarity(a: &ColumnSummary, b: &ColumnSummary, palette: &SurfacePalette) -> f32 {
    let mut resolver = SurfaceResolver::new(palette);
    let agreeing = a
        .cells()
        .zip(b.cells())
        .filter(|&(a, b)| match (Surface::of(a), Surface::of(b)) {
            (None, None) => true,
            (Some(x), Some(y)) => {
                x.top.max_y.abs_diff(y.top.max_y) <= 1
                    && (x.same_blocks(&y)
                        || resolver.knows(&x)
                            && resolver.knows(&y)
                            && resolver
                                .cell(a)
                                .rgb
                                .into_iter()
                                .zip(resolver.cell(b).rgb)
                                .all(|(a, b)| a.abs_diff(b) <= COLOUR_TOLERANCE))
            }
            _ => false,
        })
        .count();
    agreeing as f32 / COLUMN_CELLS as f32
}

/// Share of the water colour over the floor after `depth` blocks.
fn water_opacity(depth: u8) -> f32 {
    1.0 - (1.0 - WATER_SURFACE_OPACITY)
        * WATER_DEPTH_TRANSMITTANCE.powi(i32::from(depth.saturating_sub(1)))
}

fn unit(channel: u8) -> f32 {
    f32::from(channel) / 255.0
}
