//! Particle quads from Cinnabar's camera-facing instances (`ParticleGpuFrame`), expanded as
//! `particles.wesl` does: corners `centre ± axis_x ± axis_y`, texture coordinates into the
//! particle atlas with `v` running down the quad, the instance's gamma tint, and its packed
//! block/sky light (full-bright when the particle is unlit).
//!
//! A pack's camera is rounded to 32 bits, but the terrain it draws lies exactly where it belongs.
//! Quads therefore keep their centre's remainder: they lie in the cell their light was taken from.

use super::vertices::{FULL_BRIGHT, Mesh, Vertex};
use bevy::math::{Vec3, Vec4Swizzles};
use particles::ParticleInstance;

/// Java's raw lightmap coordinates of an instance: block light from the low nibble and sky light
/// from the high one when the particle is lit.
pub(super) fn instance_light(instance: &ParticleInstance) -> [f32; 2] {
    if !instance.is_lit() {
        return FULL_BRIGHT;
    }
    let light = instance.light();
    [light & 15, light >> 4].map(|channel| f32::from(channel) * 16.0)
}

/// Two quad endpoints and at most two source-image edge crossings.
type AxisSamples = [(f32, f32); 4];

/// Writes distinct axis samples into scratch, preserving interior UV slopes when bounded.
fn particle_axis(
    start: f32,
    delta: f32,
    bounds: Option<[f32; 2]>,
    samples: &mut AxisSamples,
) -> &[(f32, f32)] {
    samples[0] = (0.0, start);
    samples[1] = (1.0, start + delta);
    let Some(bounds) = bounds else {
        return &samples[..2];
    };
    let mut len = 2;
    if delta != 0.0 {
        for edge in bounds {
            let t = (edge - start) / delta;
            if t > 0.0 && t < 1.0 {
                samples[len] = (t, 0.0);
                len += 1;
            }
        }
    }
    samples[..len].sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut unique = 0;
    for index in 0..len {
        let t = samples[index].0;
        if unique == 0 || t != samples[unique - 1].0 {
            samples[unique] = (t, (start + t * delta).clamp(bounds[0], bounds[1]));
            unique += 1;
        }
    }
    &samples[..unique]
}

/// Appends camera-relative quads, extending each source image's edge texels outside its UV bounds.
pub(super) fn particle_quads(
    mesh: &mut Mesh,
    instances: &[ParticleInstance],
    camera: Vec3,
    atlas_side: u32,
) {
    let mut u_samples = AxisSamples::default();
    let mut v_samples = AxisSamples::default();
    for instance in instances {
        let [u0, v0, du, dv] = instance.uv;
        let bounds = instance.texture_bounds;
        if !instance
            .uv
            .into_iter()
            .chain(bounds)
            .chain([
                u0 + du,
                v0 + dv,
                bounds[0] + bounds[2],
                bounds[1] + bounds[3],
            ])
            .all(f32::is_finite)
        {
            continue;
        }
        let centre = bevy::math::Vec4::from_array(instance.center_light).xyz() - camera
            + Vec3::from_array(instance.center_remainder());
        let x = Vec3::from_slice(&instance.axis_x[..3]);
        let y = Vec3::from_slice(&instance.axis_y[..3]);
        let light = instance_light(instance);
        let normal = x.cross(y);
        let half = 0.5 / atlas_side.max(1) as f32;
        let bounded = bounds[2] > 0.0 && bounds[3] > 0.0;
        let axis_bounds = |index: usize| {
            bounded.then(|| {
                let inset = half.min(bounds[index + 2] * 0.5);
                [
                    bounds[index] + inset,
                    bounds[index] + bounds[index + 2] - inset,
                ]
            })
        };
        let us = particle_axis(u0, du, axis_bounds(0), &mut u_samples);
        let vs = particle_axis(v0, dv, axis_bounds(1), &mut v_samples);
        let mid_uv = [
            (u0 + du * 0.5).clamp(
                us.first().unwrap().1.min(us.last().unwrap().1),
                us.first().unwrap().1.max(us.last().unwrap().1),
            ),
            (v0 + dv * 0.5).clamp(
                vs.first().unwrap().1.min(vs.last().unwrap().1),
                vs.first().unwrap().1.max(vs.last().unwrap().1),
            ),
        ];
        for u in us.windows(2) {
            for v in vs.windows(2) {
                mesh.quad(
                    [(u[0], v[1]), (u[1], v[1]), (u[1], v[0]), (u[0], v[0])].map(
                        |((tx, u), (ty, v))| Vertex {
                            position: centre + x * (tx * 2.0 - 1.0) + y * (1.0 - ty * 2.0),
                            colour: instance.color,
                            normal,
                            uv: [u, v],
                            mid_uv,
                            light,
                        },
                    ),
                );
            }
        }
    }
}
