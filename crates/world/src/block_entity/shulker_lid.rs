//! Client-side motion of a shulker box's lid.
//!
//! A block event opens or closes the lid. Each client tick first stretches the collision box by
//! how far the lid is open, then moves the lid by one step.

use super::{BlockEntityNbt, ShapeActor};

/// Share of the way the lid moves in each tick.
const STEP: f32 = 0.05;
/// Ticks after which every motion has reached its end, with one spare for the rounding of its sum.
const SETTLE_TICKS: u64 = 21;

/// A shulker box's facing and its lid's client motion, as a function of the simulation tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShulkerLid {
    facing: u8,
    opening: bool,
    anchor_tick: u64,
    /// Bits of the share the lid was open once `anchor_tick` had moved it.
    anchor_open: u32,
    /// The same before `anchor_tick` moved it, which every earlier tick counts as.
    before_anchor: u32,
}

impl ShulkerLid {
    /// A shut box that opens toward `facing`: down, up, north, south, west and east.
    pub(super) const fn shut(facing: u8) -> Self {
        Self {
            facing,
            opening: false,
            anchor_tick: 0,
            anchor_open: 0.0_f32.to_bits(),
            before_anchor: 0.0_f32.to_bits(),
        }
    }

    /// This facing with the motion of the box it replaces.
    const fn continuing(self, previous: Self) -> Self {
        Self {
            facing: self.facing,
            ..previous
        }
    }

    /// The motion after an event opens or closes the lid once the client has simulated `tick`,
    /// whose own box keeps its size.
    pub(crate) fn turned(self, opening: bool, tick: u64) -> Self {
        if opening == self.opening {
            return self;
        }
        Self {
            opening,
            ..self.anchored(tick, tick)
        }
    }

    /// The same motion for a simulation clock that restarted from `from` at `tick`. A box that
    /// rests shut starts over, as its last motion ended on the old clock.
    pub(crate) fn rebased(self, from: u64, tick: u64) -> Self {
        if self.rests_shut(from) {
            return Self::shut(self.facing);
        }
        self.anchored(from, tick)
    }

    /// This lid as `from` left it, taken as what `tick` left.
    fn anchored(self, from: u64, tick: u64) -> Self {
        Self {
            anchor_tick: tick,
            anchor_open: self.open_after(from).to_bits(),
            before_anchor: self.open_before(from).to_bits(),
            ..self
        }
    }

    /// Whether the box is a plain cube on `tick` and stays one without another event.
    pub(crate) fn rests_shut(self, tick: u64) -> bool {
        !self.opening && self.open_before(tick) == 0.0 && self.open_after(tick) == 0.0
    }

    /// The direction the box stretches in.
    #[must_use]
    pub const fn direction(self) -> Option<[i32; 3]> {
        Some(match self.facing {
            0 => [0, -1, 0],
            1 => [0, 1, 0],
            2 => [0, 0, -1],
            3 => [0, 0, 1],
            4 => [-1, 0, 0],
            5 => [1, 0, 0],
            _ => return None,
        })
    }

    /// Blocks by which the box reaches out of its cell on `tick`.
    #[must_use]
    pub fn reach_at(self, tick: u64) -> f32 {
        let shut = 1.0 - self.open_before(tick);
        (1.0 - shut * shut * shut) * 0.5
    }

    /// The share the lid was open before `tick` moved it.
    fn open_before(self, tick: u64) -> f32 {
        tick.checked_sub(1).map_or_else(
            || f32::from_bits(self.before_anchor),
            |previous| self.open_after(previous),
        )
    }

    /// The share the lid is open once `tick` has moved it.
    fn open_after(self, tick: u64) -> f32 {
        if tick < self.anchor_tick {
            return f32::from_bits(self.before_anchor);
        }
        let mut open = f32::from_bits(self.anchor_open);
        for _ in 0..(tick - self.anchor_tick).min(SETTLE_TICKS) {
            let step = if self.opening { STEP } else { -STEP };
            open = (open + step).clamp(0.0, 1.0);
        }
        open
    }
}

impl BlockEntityNbt {
    /// The lid of a shulker box.
    #[must_use]
    pub const fn shulker_lid(&self) -> Option<ShulkerLid> {
        match &self.shape_actor {
            ShapeActor::ShulkerBox(lid) => Some(*lid),
            _ => None,
        }
    }

    /// Goes on with the lid motion of `previous`, the actor this one replaces.
    pub(crate) fn keep_lid(&mut self, previous: Option<&Self>) {
        if let ShapeActor::ShulkerBox(lid) = &mut self.shape_actor
            && let Some(previous) = previous.and_then(Self::shulker_lid)
        {
            *lid = lid.continuing(previous);
        }
    }

    /// Replaces a shulker box's lid.
    pub(crate) fn set_shulker_lid(&mut self, replacement: ShulkerLid) {
        if let ShapeActor::ShulkerBox(lid) = &mut self.shape_actor {
            *lid = replacement;
        }
    }
}
