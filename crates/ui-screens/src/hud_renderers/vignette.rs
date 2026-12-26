//! The HUD vignette `vignette_renderer` draws: black edges around a clear centre, stronger in
//! dim surroundings.

use std::{collections::BTreeMap, sync::Arc};

use serde_json::Value;
use ui::{UiBlendMode, UiMesh, UiMeshBatch, UiMeshError, UiMeshVertex, UiVisual};
use ui_engine::engine::Canvas;

/// Ticks asleep after which sleep lightens the vignette no further.
pub const FULL_SLEEP_TICKS: u64 = 60;
/// Light a full sleep adds.
const SLEEP_LIGHT: f32 = 0.7;
/// Share of the remaining difference the light covers on each HUD paint.
const LIGHT_SMOOTHING: f32 = 0.95;
/// Difference from its target the light no longer smooths: a quarter step of the 8-bit edge alpha.
const SETTLED_LIGHT: f32 = 1.0 / (4.0 * 255.0);
/// Edge alpha in complete darkness.
const DARK_EDGE_ALPHA: f32 = 0.9;
/// Edge alpha up to which nothing draws.
const HIDDEN_EDGE_ALPHA: f64 = 0.02;

/// Corners of the window, then the clear ring inside it, in the window's unit square.
const POINTS: [[f32; 2]; 12] = [
    [0.0, 0.0],
    [0.0, 1.0],
    [1.0, 1.0],
    [1.0, 0.0],
    [0.2, 0.2],
    [0.1, 0.5],
    [0.2, 0.8],
    [0.5, 0.9],
    [0.8, 0.8],
    [0.9, 0.5],
    [0.8, 0.2],
    [0.5, 0.1],
];
/// How many of [`POINTS`] are corners.
const CORNERS: usize = 4;
/// Triangles between the corners and the ring; the ring's inside stays undrawn.
const TRIANGLES: [[u32; 3]; 12] = [
    [0, 5, 4],
    [0, 1, 5],
    [5, 1, 6],
    [6, 1, 7],
    [7, 1, 2],
    [8, 7, 2],
    [9, 8, 2],
    [3, 9, 2],
    [3, 10, 9],
    [3, 11, 10],
    [0, 11, 3],
    [0, 4, 11],
];

/// The light the vignette settles at for an ambient `brightness` in `0.0..=1.0`.
pub fn target_light(brightness: f32, ticks_asleep: u64) -> f32 {
    let asleep = ticks_asleep.min(FULL_SLEEP_TICKS) as f32 / FULL_SLEEP_TICKS as f32;
    (brightness + SLEEP_LIGHT * asleep).min(1.0)
}

/// The smoothed light, which starts dark. It steps on every HUD paint and on every frame that
/// repeats one.
#[derive(Clone, Copy, Debug, Default)]
pub struct VignetteLight(f32);

impl VignetteLight {
    /// Steps the light toward `target` for one HUD paint; a held target is soon met exactly.
    pub fn advance(&mut self, target: f32) -> f32 {
        self.0 += (target - self.0) * LIGHT_SMOOTHING;
        if (target - self.0).abs() < SETTLED_LIGHT {
            self.0 = target;
        }
        self.0
    }
}

/// Alpha at the window's corners for `light`.
fn edge_alpha(light: f32) -> f32 {
    ((1.0 - light) * DARK_EDGE_ALPHA).clamp(0.0, 1.0)
}

/// The corners' vertex alpha, or `None` when `light` hides the vignette.
pub(crate) fn drawn_alpha(light: f32) -> Option<u8> {
    let alpha = edge_alpha(light);
    (f64::from(alpha) > HIDDEN_EDGE_ALPHA).then_some((alpha * 255.0) as u8)
}

/// The control's own light, replacing the smoothed one; a value that is not a number is dark.
fn opacity_override(data: &BTreeMap<String, Value>) -> Option<f32> {
    data.get("property_bag")?
        .get("opacity_override")
        .filter(|value| !value.is_null())
        .map(|value| value.as_f64().unwrap_or(0.0) as f32)
}

/// Draws the vignette over the whole window, wherever its control lies. Like the crosshair, it
/// ignores the HUD's opacity.
pub(super) fn paint(canvas: &mut Canvas<'_>, light: f32, data: &BTreeMap<String, Value>) {
    let light = opacity_override(data).unwrap_or(light);
    if let Some(alpha) = drawn_alpha(light)
        && let Ok(mesh) = mesh(canvas.solid_page(), alpha)
    {
        let _ = canvas.push_over_window(UiVisual::Mesh(Arc::new(mesh)));
    }
}

