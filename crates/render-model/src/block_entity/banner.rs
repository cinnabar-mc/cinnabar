//! Banners: pole, crossbar and a cloth drawn once per layer (base color, then each pattern).
//!
//! Shared authoring boxes and the cloth pivot keep every artwork layer attached to the
//! crossbar. Mounting and animation use the same reflected model frame.

use assets::{
    RuntimeBlockEntityAssets,
    banner::{BANNER_PATTERNS, MAX_BANNER_LAYERS},
    block_entity_geometry::{self as geometry, BoxSpec},
};
use glam::{Mat4, Vec3};
use std::sync::Arc;

use super::{
    atlas::BlockEntityAtlas,
    mesh::{Facing, Layer, MeshBuilder, model_matrix},
    scene::SceneClock,
};

const MODEL_SCALE: f32 = 0.64;
const SWAY_PERIOD_TICKS: f64 = 100.0;
const SWAY_MEAN_DEGREES: f32 = 2.25;
const SWAY_AMPLITUDE_DEGREES: f32 = 1.8;
/// Pack path of a pattern texture, before the layer's pattern stem.
const BANNER_PATTERN_TEXTURE_PREFIX: &str = "textures/entity/banner/banner_";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BannerMount {
    /// On a pole; `rotation_degrees` follows the skull convention (0 faces south).
    Standing { rotation_degrees: f32 },
    /// Hanging from the top of a wall block, facing away from the wall.
    Wall(Facing),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BannerLayer {
    /// Texture stem after `banner_`, for example `stripe_bottom`.
    pub pattern: &'static str,
    /// Gamma-space RGB dye color.
    pub color: [f32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct BannerModel {
    pub mount: BannerMount,
    /// Gamma-space RGB base dye color.
    pub base: [f32; 3],
    pub layers: Arc<[BannerLayer]>,
}

/// Each pattern dyes the cloth through a red-times-alpha mask. Bake the two samples
/// into one tile when the pack changes so animation only needs to supply the dye.
pub(super) fn prepare_masks(assets: &RuntimeBlockEntityAssets, pixels: &mut Arc<[u8]>) {
    let Some(base) = assets.placement(geometry::BANNER_TEXTURE.0) else {
        return;
    };
    let stride = assets.atlas_size()[0];
    let offset = |x: u32, y: u32| ((y * stride + x) * 4) as usize;
    let sample = |index: u32, size: u32, source: u32| (2 * index + 1) * source / (2 * size);
    for pattern in &BANNER_PATTERNS[1..] {
        let Some(mask) = assets.placement(pattern.path) else {
            continue;
        };
        // A carrier may alias tiles. Never overwrite another model's artwork.
        if assets.placements().iter().any(|other| {
            other.name != mask.name
                && other.x < mask.x + mask.width
                && mask.x < other.x + other.width
                && other.y < mask.y + mask.height
                && mask.y < other.y + other.height
        }) {
            continue;
        }
        let pixels = Arc::make_mut(pixels);
        for y in 0..mask.height {
            let row = base.y + sample(y, mask.height, base.height);
            for x in 0..mask.width {
                let cloth = offset(base.x + sample(x, mask.width, base.width), row);
                let at = offset(mask.x + x, mask.y + y);
                let coverage = u16::from(pixels[at]) * u16::from(pixels[at + 3]);
                pixels[at..at + 3].copy_from_slice(&assets.atlas_rgba8()[cloth..cloth + 3]);
                pixels[at + 3] = ((coverage + 127) / 255) as u8;
            }
        }
    }
}

pub(super) fn emit(
    builder: &mut MeshBuilder,
    atlas: &BlockEntityAtlas,
    block: [i32; 3],
    model: &BannerModel,
    clock: SceneClock,
) {
    let (base, has_pole) = match model.mount {
        BannerMount::Standing { rotation_degrees } => (
            model_matrix(block, [0.5, 0.48, 0.5], 180.0 - rotation_degrees)
                * Mat4::from_scale(Vec3::splat(MODEL_SCALE)),
            true,
        ),
        BannerMount::Wall(facing) => (
            model_matrix(block, [0.5, -0.16, 0.5], facing.yaw_degrees())
                * Mat4::from_translation(Vec3::new(0.0, -5.0, 7.0))
                * Mat4::from_scale(Vec3::splat(MODEL_SCALE)),
            false,
        ),
    };
    let Some(base_texture) = atlas.texture(geometry::BANNER_TEXTURE.0, geometry::BANNER_TEXTURE.1)
    else {
        return;
    };
    let white = [1.0; 4];
    if has_pole {
        builder.cuboid(
            Layer::Solid,
            &base_texture,
            base,
            world_box(geometry::BANNER_POLE),
            white,
        );
    }
    builder.cuboid(
        Layer::Solid,
        &base_texture,
        base,
        world_box(geometry::BANNER_BAR),
        white,
    );
    let sway = sway_degrees(block, clock);
    let hinge = Vec3::from(geometry::BANNER_CLOTH_PIVOT) * Vec3::new(1.0, -1.0, 1.0);
    let cloth = base * Mat4::from_translation(hinge) * Mat4::from_rotation_x(sway.to_radians());
    let cloth_box = world_box(geometry::BANNER_CLOTH);
    builder.cuboid(
        Layer::Solid,
        &base_texture,
        cloth,
        cloth_box,
        builder.gamma_tint(model.base),
    );
    // The same name buffer serves every pattern and subsequent frames.
    let mut name = std::mem::take(&mut builder.texture_name);
    for layer in model.layers.iter().take(MAX_BANNER_LAYERS) {
        name.clear();
        name.push_str(BANNER_PATTERN_TEXTURE_PREFIX);
        name.push_str(layer.pattern);
        let Some(texture) = atlas.texture(&name, geometry::BANNER_TEXTURE.1) else {
            continue;
        };
        let tint = builder.gamma_tint(layer.color);
        builder.cuboid(Layer::Overlay, &texture, cloth, cloth_box, tint);
    }
    builder.texture_name = name;
}

/// Converts downward model-part Y coordinates into upward world model pixels.
fn world_box(([x, y, z], size, uv): geometry::ModelBox) -> BoxSpec {
    BoxSpec::new([x, -y - size[1], z], size, uv)
}

/// Cloth tilt in the upward-Y frame, varying with position so neighbors sway independently.
fn sway_degrees(block: [i32; 3], clock: SceneClock) -> f32 {
    let seed = (block[0].wrapping_mul(7))
        .wrapping_add(block[1].wrapping_mul(9))
        .wrapping_add(block[2].wrapping_mul(13));
    let phase = ((clock.ticks + f64::from(seed)) / SWAY_PERIOD_TICKS).fract() as f32;
    SWAY_MEAN_DEGREES - SWAY_AMPLITUDE_DEGREES * (std::f32::consts::TAU * phase).cos()
}

#[cfg(test)]
mod placement_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use assets::banner::pattern_texture;

    #[test]
    fn pattern_ids_resolve_and_unknown_ids_do_not() {
        assert_eq!(pattern_texture("bs"), Some("stripe_bottom"));
        assert_eq!(pattern_texture("lud"), Some("diagonal_left"));
        assert_eq!(pattern_texture("zzz"), None);
    }

    #[test]
    fn sway_stays_within_its_amplitude_band() {
        for tick in 0..200 {
            let angle = sway_degrees(
                [3, 64, -9],
                SceneClock {
                    ticks: f64::from(tick),
                },
            );
            assert!(
                (SWAY_MEAN_DEGREES - SWAY_AMPLITUDE_DEGREES - 1.0e-4
                    ..=SWAY_MEAN_DEGREES + SWAY_AMPLITUDE_DEGREES + 1.0e-4)
                    .contains(&angle)
            );
        }
    }
}
