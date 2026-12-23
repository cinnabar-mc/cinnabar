//! What shows of a column in the active pack's colours.

use std::{collections::HashMap, sync::Arc};

use assets::ResolvedBiomeTints;

use crate::{
    COLUMN_CELLS, COLUMN_SIDE, ColumnSpan, ColumnSummary, MAX_COLUMN_SPANS, MaterialId, SpanKind,
    SpanLight, SurfaceColours, TerrainForm,
    config::{
        MAX_WATER_SCAN_DEPTH, UNKNOWN_SURFACE_RGB, WATER_DEPTH_TRANSMITTANCE, WATER_SURFACE_OPACITY,
    },
    extract::stopped_short,
};

/// Blocks of one layer stacked without a gap, seen as one body with the look of its top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceRun {
    /// Y of the top face.
    pub height: i16,
    /// Y of the underside, or for a `rooted` body the depth it is known to reach.
    pub bottom: i16,
    /// The body goes on below `bottom`, too deep to have been stored.
    pub rooted: bool,
    /// sRGB colour as seen from above.
    pub rgb: [u8; 3],
    /// Light in the cell above the top.
    pub light: SpanLight,
    /// Share of what lies behind that is hidden, of 255. Solid runs hide all of it.
    pub opacity: u8,
}

impl Default for SurfaceRun {
    /// An opaque, unlit run of no height.
    fn default() -> Self {
        Self {
            height: 0,
            bottom: 0,
            rooted: false,
            rgb: [0; 3],
            light: SpanLight::default(),
            opacity: u8::MAX,
        }
    }
}

/// Which pass draws a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layer {
    Solid,
    Translucent,
}

impl Layer {
    const fn of(kind: SpanKind) -> Self {
        match kind {
            SpanKind::Solid => Self::Solid,
            SpanKind::Water | SpanKind::Translucent => Self::Translucent,
        }
    }
}

/// One cell's runs, those of each layer from the highest down with air or the other layer
/// between them.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CellRuns<'a> {
    pub(crate) solid: &'a [SurfaceRun],
    pub(crate) translucent: &'a [SurfaceRun],
}

impl<'a> CellRuns<'a> {
    pub(crate) const fn of(self, layer: Layer) -> &'a [SurfaceRun] {
        match layer {
            Layer::Solid => self.solid,
            Layer::Translucent => self.translucent,
        }
    }

    /// The runs of both layers from the highest down.
    pub(crate) fn all(self) -> impl Iterator<Item = &'a SurfaceRun> + Clone {
        let Self {
            mut solid,
            mut translucent,
        } = self;
        std::iter::from_fn(move || {
            let next = match (solid.first(), translucent.first()) {
                (Some(ground), Some(clear)) if clear.height > ground.height => &mut translucent,
                (Some(_), _) => &mut solid,
                (None, _) => &mut translucent,
            };
            let runs: &'a [SurfaceRun] = *next;
            let (first, rest) = runs.split_first()?;
            *next = rest;
            Some(first)
        })
    }
}

/// One layer's runs in every cell of a column.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LayerRuns {
    runs: Vec<SurfaceRun>,
    /// Where each cell's runs end in `runs`; empty when no cell has any.
    ends: Vec<u16>,
}

impl LayerRuns {
    fn cell(&self, index: usize) -> &[SurfaceRun] {
        let Some(&end) = self.ends.get(index) else {
            return &[];
        };
        let start = index.checked_sub(1).map_or(0, |above| self.ends[above]);
        &self.runs[usize::from(start)..usize::from(end)]
    }
}

/// The runs of every cell of a square column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceColumn {
    side: usize,
    solid: LayerRuns,
    translucent: LayerRuns,
}

const _: () = assert!(COLUMN_CELLS * MAX_COLUMN_SPANS <= u16::MAX as usize);

impl Default for SurfaceColumn {
    /// A column of air.
    fn default() -> Self {
        Self::with_cells(COLUMN_SIDE, |_, _, _, _| {})
    }
}

