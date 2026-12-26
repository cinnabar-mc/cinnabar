//! Entity shadows darken visible opaque surfaces inside a polygonal volume under each caster.
//! A volume containing the camera draws no shadow. See `docs/reference/entity-shadows.md`.
use std::sync::Arc;

/// Sides of the volume's cross-section.
pub const SHADOW_VOLUME_SIDES: usize = 13;
/// Volume heights and ring radii, in multiples of the caster's shadow radius about its feet.
pub const SHADOW_VOLUME_TOP_Y: f32 = 0.01;
pub const SHADOW_VOLUME_TOP_RADIUS: f32 = 0.75;
pub const SHADOW_VOLUME_BOTTOM_Y: f32 = -3.0;
pub const SHADOW_VOLUME_BOTTOM_RADIUS: f32 = 0.25;
/// The top and bottom rings share their corners with both caps.
pub const SHADOW_VOLUME_VERTICES: usize = SHADOW_VOLUME_SIDES * 2;
/// Side quads plus a triangle fan on each cap.
pub const SHADOW_VOLUME_INDICES: usize =
    (SHADOW_VOLUME_SIDES * 2 + (SHADOW_VOLUME_SIDES - 2) * 2) * 3;
/// Most casters one frame draws; bounded by the tracked actor table.
pub const MAX_ENTITY_SHADOWS: usize = 8_192;

/// Neutral multiplier the scene colour is scaled by inside a shadow.
const SHADOW_GREY: f32 = 0.7;
/// Largest per-channel tint the sky adds around the grey.
const SHADOW_TINT_SPAN: f32 = 0.03;
const LUMINANCE: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// One caster as the GPU reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EntityShadow {
    pub feet: [f32; 3],
    pub radius: f32,
}

impl EntityShadow {
    /// Whether `point` lies inside the volume.
    #[must_use]
    pub fn contains(&self, point: [f32; 3]) -> bool {
        if self.radius.is_nan() || self.radius <= 0.0 {
            return false;
        }
        let local = std::array::from_fn(|axis| (point[axis] - self.feet[axis]) / self.radius);
        unit_volume_contains(local)
    }

    /// World-space `(min, max)` of the volume.
    #[must_use]
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let [x, y, z] = self.feet;
        let reach = SHADOW_VOLUME_TOP_RADIUS * self.radius;
        (
            [
                x - reach,
                y + SHADOW_VOLUME_BOTTOM_Y * self.radius,
                z - reach,
            ],
            [x + reach, y + SHADOW_VOLUME_TOP_Y * self.radius, z + reach],
        )
    }
}

/// Containment in radius-1 space about the feet; the shader evaluates the same planes.
#[must_use]
pub fn unit_volume_contains([x, y, z]: [f32; 3]) -> bool {
    if !(SHADOW_VOLUME_BOTTOM_Y..=SHADOW_VOLUME_TOP_Y).contains(&y) {
        return false;
    }
    let params = EntityShadowParams::new([1.0; 4]);
    let apothem = params.volume[2] + params.volume[3] * y;
    side_normals()
        .iter()
        .all(|[nx, nz]| x * nx + z * nz <= apothem)
}

/// Outward horizontal normals of the side faces, `(x, z)`.
fn side_normals() -> [[f32; 2]; SHADOW_VOLUME_SIDES] {
    std::array::from_fn(|side| {
        let (sine, cosine) = mid_angle(side).sin_cos();
        [cosine, -sine]
    })
}

fn ring_angle(index: usize) -> f32 {
    index as f32 / SHADOW_VOLUME_SIDES as f32 * std::f32::consts::TAU
}

fn mid_angle(side: usize) -> f32 {
    (side as f32 + 0.5) / SHADOW_VOLUME_SIDES as f32 * std::f32::consts::TAU
}

