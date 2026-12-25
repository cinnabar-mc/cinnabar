//! Reduces a column's runs to the wider cells of a coarse tile.

use std::{borrow::Cow, cmp::Reverse};

use crate::{
    COLUMN_SIDE, SpanLight, SurfaceColumn, SurfaceRun,
    config::{LEVEL_COUNT, LEVEL_RUNS, SOLID_SHARE},
    surface::{CellRuns, Layer},
};

const _: () = assert!(
    1 << (LEVEL_COUNT - 1) <= COLUMN_SIDE,
    "every cell lies within one column, so it is known or unknown as a whole"
);

impl SurfaceColumn {
    /// The column at a tile level, whose cells are `2^level` blocks wide. Blocks are filled
    /// where enough of a cell is, so bridges and islands stay clear of the ground and thin
    /// pillars drop out; gaps lower than a cell is wide close, leaving mostly a heightmap at
    /// the coarsest levels. At each height the layer filling more of the cell wins, so a mostly
    /// wet shore keeps its water over the bed.
    pub(crate) fn reduced(&self, level: u8) -> Cow<'_, Self> {
        if level == 0 {
            return Cow::Borrowed(self);
        }
        let width = 1_usize << level;
        let side = COLUMN_SIDE >> level;
        let limit = LEVEL_RUNS[usize::from(level)];
        let mut members = Vec::with_capacity(width * width);
        let mut scratch = Scratch::default();
        Cow::Owned(Self::with_cells(side, |x, z, solid, translucent| {
            members.clear();
            for z in z * width..(z + 1) * width {
                members.extend((x * width..(x + 1) * width).map(|x| self.runs(x, z)));
            }
            scratch.find_bodies(&members, level);
            let first = [solid.len(), translucent.len()];
            for body in &scratch.bodies {
                let run = combined(&members, body);
                match body.layer {
                    Layer::Solid => solid.push(run),
                    Layer::Translucent => translucent.push(run),
                }
            }
            for (runs, first) in [solid, translucent].into_iter().zip(first) {
                // As in storage, the highest runs and the deepest matter most.
                if runs.len() - first > limit {
                    runs.drain(first + limit - 1..runs.len() - 1);
                }
            }
        }))
    }
}

/// A range of heights one layer fills in a coarse cell.
#[derive(Clone, Copy)]
struct Body {
    layer: Layer,
    top: i16,
    bottom: i16,
    /// Most members filled at any one height of it.
    cover: i32,
}

/// Buffers reused by every cell of a column.
#[derive(Default)]
struct Scratch {
    /// Heights where runs of a layer start and end going down, as `(height, layer, change in
    /// cover)`.
    edges: Vec<(i16, usize, i32)>,
    /// From the highest down, without overlap.
    bodies: Vec<Body>,
}