impl SurfaceColumn {
    /// Builds a full-detail column of solid ground from each cell's runs, for fixtures.
    #[must_use]
    pub fn from_fn<R: AsRef<[SurfaceRun]>>(mut cell: impl FnMut(usize, usize) -> R) -> Self {
        Self::with_cells(COLUMN_SIDE, |x, z, solid, _| {
            solid.extend_from_slice(cell(x, z).as_ref());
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

    /// Fills `side`² cells in order; `cell` appends the solid and the translucent runs at its
    /// `x` and `z`.
    pub(crate) fn with_cells(
        side: usize,
        mut cell: impl FnMut(usize, usize, &mut Vec<SurfaceRun>, &mut Vec<SurfaceRun>),
    ) -> Self {
        let mut solid = LayerRuns::default();
        let mut translucent = LayerRuns::default();
        for index in 0..side * side {
            cell(
                index % side,
                index / side,
                &mut solid.runs,
                &mut translucent.runs,
            );
            for layer in [&mut solid, &mut translucent] {
                layer.ends.push(layer.runs.len() as u16);
            }
        }
        if translucent.runs.is_empty() {
            translucent = LayerRuns::default();
        }
        Self {
            side,
            solid,
            translucent,
        }
    }

    /// The solid runs at `x`, `z`, from the highest down.
    #[must_use]
    pub fn cell(&self, x: usize, z: usize) -> &[SurfaceRun] {
        self.solid.cell(z * self.side + x)
    }

    /// The runs of water, ice and glass at `x`, `z`, from the highest down.
    #[must_use]
    pub fn translucent(&self, x: usize, z: usize) -> &[SurfaceRun] {
        self.translucent.cell(z * self.side + x)
    }

    pub(crate) fn runs(&self, x: usize, z: usize) -> CellRuns<'_> {
        CellRuns {
            solid: self.cell(x, z),
            translucent: self.translucent(x, z),
        }
    }

    pub(crate) fn has_translucent(&self) -> bool {
        !self.translucent.runs.is_empty()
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

    /// A material's top in a biome; `None` for one the pack does not know.
    fn look(&self, material: MaterialId, biome: u16) -> Option<Look> {
        match &self.0 {
            Source::Pack { colours, tints } => {
                let record = tints.dense_index(u32::from(biome)) as usize;
                Some(Look {
                    rgb: colours.surface(material, tints.records.get(record))?,
                    opacity: colours.opacity(material)?,
                })
            }
            Source::Fixed(colours) => Some(Look {
                rgb: colours.get(&material)?.map(unit),
                opacity: 1.0,
            }),
        }
    }
}

/// How a material's top looks: sRGB and texture opacity, both in 0..=1.
#[derive(Clone, Copy)]
struct Look {
    rgb: [f32; 3],
    opacity: f32,
}

/// Resolves columns through one palette, looking each material and biome up once.
pub struct SurfaceResolver<'a> {
    palette: &'a SurfacePalette,
    form: TerrainForm,
    known: HashMap<(MaterialId, u16), Option<Look>>,
}

impl<'a> SurfaceResolver<'a> {
    #[must_use]
    pub fn new(palette: &'a SurfacePalette) -> Self {
        Self {
            palette,
            form: TerrainForm::default(),
            known: HashMap::new(),
        }
    }

    /// Reads columns as terrain of `form`, which must be the one they were summarised as.
    #[must_use]
    pub const fn with_form(mut self, form: TerrainForm) -> Self {
        self.form = form;
        self
    }

    /// The column's solid runs, and its bodies of water, ice and glass.
    #[must_use]
    pub fn column(&mut self, summary: &ColumnSummary) -> SurfaceColumn {
        let stopped_short = stopped_short(summary, self.form);
        let is_rooted = |spans: &[ColumnSpan]| spans.last().is_some_and(&stopped_short);
        // One depth for all ground cut short, so no step shows where scans ended apart.
        let root = summary
            .cells()
            .filter(|spans| is_rooted(spans))
            .filter_map(|spans| Some(spans.last()?.min_y))
            .min();
        let mut cells = summary.cells();
        SurfaceColumn::with_cells(COLUMN_SIDE, |_, _, solid, translucent| {
            let mut spans = cells.next().expect("a summary has every cell");
            let root = root.filter(|_| is_rooted(spans));
            while let Some((body, below)) = split_body(spans) {
                spans = below;
                let ([top, ..], [.., deepest]) = (body, body) else {
                    break;
                };
                let root = root.filter(|_| below.is_empty());
                let mut run = SurfaceRun {
                    height: top.max_y.saturating_add(1),
                    bottom: root.unwrap_or(deepest.min_y),
                    rooted: root.is_some(),
                    light: top.light,
                    ..SurfaceRun::default()
                };
                match Layer::of(top.kind) {
                    Layer::Solid => {
                        run.rgb = self.look_or_unknown(top).rgb.map(byte);
                        solid.push(run);
                    }
                    Layer::Translucent => {
                        let look = self.through(body);
                        run.rgb = look.rgb.map(byte);
                        // No floor is known below a rooted body, so nothing may show through.
                        if !run.rooted {
                            run.opacity = byte(look.opacity);
                        }
                        translucent.push(run);
                    }
                }
            }
        })
    }

    /// The look of translucent spans stacked without a gap, seen from above through them all.
    fn through(&mut self, body: &[ColumnSpan]) -> Look {
        let mut rgb = [0.0; 3];
        let mut clear = 1.0;
        for span in body {
            let look = self.look_or_unknown(span);
            let opacity = match span.kind {
                SpanKind::Water => water_opacity(water_depth(span)),
                _ => look.opacity,
            };
            for (sum, channel) in rgb.iter_mut().zip(look.rgb) {
                *sum += channel * opacity * clear;
            }
            clear *= 1.0 - opacity;
        }
        let opacity = 1.0 - clear;
        Look {
            rgb: rgb.map(|sum| sum / opacity.max(f32::EPSILON)),
            opacity,
        }
    }

    /// The colour seen from above in sRGB, with any water blended over its floor.
    fn rgb(&mut self, surface: &Surface<'_>) -> [u8; 3] {
        let top = self.look_or_unknown(surface.top).rgb;
        let rgb = match surface.floor {
            Some(floor) => {
                let floor = self.look_or_unknown(floor).rgb;
                let opacity = water_opacity(surface.water_depth);
                std::array::from_fn(|channel| {
                    top[channel] * opacity + floor[channel] * (1.0 - opacity)
                })
            }
            None => top,
        };
        rgb.map(byte)
    }

    fn look(&mut self, span: &ColumnSpan) -> Option<Look> {
        *self
            .known
            .entry((span.material, span.biome))
            .or_insert_with(|| self.palette.look(span.material, span.biome))
    }

    fn look_or_unknown(&mut self, span: &ColumnSpan) -> Look {
        self.look(span).unwrap_or_else(|| Look {
            rgb: UNKNOWN_SURFACE_RGB.map(unit),
            opacity: 1.0,
        })
    }

    /// True when every colour the cell shows is known to the palette.
    fn knows(&mut self, surface: &Surface<'_>) -> bool {
        self.look(surface.top).is_some()
            && surface.floor.is_none_or(|floor| self.look(floor).is_some())
    }
}

/// The highest spans of one layer without a gap between them, and those below; `None` once none
/// are left.
fn split_body(spans: &[ColumnSpan]) -> Option<(&[ColumnSpan], &[ColumnSpan])> {
    let body = spans
        .chunk_by(|above, below| {
            i32::from(below.max_y) + 1 == i32::from(above.min_y)
                && Layer::of(below.kind) == Layer::of(above.kind)
        })
        .next()?;
    Some((body, &spans[body.len()..]))
}

/// Blocks of water in a span.
fn water_depth(span: &ColumnSpan) -> u8 {
    (i32::from(span.max_y) - i32::from(span.min_y) + 1).min(i32::from(u8::MAX)) as u8
}

/// The spans of a cell that tell it from another world's.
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

    /// True when both show the same blocks in the same biomes, whatever kind they were stored
    /// as. Unknown blocks match nothing, each other included, as they may be different blocks.
    fn same_blocks(&self, other: &Self) -> bool {
        let look = |span: &ColumnSpan| (span.material, span.biome);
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

fn byte(channel: f32) -> u8 {
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn unit(channel: u8) -> f32 {
    f32::from(channel) / 255.0
}