fn ring_point(index: usize, top: bool) -> [f32; 3] {
    let (y, radius) = if top {
        (SHADOW_VOLUME_TOP_Y, SHADOW_VOLUME_TOP_RADIUS)
    } else {
        (SHADOW_VOLUME_BOTTOM_Y, SHADOW_VOLUME_BOTTOM_RADIUS)
    };
    let (sine, cosine) = ring_angle(index % SHADOW_VOLUME_SIDES).sin_cos();
    [cosine * radius, y, -sine * radius]
}

/// Radius-1 rings and triangles, wound counter-clockwise seen from outside.
#[must_use]
pub fn shadow_volume_mesh() -> (
    [[f32; 3]; SHADOW_VOLUME_VERTICES],
    [u16; SHADOW_VOLUME_INDICES],
) {
    let vertices = std::array::from_fn(|i| ring_point(i, i >= SHADOW_VOLUME_SIDES));
    let n = SHADOW_VOLUME_SIDES as u16;
    let mut indices = [0; SHADOW_VOLUME_INDICES];
    for (i, pair) in indices.as_chunks_mut::<6>().0.iter_mut().enumerate() {
        let i = i as u16;
        *pair = if i < n {
            let next = (i + 1) % n;
            [i, next, n + next, i, n + next, n + i]
        } else {
            let fan = i - n + 1;
            [n, n + fan, n + fan + 1, 0, fan + 1, fan]
        };
    }
    (vertices, indices)
}

/// Uniform block shared by every shadow in a frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EntityShadowParams {
    /// Encoded-colour multiplier applied inside a shadow.
    pub colour: [f32; 4],
    /// Top y, bottom y, then the side apothem as `volume[2] + volume[3] * y`.
    pub volume: [f32; 4],
    /// Side normals, two `(x, z)` pairs per vector.
    pub normals: [[f32; 4]; SHADOW_VOLUME_SIDES.div_ceil(2)],
    pub sides: [u32; 4],
}

impl EntityShadowParams {
    #[must_use]
    pub fn new(colour: [f32; 4]) -> Self {
        let apothem = (std::f32::consts::PI / SHADOW_VOLUME_SIDES as f32).cos();
        let slope = apothem * (SHADOW_VOLUME_TOP_RADIUS - SHADOW_VOLUME_BOTTOM_RADIUS)
            / (SHADOW_VOLUME_TOP_Y - SHADOW_VOLUME_BOTTOM_Y);
        let mut normals = [[0.0; 4]; SHADOW_VOLUME_SIDES.div_ceil(2)];
        for (side, [x, z]) in side_normals().into_iter().enumerate() {
            normals[side / 2][(side % 2) * 2] = x;
            normals[side / 2][(side % 2) * 2 + 1] = z;
        }
        Self {
            colour,
            volume: [
                SHADOW_VOLUME_TOP_Y,
                SHADOW_VOLUME_BOTTOM_Y,
                apothem * SHADOW_VOLUME_BOTTOM_RADIUS - slope * SHADOW_VOLUME_BOTTOM_Y,
                slope,
            ],
            normals,
            sides: [SHADOW_VOLUME_SIDES as u32, 0, 0, 0],
        }
    }
}

/// The encoded-colour multiplier: a 0.7 grey nudged up to 0.03 per channel toward the hue of the
/// sky (half strength over a 0.4 floor) blended with the sunrise glow by its alpha.
#[must_use]
pub fn entity_shadow_colour(sky: [f32; 3], sunrise: [f32; 4]) -> [f32; 4] {
    let glow = if sunrise[3].is_finite() {
        sunrise[3].clamp(0.0, 1.0)
    } else {
        0.0
    };
    let tint: [f32; 3] = std::array::from_fn(|channel| {
        (sky[channel] * 0.5 + 0.4) * (1.0 - glow) + sunrise[channel] * glow
    });
    let luminance: f32 = tint
        .iter()
        .zip(LUMINANCE)
        .map(|(value, weight)| value * weight)
        .sum();
    let deviation = tint.map(|value| value - luminance);
    let largest = deviation
        .iter()
        .fold(0.0_f32, |largest, value| largest.max(value.abs()));
    // A grey tint's rounding noise reads as grey rather than an arbitrary hue.
    if !(largest > 1.0e-6 && largest.is_finite()) {
        return [SHADOW_GREY, SHADOW_GREY, SHADOW_GREY, 1.0];
    }
    let scale = SHADOW_TINT_SPAN / largest;
    let [r, g, b] = deviation.map(|value| SHADOW_GREY + value * scale);
    [r, g, b, 1.0]
}

