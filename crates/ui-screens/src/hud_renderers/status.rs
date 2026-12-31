//! The heart and hunger rows' captured state, expanded into cells only when painted.

use super::Cell;
use super::status_motion::{heart_lift, hearts_move, hunger_shake_offset, hunger_shakes};

/// Hearts per row.
pub const HEART_COLUMNS: u32 = 10;
/// GUI px between stacked heart rows.
pub const HEART_ROW_PITCH: f32 = 10.0;
/// GUI px between icons stacked in one vertical column.
pub const COLUMN_PITCH: f32 = 8.0;
/// GUI px a vertical column's first (bottom) icon rises from the control origin.
pub const COLUMN_FIRST_RISE: f32 = 9.0;

/// Compact heart state; cells are generated only for rows a renderer can see.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeartPaint {
    /// Health in half hearts.
    pub current: u32,
    /// Health before the flashing damage, in half hearts.
    pub previous: u32,
    /// Absorption in half hearts.
    pub absorption: u32,
    /// Heart containers health fills.
    pub health_hearts: u32,
    /// Containers drawn for health and absorption.
    pub total: u32,
    /// The game tick motion reads; it draws nothing unless the hearts move ([`Self::moves`]).
    pub tick: u64,
    pub regenerating: bool,
    /// Background, full, half, absorption full and half, flash full and half.
    pub sprites: [Option<Cell>; 7],
}

impl HeartPaint {
    /// Texture candidates are independent of the number of heart rows.
    pub fn textures(&self) -> impl Iterator<Item = &str> {
        self.sprites
            .iter()
            .flatten()
            .flat_map(|cell| cell.preferred.into_iter().chain([cell.texture]))
    }

    /// Whether the hearts move with the tick: at low health or while regenerating.
    pub fn moves(&self) -> bool {
        hearts_move(self.current + self.absorption, self.regenerating)
    }

    /// Whether `other` paints the same rows: the tick matters only while the hearts move.
    pub fn paints_as(&self, other: &Self) -> bool {
        let Self {
            current,
            previous,
            absorption,
            health_hearts,
            total,
            tick,
            regenerating,
            sprites,
        } = self;
        *current == other.current
            && *previous == other.previous
            && *absorption == other.absorption
            && *health_hearts == other.health_hearts
            && *total == other.total
            && *regenerating == other.regenerating
            && *sprites == other.sprites
            && (*tick == other.tick || !self.moves())
    }

