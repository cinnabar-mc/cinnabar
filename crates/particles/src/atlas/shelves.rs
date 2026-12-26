//! Incremental admission in the same size order as the static atlas.

use std::collections::BTreeMap;

use assets::{ParticleTexture, texture::policy::TexturePolicy};

use super::{ATLAS_SIDE, DYNAMIC_ROWS};

/// The origin texel and a one-pixel gap precede the first source.
#[derive(Clone, Copy)]
pub(super) struct Shelf {
    x: u32,
    y: u32,
    height: u32,
}

impl Shelf {
    pub(super) const START: Self = Self {
        x: 2,
        y: 0,
        height: 1,
    };

    /// Advances the row even when a retained oversized texture must be skipped.
    pub(super) fn place(&mut self, side: u32, (height, width): (u32, u32)) -> Option<(u32, u32)> {
        if self.x.saturating_add(width) >= side {
            self.x = 0;
            self.y += self.height + 1;
            self.height = 0;
        }
        if width == 0
            || height == 0
            || width > side
            || self.y.saturating_add(height) > side - DYNAMIC_ROWS
        {
            return None;
        }
        let origin = (self.x, self.y);
        self.x += width + 1;
        self.height = self.height.max(height);
        Some(origin)
    }
}

/// Largest power-of-two page available to the particle atlas.
pub(super) fn page_side(policy: TexturePolicy) -> Option<u32> {
    let side = 1 << policy.max_side().checked_ilog2()?;
    (side >= ATLAS_SIDE && policy.page_bytes(side, side).is_some()).then_some(side)
}

/// Equal sizes are interchangeable for admission. Only final placement needs path ties.
pub(super) fn size(texture: &ParticleTexture) -> (u32, u32) {
    (texture.height, texture.width)
}

struct Entry {
    size: (u32, u32),
    after: Option<Shelf>,
}

/// A reload's tentative shelf layout. Rejected overrides leave the retained sources intact.
pub struct ParticleTexturePlan<'a> {
    textures: &'a mut BTreeMap<Box<str>, ParticleTexture>,
    side: Option<u32>,
    order: Vec<Entry>,
}

impl<'a> ParticleTexturePlan<'a> {
    /// Sorts the retained catalog once, including sources that already exceed the device budget.
    pub fn new(
        textures: &'a mut BTreeMap<Box<str>, ParticleTexture>,
        policy: TexturePolicy,
    ) -> Self {
        let mut order: Vec<_> = textures
            .values()
            .map(|t| Entry {
                size: size(t),
                after: None,
            })
            .collect();
        order.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.size));
        let mut plan = Self {
            textures,
            side: page_side(policy),
            order,
        };
        plan.repack(0);
        plan
    }

    /// The sources admitted so far, including retained originals.
    #[must_use]
    pub fn textures(&self) -> &BTreeMap<Box<str>, ParticleTexture> {
        self.textures
    }

    /// Commits one replacement only if the entire resulting catalog fits.
    pub fn try_insert(&mut self, texture: ParticleTexture) -> bool {
        let old = self.textures.get(&texture.path).map(size);
        let new = size(&texture);
        if old == Some(new) {
            if self.order.last().is_none_or(|entry| entry.after.is_none()) {
                return false;
            }
            self.textures.insert(texture.path.clone(), texture);
            return true;
        }
        let removed = old.map(|old| {
            let index = self.order.partition_point(|entry| entry.size >= old) - 1;
            (index, self.order.remove(index))
        });
        let index = self.order.partition_point(|entry| entry.size >= new);
        self.order.insert(
            index,
            Entry {
                size: new,
                after: None,
            },
        );
        let start = removed.as_ref().map_or(index, |(i, _)| index.min(*i));
        if !self.repack(start) {
            self.order.remove(index);
            if let Some((i, entry)) = removed {
                self.order.insert(i, entry);
            }
            self.repack(start);
            return false;
        }
        self.textures.insert(texture.path.clone(), texture);
        true
    }

    /// Reuses the prefix before the first changed size, including any earlier overflow.
    fn repack(&mut self, start: usize) -> bool {
        let Some(side) = self.side else { return false };
        let mut cursor = if start == 0 {
            Some(Shelf::START)
        } else {
            self.order[start - 1].after
        };
        for entry in &mut self.order[start..] {
            cursor = cursor.and_then(|mut shelf| shelf.place(side, entry.size).map(|_| shelf));
            entry.after = cursor;
        }
        cursor.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::particle_textures_fit;

    #[test]
    fn incremental_admission_matches_repacking_after_each_override() {
        for limit in [512, 1024, 2048, 4096] {
            let policy = TexturePolicy::for_device(limit);
            let mut textures = BTreeMap::new();
            let make = |path: usize, width, height| ParticleTexture {
                path: format!("source{path}").into(),
                width,
                height,
                rgba8: std::sync::Arc::from([]),
            };
            let retained = make(0, 1024, 1024);
            textures.insert(retained.path.clone(), retained);
            let mut expected = textures.clone();
            let mut plan = ParticleTexturePlan::new(&mut textures, policy);
            for i in 0..512 {
                let sides = [16, 64, 128, 256, 511, 512, 1024, 2048, 4096];
                let next = make(i % 37, sides[i % sides.len()], sides[(i / 7) % sides.len()]);
                let fits = particle_textures_fit(
                    expected
                        .values()
                        .filter(|t| t.path != next.path)
                        .chain(std::iter::once(&next)),
                    policy,
                );
                assert_eq!(plan.try_insert(next.clone()), fits, "{limit} at {i}");
                if fits {
                    expected.insert(next.path.clone(), next);
                }
                assert_eq!(plan.textures(), &expected);
            }
        }
    }
}