/// Black triangles fading from `alpha` at the corners to clear at the ring.
fn mesh(texture_page: u16, alpha: u8) -> Result<UiMesh, UiMeshError> {
    let vertices: [UiMeshVertex; POINTS.len()] = std::array::from_fn(|index| UiMeshVertex {
        position: POINTS[index],
        clip_z: 0.0,
        clip_w: 1.0,
        uv: [0.0; 2],
        color: [0, 0, 0, if index < CORNERS { alpha } else { 0 }],
        model_light: 1.0,
        overlay_color: [0.0; 4],
        style_flags: 0,
        terrain_mips: false,
        alpha_test: false,
    });
    let indices = TRIANGLES.concat();
    let end = indices.len() as u32;
    UiMesh::new(
        Arc::from(vertices),
        Arc::from(indices),
        Arc::from([UiMeshBatch {
            texture_page,
            index_range: 0..end,
            blend: UiBlendMode::Alpha,
            depth_test: false,
            depth_write: false,
            alpha_cutoff: None,
        }]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ambient light and sleep add up, and sleep stops counting after its last tick.
    #[test]
    fn light_and_sleep_set_the_edge_alpha() {
        for (brightness, ticks, alpha) in [
            (0.0, 0, 0.9),
            (0.35, 0, 0.585),
            (0.0, 30, 0.585),
            (0.0, 60, 0.27),
            (0.0, 6_000, 0.27),
            (0.2, 60, 0.09),
            (0.5, 60, 0.0),
            (1.0, 0, 0.0),
        ] {
            let edge = edge_alpha(target_light(brightness, ticks));
            assert!(
                (edge - alpha).abs() < 1e-6,
                "brightness {brightness} after {ticks} ticks: {edge} is not {alpha}"
            );
        }
        assert_eq!(drawn_alpha(0.0), Some(229), "vertex alpha rounds down");
    }

    #[test]
    fn light_covers_95_percent_of_the_difference_per_paint_and_settles() {
        let mut light = VignetteLight::default();
        assert!((light.advance(1.0) - 0.95).abs() < 1e-6);
        assert!((light.advance(1.0) - 0.9975).abs() < 1e-6);
        for target in [1.0, 0.0, 0.035, 0.35, 0.7] {
            for _ in 0..8 {
                light.advance(target);
            }
            assert_eq!(light.advance(target), target);
        }
    }

    /// A light still closing in on its target could move the edge alpha long after it looks still.
    #[test]
    fn a_held_target_is_met_exactly_within_three_paints() {
        let targets = [0.0, 1.0, 0.0, 0.35, 0.349, 0.7, 0.695, 1.0];
        let mut light = VignetteLight::default();
        for target in targets {
            let paints: [f32; 4] = std::array::from_fn(|_| light.advance(target));
            assert_eq!(paints[2..], [target; 2], "{paints:?}");
        }
    }

    #[test]
    fn an_edge_at_or_below_the_cutoff_is_hidden() {
        let at_cutoff = 1.0 - 0.02 / 0.9;
        assert_eq!(drawn_alpha(at_cutoff + 1e-4), None);
        assert_eq!(drawn_alpha(at_cutoff - 1e-3), Some(5));
        assert_eq!(drawn_alpha(1.0), None);
        assert_eq!(drawn_alpha(2.0), None);
    }

    /// The mesh fills the window outside the ring once, with one winding and no overlap.
    #[test]
    fn mesh_darkens_the_corners_and_clears_the_ring() {
        let mesh = mesh(3, 200).unwrap();
        assert_eq!(mesh.vertices().len(), 12);
        for (index, vertex) in mesh.vertices().iter().enumerate() {
            let [x, y] = vertex.position;
            assert!((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y));
            let corner = [x, y].iter().all(|axis| *axis == 0.0 || *axis == 1.0);
            assert_eq!(corner, index < 4);
            assert_eq!(vertex.color, [0, 0, 0, if corner { 200 } else { 0 }]);
        }
        let doubled_area = |points: &[[f32; 2]]| -> f32 {
            (0..points.len())
                .map(|index| {
                    let ([ax, ay], [bx, by]) = (points[index], points[(index + 1) % points.len()]);
                    ax * by - bx * ay
                })
                .sum()
        };
        let mut covered = 0.0;
        for triangle in mesh.indices().as_chunks::<3>().0 {
            let points =
                [0, 1, 2].map(|corner| mesh.vertices()[triangle[corner] as usize].position);
            let area = doubled_area(&points);
            assert!(area < 0.0, "{triangle:?} winds the other way");
            covered -= area;
        }
        let ring = doubled_area(&POINTS[CORNERS..]).abs();
        assert!((covered - (2.0 - ring)).abs() < 1e-5);
    }
}