    /// Enumerates cells lazily, preserving background-before-foreground order.
    #[cfg(any(test, feature = "test-support"))]
    pub fn iter(&self) -> impl Iterator<Item = Cell> + '_ {
        self.cells(0..self.total)
    }

    /// Counts drawn containers and filled hearts without materializing them.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(
        clippy::len_without_is_empty,
        reason = "counts drawn cells for assertions; a heart row is never empty"
    )]
    pub fn len(&self) -> usize {
        (self.total
            + self.current.div_ceil(2).min(self.health_hearts)
            + self.previous.div_ceil(2).min(self.health_hearts)
            + self.absorption.div_ceil(2)) as usize
    }

    /// Visits only rows intersecting the viewport, including animated lift.
    pub fn visible_cells(
        &self,
        origin: [f32; 2],
        px: f32,
        bounds: [f32; 4],
    ) -> impl Iterator<Item = Cell> + '_ {
        let indices = if px.is_finite() && px > 0.0 {
            let pitch = HEART_ROW_PITCH * px;
            // Include the preceding row for shake and regeneration lift.
            let first =
                (((origin[1] - bounds[3]) / pitch).floor().max(0.0) as u32).saturating_sub(1);
            let height = self.sprites[0].as_ref().map_or(0.0, |cell| cell.size[1]);
            let end = ((origin[1] + height * px - bounds[1]) / pitch)
                .ceil()
                .max(0.0) as u32;
            first.saturating_mul(HEART_COLUMNS)..end.saturating_mul(HEART_COLUMNS).min(self.total)
        } else {
            0..0
        };
        self.cells(indices)
    }

    /// Rows intersecting the viewport for a vertical column growing upward from `origin`.
    ///
    /// The column's origin is its bottom edge; container `index` occupies
    /// `[-COLUMN_FIRST_RISE - index * COLUMN_PITCH, ...]` in GUI px from it, plus lift.
    pub fn visible_cells_vertical(
        &self,
        origin: [f32; 2],
        px: f32,
        bounds: [f32; 4],
    ) -> impl Iterator<Item = Cell> + '_ {
        let indices = if px.is_finite() && px > 0.0 && self.total > 0 {
            let pitch = COLUMN_PITCH * px;
            let height = self.sprites[0].as_ref().map_or(9.0, |cell| cell.size[1]) * px;
            // One spare container below accounts for animated lift shifting cells upward.
            let first = (((origin[1] - height - bounds[3]) / pitch).floor().max(0.0) as u32)
                .saturating_sub(1);
            let end = ((origin[1] - bounds[1]) / pitch).ceil().max(0.0) as u32;
            first..end.min(self.total)
        } else {
            0..0
        };
        self.cells_vertical(indices)
    }

    /// Enumerates vertical-column cells for tests, preserving layer order.
    #[cfg(any(test, feature = "test-support"))]
    pub fn iter_vertical(&self) -> impl Iterator<Item = Cell> + '_ {
        self.cells_vertical(0..self.total)
    }

    /// Produces background, previous-health flash and current fill for each selected container.
    fn cells(&self, indices: std::ops::Range<u32>) -> impl Iterator<Item = Cell> + '_ {
        self.cells_oriented(indices, false)
    }

    /// The same containers stacked bottom-to-top in a single vertical column.
    fn cells_vertical(&self, indices: std::ops::Range<u32>) -> impl Iterator<Item = Cell> + '_ {
        self.cells_oriented(indices, true)
    }

    fn cells_oriented(
        &self,
        indices: std::ops::Range<u32>,
        vertical: bool,
    ) -> impl Iterator<Item = Cell> + '_ {
        indices.flat_map(move |index| {
            let lift = heart_lift(
                index,
                self.health_hearts,
                self.current + self.absorption,
                self.regenerating,
                self.tick,
            );
            let at = if vertical {
                [0.0, -COLUMN_FIRST_RISE - index as f32 * COLUMN_PITCH - lift]
            } else {
                [
                    (index % HEART_COLUMNS) as f32 * 8.0,
                    -((index / HEART_COLUMNS) as f32) * HEART_ROW_PITCH - lift,
                ]
            };
            let (points, full, half) = if index < self.health_hearts {
                (self.current.saturating_sub(index * 2), 1, 2)
            } else {
                (
                    self.absorption
                        .saturating_sub((index - self.health_hearts) * 2),
                    3,
                    4,
                )
            };
            let foreground = match points {
                0 => None,
                1 => self.sprites[half].as_ref(),
                _ => self.sprites[full].as_ref(),
            };
            let previous = if index < self.health_hearts {
                match self.previous.saturating_sub(index * 2) {
                    0 => None,
                    1 => self.sprites[6].as_ref(),
                    _ => self.sprites[5].as_ref(),
                }
            } else {
                None
            };
            [self.sprites[0].as_ref(), previous, foreground]
                .into_iter()
                .flatten()
                .map(move |sprite| {
                    let mut cell = sprite.clone();
                    cell.at = at;
                    cell
                })
        })
    }
}

/// Hunger artwork is shared across controls; each renderer supplies its own update count.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HungerPaint {
    /// Food in half shanks.
    pub current: u32,
    pub saturation_empty: bool,
    /// Background, full and half art; none hides the row.
    pub sprites: Option<[Cell; 3]>,
}

impl HungerPaint {
    /// Texture candidates do not depend on a control's animation phase.
    pub fn textures(&self) -> impl Iterator<Item = &str> {
        self.sprites
            .iter()
            .flatten()
            .flat_map(|cell| cell.preferred.into_iter().chain([cell.texture]))
    }

    /// Whether the row draws alike at both update counts: only a shaking update moves it.
    pub fn draws_alike(&self, drawn: u64, next: u64) -> bool {
        let shakes = |updates| hunger_shakes(self.saturation_empty, self.current, updates);
        drawn == next || !(shakes(drawn) || shakes(next))
    }

