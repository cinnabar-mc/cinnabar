//! World queries the particle simulation needs, implemented by the host.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fluid {
    #[default]
    None,
    Water,
    Lava,
}

/// Exact namespaced block identity, independent of fluid and collision classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockIdentity<'a>(pub &'a str);

/// Sorted authored identities used by a block-dependent lifetime condition.
#[derive(Default)]
pub struct BlockList(Box<[Box<str>]>);

impl BlockList {
    /// Compiles exact identifiers once and removes duplicate membership entries.
    pub(crate) fn new(mut names: Vec<Box<str>>) -> Self {
        names.sort_unstable();
        names.dedup();
        Self(names.into_boxed_slice())
    }

    /// Whether the condition has no authored members.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Tests exact membership without allocations or fluid-name heuristics.
    pub fn contains(&self, identity: BlockIdentity<'_>) -> bool {
        self.0
            .binary_search_by(|name| name.as_ref().cmp(identity.0))
            .is_ok()
    }
}

/// Keeps a floor contact across up to four columns inline, in traversal order.
pub struct CollisionBoxes<'a> {
    inline: [[f32; 6]; 4],
    len: usize,
    spill: &'a mut Vec<[f32; 6]>,
}

impl<'a> CollisionBoxes<'a> {
    const SPILLED: usize = usize::MAX;

    /// Borrows the system's overflow buffer for an emitter.
    pub(crate) fn new(spill: &'a mut Vec<[f32; 6]>) -> Self {
        Self {
            inline: [[0.0; 6]; 4],
            len: 0,
            spill,
        }
    }

    /// Starts an empty sweep without touching the vector until it is needed.
    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    /// Appends one intersecting box in world coordinates.
    #[inline]
    pub fn push(&mut self, faces: [f32; 6]) {
        if self.len < self.inline.len() {
            self.inline[self.len] = faces;
            self.len += 1;
        } else {
            self.vector().push(faces);
        }
    }

    /// Spills the inline prefix once, also supporting worlds that append directly to a vector.
    fn vector(&mut self) -> &mut Vec<[f32; 6]> {
        if self.len != Self::SPILLED {
            self.spill.clear();
            self.spill.extend_from_slice(&self.inline[..self.len]);
            self.len = Self::SPILLED;
        }
        self.spill
    }

    /// Borrows the complete sweep without copying its faces.
    pub(crate) fn as_slice(&self) -> &[[f32; 6]] {
        if self.len == Self::SPILLED {
            self.spill
        } else {
            &self.inline[..self.len]
        }
    }
}

/// Read-only world access for collision, lighting and fluid checks.
pub trait ParticleWorld {
    /// Appends collision boxes (`[min_x, min_y, min_z, max_x, max_y, max_z]`) overlapping `min..max`.
    fn solid_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<[f32; 6]>);

    /// Appends the same faces as `solid_boxes`, allowing small sweeps to stay inline.
    fn sweep_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut CollisionBoxes<'_>) {
        self.solid_boxes(min, max, out.vector());
    }

    /// `(block_light, sky_light)` in `0..=15` at a block cell; dark when unloaded.
    fn light(&self, block: [i32; 3]) -> (u8, u8);

    /// Equal stamps for a cell guarantee equal light across draws, including world replacement.
    /// Without a stamp, samples can only be shared within one draw.
    fn light_revision(&self, _block: [i32; 3]) -> Option<[u64; 3]> {
        None
    }

    fn fluid(&self, block: [i32; 3]) -> Fluid;

    /// Exact primary block identity at the cell, or `None` when unavailable.
    fn block_identity(&self, _block: [i32; 3]) -> Option<BlockIdentity<'_>> {
        None
    }
}

/// A world with no blocks, used before a session exists and in tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyWorld;

impl ParticleWorld for EmptyWorld {
    fn block_identity(&self, _block: [i32; 3]) -> Option<BlockIdentity<'_>> {
        Some(BlockIdentity(assets::facts::VanillaBlock::Air.identifier()))
    }

    fn solid_boxes(&self, _min: [f32; 3], _max: [f32; 3], _out: &mut Vec<[f32; 6]>) {}

    fn light(&self, _block: [i32; 3]) -> (u8, u8) {
        (0, 15)
    }

    fn fluid(&self, _block: [i32; 3]) -> Fluid {
        Fluid::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Small sweeps leave the vector cold, and spilling preserves order across resets.
    #[test]
    fn inline_contacts_spill_once_and_reuse_capacity() {
        let mut spill = Vec::new();
        let mut boxes = CollisionBoxes::new(&mut spill);
        let faces: [[f32; 6]; 8] = std::array::from_fn(|i| [i as f32; 6]);
        let mut sweep = |n| {
            boxes.clear();
            for &b in &faces[..n] {
                boxes.push(b);
            }
            assert_eq!(boxes.as_slice(), &faces[..n]);
        };
        let (_, allocations) = test_alloc::count(|| {
            for n in 0..=4 {
                sweep(n);
            }
        });
        assert_eq!(allocations, 0);
        sweep(faces.len());
        let (_, allocations) = test_alloc::count(|| {
            for n in [1, 0, 6, 2, 8] {
                sweep(n);
            }
        });
        assert_eq!(allocations, 0);
    }
}
