//! What shows of a column in the active pack's colours.

use std::{collections::HashMap, sync::Arc};

use assets::ResolvedBiomeTints;

use crate::{
    COLUMN_CELLS, COLUMN_SIDE, ColumnSpan, ColumnSummary, MAX_COLUMN_SPANS, MaterialId, SpanKind,
    SpanLight, SurfaceColours,
    config::{
        MAX_WATER_SCAN_DEPTH, UNKNOWN_SURFACE_RGB, WATER_DEPTH_TRANSMITTANCE, WATER_SURFACE_OPACITY,
    },
    extract::stopped_short,
};

/// Blocks stacked without a gap, seen as one opaque body with the look of its top.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SurfaceRun {
    /// Y of the top face.
    pub height: i16,
    /// Y of the underside, or for `rooted` ground the depth it is known to reach.
    pub bottom: i16,
    /// The ground goes on below `bottom`, too deep to have been stored.
    pub rooted: bool,
    /// sRGB colour as seen from above, with any water already blended over its floor.
    pub rgb: [u8; 3],
    /// Light in the cell above the top.
    pub light: SpanLight,
    /// Blocks of water above the floor; zero for dry land.
    pub water_depth: u8,
}

/// The runs of every cell of a square column, each cell's from the highest down with air
/// between them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceColumn {
    side: usize,
    runs: Vec<SurfaceRun>,
    /// Where each cell's runs end in `runs`.
    ends: Vec<u16>,
}

const _: () = assert!(COLUMN_CELLS * MAX_COLUMN_SPANS <= u16::MAX as usize);

impl Default for SurfaceColumn {
    /// A column of air.
    fn default() -> Self {
        Self::with_cells(COLUMN_SIDE, |_, _, _| {})
    }
}

impl SurfaceColumn {
    /// Builds a full-detail column from each cell's runs, for fixtures.
    #[must_use]
    pub fn from_fn<R: AsRef<[SurfaceRun]>>(mut cell: impl FnMut(usize, usize) -> R) -> Self {
        Self::with_cells(COLUMN_SIDE, |x, z, runs| {
            runs.extend_from_slice(cell(x, z).as_ref());
        })
    }

    /// Open sunlit ground of one colour whose surface is at `height`, for fixtures.
    #[must_use]
    pub fn flat(height: i16, rgb: [u8; 3]) -> Self {
        let ground = SurfaceRun {
            height,
            bottom: height - 16,
            rgb,
            light: SpanLight::new(15, 0),
            ..SurfaceRun::default()
        };
        Self::from_fn(|_, _| [ground])
    }

    /// Fills `side`² cells in order; `cell` appends the runs at its `x` and `z`.
    pub(crate) fn with_cells(
        side: usize,
        mut cell: impl FnMut(usize, usize, &mut Vec<SurfaceRun>),
    ) -> Self {
        let mut runs = Vec::new();
        let ends = (0..side * side)
            .map(|index| {
                cell(index % side, index / side, &mut runs);
                runs.len() as u16
            })
            .collect();
        Self { side, runs, ends }
    }

    /// The runs at `x`, `z`, from the highest down.
    #[must_use]
    pub fn cell(&self, x: usize, z: usize) -> &[SurfaceRun] {
        let index = z * self.side + x;
        let start = index.checked_sub(1).map_or(0, |above| self.ends[above]);
        &self.runs[usize::from(start)..usize::from(self.ends[index])]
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

    /// The column's runs, looking through water to its floor.
    #[must_use]
    pub fn column(&mut self, summary: &ColumnSummary) -> SurfaceColumn {
        let stopped_short = stopped_short(summary);
        let is_rooted = |spans: &[ColumnSpan]| spans.last().is_some_and(&stopped_short);
        // One depth for all ground cut short, so no step shows where scans ended apart.
        let root = summary
            .cells()
            .filter(|spans| is_rooted(spans))
            .filter_map(|spans| Some(spans.last()?.min_y))
            .min();
        let mut cells = summary.cells();
        SurfaceColumn::with_cells(COLUMN_SIDE, |_, _, runs| {
            let mut spans = cells.next().expect("a summary has every cell");
            let root = root.filter(|_| is_rooted(spans));
            while let Some((run, below)) = split_run(spans) {
                spans = below;
                runs.extend(Surface::of(run).map(|surface| {
                    let root = root.filter(|_| below.is_empty());
                    let deepest = run.last().unwrap_or(surface.top);
                    SurfaceRun {
                        height: surface.top.max_y.saturating_add(1),
                        bottom: root.unwrap_or(deepest.min_y),
                        rooted: root.is_some(),
                        rgb: self.rgb(&surface),
                        light: surface.top.light,
                        water_depth: surface.water_depth,
                    }
                }));
            }
        })
    }

    /// The colour seen from above, in sRGB.
    fn rgb(&mut self, surface: &Surface<'_>) -> [u8; 3] {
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
        rgb.map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8)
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

/// The highest spans without air between them, and those below; `None` once none are left.
fn split_run(spans: &[ColumnSpan]) -> Option<(&[ColumnSpan], &[ColumnSpan])> {
    let run = spans
        .chunk_by(|above, below| i32::from(below.max_y) + 1 == i32::from(above.min_y))
        .next()?;
    Some((run, &spans[run.len()..]))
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
                                .rgb(&x)
                                .into_iter()
                                .zip(resolver.rgb(&y))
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