/// Replaces `visible` in draw order and returns its scissor [x0, y0, x1, y1).
/// The matrix projects offsets from the camera, matching the shadow vertex shader.
#[must_use]
pub fn visible_shadows(
    clip_from_offset: glam::Mat4,
    camera: glam::Vec3,
    shadows: &[EntityShadow],
    viewport: [u32; 4],
    visible: &mut Vec<EntityShadow>,
) -> Option<[u32; 4]> {
    use glam::{Vec3, Vec4};
    visible.clear();
    let [vx, vy, width, height] = viewport.map(|value| value as f32);
    let mut low = [f32::INFINITY; 2];
    let mut high = [f32::NEG_INFINITY; 2];
    for &shadow in shadows {
        let relative = EntityShadow {
            feet: (Vec3::from(shadow.feet) - camera).to_array(),
            ..shadow
        };
        let (min, max) = relative.bounds();
        if !crate::actor::cull::clip_may_see_box(clip_from_offset, min.into(), max.into()) {
            continue;
        }
        visible.push(shadow);
        let corners: [Vec4; 8] = std::array::from_fn(|corner| {
            let pick = |axis: usize| {
                if corner >> axis & 1 == 0 {
                    min[axis]
                } else {
                    max[axis]
                }
            };
            clip_from_offset * Vec4::new(pick(0), pick(1), pick(2), 1.0)
        });
        // Allow for different multiply-add rounding, including cancellation at a clip plane.
        let extent = Vec3::from(min).abs().max(Vec3::from(max).abs());
        let magnitude = clip_from_offset.x_axis.abs() * extent.x
            + clip_from_offset.y_axis.abs() * extent.y
            + clip_from_offset.z_axis.abs() * extent.z
            + clip_from_offset.w_axis.abs();
        let error = magnitude.max_element().max(1.0) * crate::dropped_item::ROUNDING_ALLOWANCE;
        if corners
            .iter()
            .any(|c| !c.is_finite() || c.w <= error.max(1.0e-4))
        {
            low = [vx, vy];
            high = [vx + width, vy + height];
            continue;
        }
        for clip in corners {
            let x = vx + (clip.x / clip.w * 0.5 + 0.5) * width;
            let y = vy + (0.5 - clip.y / clip.w * 0.5) * height;
            let margin = error / (clip.w - error) * width.max(height);
            low = [low[0].min(x - margin), low[1].min(y - margin)];
            high = [high[0].max(x + margin), high[1].max(y + margin)];
        }
    }
    let x0 = low[0].floor().max(vx);
    let y0 = low[1].floor().max(vy);
    let x1 = high[0].ceil().min(vx + width);
    let y1 = high[1].ceil().min(vy + height);
    (x0 < x1 && y0 < y1).then_some([x0 as u32, y0 as u32, x1 as u32, y1 as u32])
}

/// This frame's casters; the revision moves only when the list changes.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityShadowFrame {
    pub shadows: Arc<[EntityShadow]>,
    pub revision: u64,
}

impl Default for EntityShadowFrame {
    fn default() -> Self {
        Self {
            shadows: Arc::from([]),
            revision: 0,
        }
    }
}

impl EntityShadowFrame {
    /// Adopts `staged`, allocating only when it differs from the current list.
    pub fn publish(&mut self, staged: &[EntityShadow]) -> bool {
        let staged = &staged[..staged.len().min(MAX_ENTITY_SHADOWS)];
        if *self.shadows == *staged {
            return false;
        }
        self.shadows = Arc::from(staged);
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

#[cfg(test)]
mod tests;