    /// Generate both layers at the same icon offset without allocating a row.
    pub fn cells(&self, updates: u64) -> impl Iterator<Item = Cell> + '_ {
        self.cells_oriented(updates, false)
    }

    /// The same shanks stacked bottom-to-top; the shake moves sideways instead of up.
    pub fn cells_vertical(&self, updates: u64) -> impl Iterator<Item = Cell> + '_ {
        self.cells_oriented(updates, true)
    }

    fn cells_oriented(&self, updates: u64, vertical: bool) -> impl Iterator<Item = Cell> + '_ {
        let shaking = hunger_shakes(self.saturation_empty, self.current, updates);
        (0..10u32).flat_map(move |index| {
            let Some([background, full, half]) = &self.sprites else {
                return [None, None].into_iter().flatten();
            };
            let shake = if shaking {
                hunger_shake_offset(index, updates)
            } else {
                0.0
            };
            let at = if vertical {
                [shake, -COLUMN_FIRST_RISE - index as f32 * COLUMN_PITCH]
            } else {
                [-8.0 - index as f32 * 8.0, shake]
            };
            let foreground = match self.current.saturating_sub(index * 2) {
                0 => None,
                1 => Some(half),
                _ => Some(full),
            };
            [Some(background), foreground]
                .map(|cell| {
                    cell.map(|sprite| Cell {
                        at,
                        ..sprite.clone()
                    })
                })
                .into_iter()
                .flatten()
        })
    }

    /// Whether survival or mount visibility removed this row.
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(&self) -> bool {
        self.sprites.is_none()
    }
}

#[cfg(test)]
mod vertical_tests {
    use super::*;

    fn paint(current: u32, total: u32) -> HeartPaint {
        HeartPaint {
            current,
            health_hearts: total,
            total,
            sprites: [
                Some(Cell::icon([0.0; 2], "bg")),
                Some(Cell::icon([0.0; 2], "full")),
                None,
                None,
                None,
                None,
                None,
            ],
            ..Default::default()
        }
    }

    /// A vertical column stacks container zero at the bottom and rises by the icon pitch.
    #[test]
    fn vertical_hearts_stack_bottom_to_top() {
        let cells: Vec<_> = paint(20, 10).iter_vertical().collect();
        // Background only where empty plus fills: full hearts draw background and fill.
        assert_eq!(cells[0].at, [0.0, -COLUMN_FIRST_RISE]);
        assert_eq!(cells[2].at, [0.0, -COLUMN_FIRST_RISE - COLUMN_PITCH]);
        assert!(cells.iter().all(|cell| cell.at[0] == 0.0));
    }

    /// Offscreen containers above the viewport are culled, visible ones are kept.
    #[test]
    fn vertical_hearts_cull_outside_the_viewport() {
        let hearts = paint(120, 60);
        let visible: Vec<_> = hearts
            .visible_cells_vertical([450.0, 270.0], 1.0, [0.0, 0.0, 480.0, 270.0])
            .collect();
        assert!(!visible.is_empty());
        assert!(visible.iter().all(|cell| {
            let top = 270.0 + cell.at[1];
            top < 270.0 && top + 9.0 > 0.0
        }));
        assert!(visible.len() < hearts.iter_vertical().count());
    }

    /// Hunger stacks upward and its shake moves sideways, never along the column.
    #[test]
    fn vertical_hunger_stacks_and_shakes_sideways() {
        let hunger = HungerPaint {
            current: 20,
            saturation_empty: true,
            sprites: Some(["bg", "full", "half"].map(|texture| Cell::icon([0.0; 2], texture))),
        };
        let cells: Vec<_> = hunger.cells_vertical(0).collect();
        assert_eq!(cells[0].at[1], -COLUMN_FIRST_RISE);
        assert_eq!(cells[2].at[1], -COLUMN_FIRST_RISE - COLUMN_PITCH);
        assert!(
            cells
                .iter()
                .all(|cell| cell.at[0] == -1.0 || cell.at[0] == 0.0)
        );
        assert!(cells.iter().all(|cell| cell.at[1] <= -COLUMN_FIRST_RISE));
    }
}