impl Scratch {
    fn find_bodies(&mut self, members: &[CellRuns<'_>], level: u8) {
        let Self { edges, bodies } = self;
        edges.clear();
        bodies.clear();
        for layer in [Layer::Solid, Layer::Translucent] {
            for run in members.iter().flat_map(|member| member.of(layer)) {
                edges.push((run.height, layer as usize, 1));
                edges.push((run.bottom, layer as usize, -1));
            }
        }
        edges.sort_unstable_by_key(|&(y, ..)| Reverse(y));
        let needed = members.len().div_ceil(SOLID_SHARE) as i32;
        let gap = 1 << level;
        let mut cover = [0; 2];
        let mut open: Option<Body> = None;
        for edge in edges.chunk_by(|a, b| a.0 == b.0) {
            let y = edge[0].0;
            for &(_, layer, change) in edge {
                cover[layer] += change;
            }
            let [solid, translucent] = cover;
            let filled = if solid.max(translucent) < needed {
                None
            } else if translucent > solid {
                Some((Layer::Translucent, translucent))
            } else {
                Some((Layer::Solid, solid))
            };
            if let (Some(body), Some((layer, cover))) = (&mut open, filled)
                && body.layer == layer
            {
                body.cover = body.cover.max(cover);
                continue;
            }
            if let Some(body) = open.take() {
                push(bodies, Body { bottom: y, ..body }, gap);
            }
            open = filled.map(|(layer, cover)| Body {
                layer,
                top: y,
                bottom: y,
                cover,
            });
        }
        // Shores and rocks filling less than half the cell would otherwise lift the sea to their
        // own height.
        for below in (1..bodies.len()).rev() {
            let [shore, water] = [bodies[below - 1], bodies[below]];
            if (shore.layer, water.layer) == (Layer::Solid, Layer::Translucent)
                && shore.bottom == water.top
                && shore.cover * 2 < members.len() as i32
            {
                bodies.remove(below - 1);
            }
        }
    }
}

/// Adds the next lower body, closing a gap of under `gap` blocks to the one above unless the
/// other layer is in it.
fn push(bodies: &mut Vec<Body>, body: Body, gap: i32) {
    match bodies.last_mut() {
        Some(above)
            if above.layer == body.layer && i32::from(above.bottom) - i32::from(body.top) < gap =>
        {
            above.bottom = body.bottom;
            above.cover = above.cover.max(body.cover);
        }
        _ => bodies.push(body),
    }
}

/// One run standing for whatever each member shows of a body: its mean colour, opacity and sky
/// light, block light leaning toward the brightest so lamps stay visible, and for water its
/// mean level. No floor is known below a rooted run, so nothing may show through it.
fn combined(members: &[CellRuns<'_>], body: &Body) -> SurfaceRun {
    let &Body {
        layer, top, bottom, ..
    } = body;
    let mut count = 0_u32;
    let mut rgb = [0_u32; 3];
    let (mut sky, mut block, mut brightest) = (0_u32, 0_u32, 0_u32);
    let (mut opacity, mut heights) = (0_u32, 0_i64);
    let mut rooted = false;
    for run in members.iter().filter_map(|member| {
        member
            .of(layer)
            .iter()
            .find(|run| run.bottom < top && run.height > bottom)
    }) {
        count += 1;
        for (sum, channel) in rgb.iter_mut().zip(run.rgb) {
            *sum += u32::from(channel);
        }
        sky += u32::from(run.light.sky());
        block += u32::from(run.light.block());
        brightest = brightest.max(u32::from(run.light.block()));
        opacity += u32::from(run.opacity);
        heights += i64::from(run.height);
        rooted |= run.rooted && run.bottom >= bottom;
    }
    let count = count.max(1);
    let mean = |sum: u32| (sum + count / 2) / count;
    SurfaceRun {
        height: match layer {
            Layer::Solid => top,
            Layer::Translucent => {
                let level = (heights as f32 / count as f32).round() as i16;
                level.clamp(bottom + 1, top)
            }
        },
        bottom,
        rooted,
        rgb: rgb.map(|sum| (sum / count) as u8),
        light: SpanLight::new(mean(sky) as u8, (mean(block) + brightest).div_ceil(2) as u8),
        opacity: if rooted { u8::MAX } else { mean(opacity) as u8 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_COLUMN_SPANS;

    const SKY: SpanLight = SpanLight::new(15, 0);

    fn run(height: i16, bottom: i16) -> SurfaceRun {
        SurfaceRun {
            height,
            bottom,
            light: SKY,
            ..SurfaceRun::default()
        }
    }

    /// `[top, bottom]` of every run of a reduced cell.
    fn ranges(column: &SurfaceColumn, level: u8, x: usize, z: usize) -> Vec<[i16; 2]> {
        column
            .reduced(level)
            .cell(x, z)
            .iter()
            .map(|run| [run.height, run.bottom])
            .collect()
    }

    /// A bridge clears its valley at every level where the drop is taller than a cell is wide.
    #[test]
    fn bridges_and_islands_stay_clear_of_the_ground() {
        let column = SurfaceColumn::from_fn(|_, z| {
            if z < 4 {
                vec![run(90, 87), run(40, 0)]
            } else {
                vec![run(40, 0)]
            }
        });
        for level in 1..LEVEL_COUNT {
            assert_eq!(ranges(&column, level, 0, 0), [[90, 87], [40, 0]], "{level}");
        }
        assert_eq!(ranges(&column, 2, 0, 1), [[40, 0]]);
        let island = SurfaceColumn::from_fn(|_, _| [run(120, 110)]);
        assert_eq!(ranges(&island, 4, 0, 0), [[120, 110]]);
    }

    /// A trunk is too thin to fill the air under its canopy, which closes only at levels whose
    /// cells are wider than it is high.
    #[test]
    fn canopies_float_until_their_gap_is_small_for_the_level() {
        let column = SurfaceColumn::from_fn(|x, z| match (x, z) {
            (5, 5) => vec![run(71, 0)],
            _ => vec![run(71, 68), run(64, 0)],
        });
        assert_eq!(ranges(&column, 2, 1, 1), [[71, 68], [64, 0]]);
        assert_eq!(ranges(&column, 3, 0, 0), [[71, 0]]);
    }

    /// Cliffs and valleys keep their heights, and slopes lean toward their upper quarter.
    #[test]
    fn cliffs_and_slopes_keep_their_heights() {
        let cliff = SurfaceColumn::from_fn(|x, _| [run(if x < 8 { 100 } else { 60 }, 0)]);
        assert_eq!(ranges(&cliff, 3, 0, 0), [[100, 0]]);
        assert_eq!(ranges(&cliff, 3, 1, 0), [[60, 0]]);
        let slope = SurfaceColumn::from_fn(|x, _| [run(61 + x as i16, 0)]);
        assert_eq!(ranges(&slope, 4, 0, 0), [[73, 0]]);
    }

    /// However many layers a cell has, each level keeps few, the top and the deepest included.
    #[test]
    fn layers_are_bounded_at_every_level() {
        let layers = SurfaceColumn::from_fn(|_, _| {
            std::array::from_fn::<_, MAX_COLUMN_SPANS, _>(|layer| {
                let top = 300 - 40 * layer as i16;
                run(top, top - 4)
            })
        });
        for level in 0..LEVEL_COUNT {
            let kept = ranges(&layers, level, 0, 0);
            assert_eq!(kept.len(), LEVEL_RUNS[usize::from(level)]);
            assert_eq!(kept[0], [300, 296]);
            assert_eq!(*kept.last().unwrap(), [20, 16]);
        }
    }

    /// Runs whose bottom was never found stay rooted, and floating ones do not become so.
    #[test]
    fn only_the_ground_stays_rooted() {
        let column = SurfaceColumn::from_fn(|_, _| {
            let ground = SurfaceRun {
                rooted: true,
                ..run(60, 16)
            };
            [run(120, 100), ground]
        });
        let reduced = column.reduced(3);
        let rooted: Vec<bool> = reduced.cell(1, 1).iter().map(|run| run.rooted).collect();
        assert_eq!(rooted, [false, true]);
    }

    /// Even light is unchanged; a lone lamp still shows in a wide cell.
    #[test]
    fn light_is_averaged_and_lamps_stay_visible() {
        let even = SpanLight::new(9, 4);
        let lit = |lamp: SpanLight| {
            SurfaceColumn::from_fn(|x, z| {
                [SurfaceRun {
                    light: if (x, z) == (0, 0) { lamp } else { even },
                    ..run(64, 0)
                }]
            })
        };
        assert_eq!(lit(even).reduced(4).cell(0, 0)[0].light, even);
        let lamp = lit(SpanLight::new(9, 14)).reduced(4).cell(0, 0)[0].light;
        assert_eq!(lamp, SpanLight::new(9, 9));
    }
}
