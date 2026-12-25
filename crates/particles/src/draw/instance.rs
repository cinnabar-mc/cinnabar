//! The per-particle record that `particles.wesl` reads.

use bytemuck::{Pod, Zeroable};

/// Bits of the packed `center_light.w` above the block and sky light nibbles.
const LIT: u16 = 1 << 8;
const ALPHA_TEST: u16 = 1 << 9;

/// One particle quad. `axis_*` are half-extent edge vectors. `center_light.w` packs the light and
/// the flags of [`Self::packed_light`]. `axis_x.w` and `axis_y.w` hold what 32-bit rounding took
/// from the centre's x and z, for drawing only.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ParticleInstance {
    pub center_light: [f32; 4],
    pub axis_x: [f32; 4],
    pub axis_y: [f32; 4],
    /// Atlas `u0, v0, du, dv`.
    pub uv: [f32; 4],
    /// Static texture rectangle for local edge clamping; zero keeps atlas-relative terrain UVs.
    pub texture_bounds: [f32; 4],
    /// Native gamma RGB tint plus alpha.
    pub color: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<ParticleInstance>() == 96);

impl ParticleInstance {
    /// `center_light.w` for block light in the low nibble of `light` and sky light in the high
    /// one. Only `lit` particles use the shared world lightmap, and `alpha_test` marks opaque
    /// ones that their texture cuts out.
    #[must_use]
    pub fn packed_light(light: u8, lit: bool, alpha_test: bool) -> f32 {
        let flags = if lit { LIT } else { 0 } | if alpha_test { ALPHA_TEST } else { 0 };
        f32::from(u16::from(light) | flags)
    }

    /// The light nibbles, block in the low one.
    #[must_use]
    pub fn light(&self) -> u8 {
        (self.packed() & 0xff) as u8
    }

    #[must_use]
    pub fn is_lit(&self) -> bool {
        self.packed() & LIT != 0
    }

    #[must_use]
    pub fn is_alpha_tested(&self) -> bool {
        self.packed() & ALPHA_TEST != 0
    }

    /// Replaces the light nibbles and keeps the flags.
    pub(super) fn set_light(&mut self, light: u8) {
        self.center_light[3] = Self::packed_light(light, self.is_lit(), self.is_alpha_tested());
    }

    /// What 32-bit rounding took from the centre. World heights are too small to lose anything
    /// visible, so the record keeps none for `y`.
    #[must_use]
    pub fn center_remainder(&self) -> [f32; 3] {
        [self.axis_x[3], 0.0, self.axis_y[3]]
    }

    fn packed(&self) -> u16 {
        self.center_light[3] as u16
    }
}
