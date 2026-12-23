//! Reduces a column's runs to the wider cells of a coarse tile.

use std::borrow::Cow;

use crate::{
    COLUMN_SIDE, SpanLight, SurfaceColumn, SurfaceRun,
    config::{LEVEL_COUNT, LEVEL_RUNS, SOLID_SHARE},
};

const _: () = assert!(
    1 << (LEVEL_COUNT - 1) <= COLUMN_SIDE,
    "every cell lies within one column, so it is known or unknown as a whole"
);

impl SurfaceColumn {
    /// The column at a tile level, whose cells are `2^level` blocks wide. Blocks are solid
    /// where enough of a cell is, so bridges and islands stay clear of the ground and thin
    /// pillars drop out; gaps lower than a cell is wide close, leaving mostly a heightmap at
    /// the coarsest levels.
    pub(crate) fn reduced(&self, level: u8) -> Cow<'_, Self> {
        if level == 0 {
            return Cow::Borrowed(self);
        }
        let width = 1_usize << level;
        let side = COLUMN_SIDE >> level;
        let mut members = Vec::with_capacity(width * width);
        let mut scratch = Scratch::default();
        Cow::Owned(Self::with_cells(side, |x, z, runs| {
            members.clear();
            for z in z * width..(z + 1) * width {
                members.extend((x * width..(x + 1) * width).map(|x| self.cell(x, z)));
            }
            scratch.find_solid(&members, level);
            runs.extend(
                scratch
                    .solid
                    .iter()
                    .map(|&[top, bottom]| combined(&members, top, bottom)),
            );
        }))
    }
}

/// Buffers reused by every cell of a column.
#[derive(Default)]
struct Scratch {
    /// Heights where runs start and end going down, as `(height, change in cover)`.
    edges: Vec<(i16, i32)>,
    /// Solid `[top, bottom]` ranges from the highest down.
    solid: Vec<[i16; 2]>,
}

impl Scratch {
    fn find_solid(&mut self, members: &[&[SurfaceRun]], level: u8) {
        let Self { edges, solid } = self;
        edges.clear();
        solid.clear();
        for run in members.iter().copied().flatten() {
            edges.push((run.height, 1));
            edges.push((run.bottom, -1));
        }
        edges.sort_unstable_by_key(|&edge| std::cmp::Reverse(edge));
        let needed = members.len().div_ceil(SOLID_SHARE) as i32;
        let gap = 1 << level;
        let mut cover = 0;
        let mut top = None;
        for edge in edges.chunk_by(|a, b| a.0 == b.0) {
            let y = edge[0].0;
            cover += edge.iter().map(|(_, change)| change).sum::<i32>();
            match top {
                None if cover >= needed => top = Some(y),
                Some(start) if cover < needed => {
                    match solid.last_mut() {
                        Some(above) if i32::from(above[1]) - i32::from(start) < gap => above[1] = y,
                        _ => solid.push([start, y]),
                    }
                    top = None;
                }
                _ => {}
            }
        }
        // As in storage, the highest runs and the deepest matter most.
        let limit = LEVEL_RUNS[usize::from(level)];
        if solid.len() > limit {
            solid.drain(limit - 1..solid.len() - 1);
        }
    }
}

/// One run standing for whatever each member shows between `top` and `bottom`: its mean colour
/// and sky light, block light leaning toward the brightest so lamps stay visible, and the
/// water's own surface where most of it is water.
fn combined(members: &[&[SurfaceRun]], top: i16, bottom: i16) -> SurfaceRun {
    let mut count = 0_u32;
    let mut rgb = [0_u32; 3];
    let (mut sky, mut block, mut brightest) = (0_u32, 0_u32, 0_u32);
    let (mut water, mut depth, mut water_height) = (0_u32, 0_u32, 0_i64);
    let mut rooted = false;
    for run in members.iter().filter_map(|runs| {
        runs.iter()
            .find(|run| run.bottom < top && run.height > bottom)
    }) {
        count += 1;
        for (sum, channel) in rgb.iter_mut().zip(run.rgb) {
            *sum += u32::from(channel);
        }
        sky += u32::from(run.light.sky());
        block += u32::from(run.light.block());
        brightest = brightest.max(u32::from(run.light.block()));
        if run.water_depth > 0 {
            water += 1;
            depth += u32::from(run.water_depth);
            water_height += i64::from(run.height);
        }
        rooted |= run.rooted && run.bottom >= bottom;
    }
    let wet = water * 2 > count;
    let mean = |sum: u32| (sum + count / 2) / count.max(1);
    SurfaceRun {
        height: if wet {
            // Shores would otherwise lift the sea to the land's height.
            let level = (water_height as f32 / water as f32).round() as i16;
            level.clamp(bottom + 1, top)
        } else {
            top
        },
        bottom,
        rooted,
        rgb: rgb.map(|sum| (sum / count.max(1)) as u8),
        light: SpanLight::new(mean(sky) as u8, (mean(block) + brightest).div_ceil(2) as u8),
        water_depth: if wet { (depth / water).max(1) as u8 } else { 0 },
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
