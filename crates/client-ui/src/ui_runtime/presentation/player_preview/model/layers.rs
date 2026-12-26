//! Prepared texture frames for the menu character's shared depth pass.

use super::{ActorVertex, Arc, PreparedModel, part, preview_vertex};
use crate::ui_runtime::presentation::menu_artwork::Artwork;
use render_api::{SkinAnimation, SkinAnimationKind, SkinGeometrySource};
use ui::IconRef;

pub(in crate::ui_runtime::presentation) struct Layer {
    pub key: String,
    pub art: Artwork,
    pub vertices: Vec<ActorVertex>,
    image: SkinAnimation,
    columns: u32,
}

impl PreparedModel {
    /// Prepares mesh and texture data with the body so projection only selects a frame.
    pub(super) fn new(
        source: Option<Arc<SkinGeometrySource>>,
        mut vertices: Arc<[ActorVertex]>,
    ) -> Self {
        let mut layers = Vec::new();
        let bounds = source.as_ref().map(|source| {
            layers.extend(
                source
                    .animations
                    .iter()
                    .filter_map(|image| Layer::prepare(source, image, &vertices)),
            );
            if let Some((_, clip)) = assets::skin_animations(&source.resource_patch)
                .into_iter()
                .find(|(key, _)| key.as_ref() == "move.arms")
            {
                pose_arms(&clip, Arc::make_mut(&mut vertices));
                for layer in &mut layers {
                    pose_arms(&clip, &mut layer.vertices);
                }
            }
            layers.iter().fold(
                super::super::fitting::OrbitBounds::new(&vertices),
                |bounds, layer| bounds.with_static_geometry(&layer.vertices),
            )
        });
        Self {
            source,
            vertices,
            bounds,
            layers: layers.into(),
        }
    }
}

/// Apply the idle, empty-hand pose before the selector adds its normal arm sway.
fn pose_arms(clip: &str, vertices: &mut [ActorVertex]) {
    use super::super::{SHOULDER_PIVOTS, rotate_x, rotate_z};
    use launcher::dressing_room::{ARMS_OUT_FRONT_CLIP, RAISED_ARM_CLIP};
    for vertex in vertices {
        match (clip, vertex.part) {
            (ARMS_OUT_FRONT_CLIP, part @ (2 | 3)) => {
                let pivot = SHOULDER_PIVOTS[part as usize - 2];
                vertex.position = rotate_x(vertex.position, -std::f32::consts::FRAC_PI_2, pivot);
            }
            (RAISED_ARM_CLIP, 2) => {
                let pivot = SHOULDER_PIVOTS[0];
                let raised = rotate_x(vertex.position, std::f32::consts::PI, pivot);
                vertex.position = rotate_z(raised, 17.2f32.to_radians(), pivot);
            }
            _ => {}
        }
    }
}

impl Layer {
    /// Animated parts may have their own geometry or reuse the base model's UVs.
    fn prepare(
        source: &SkinGeometrySource,
        image: &SkinAnimation,
        body: &[ActorVertex],
    ) -> Option<Self> {
        let (art, columns) = grid(image)?;
        let key = image.kind.geometry_key();
        let name = assets::skin_geometry_layer_name(&source.resource_patch, key)?;
        let vertices = if assets::skin_geometry_name(&source.resource_patch)? != name {
            let model = assets::parse_skin_geometry_layer(
                &source.resource_patch,
                &source.geometry_data,
                key,
            )
            .ok()??;
            let rig = render_model::skin_geometry(&model, render_model::DIAGNOSTIC_RIG_ID).ok()?;
            let parts: Vec<_> = (0..model.bones.len())
                .map(|index| part(&model, index))
                .collect();
            rig.vertices
                .iter()
                .map(|vertex| {
                    let mut vertex = preview_vertex(vertex, &parts);
                    // Authored layers address a frame within the whole vertical strip.
                    vertex.uv[1] *= image.frames as f32;
                    vertex
                })
                .collect::<Vec<_>>()
        } else {
            body.iter()
                .copied()
                .filter(|v| image.kind != SkinAnimationKind::Face || v.part == 0)
                .collect()
        };
        if vertices.is_empty()
            || vertices
                .iter()
                .any(|v| v.uv.iter().any(|u| !(0.0..=1.0).contains(u)))
        {
            return None;
        }
        Some(Self {
            key: format!(
                "skin-animation:{}:{:p}",
                image.kind.slot(),
                image.rgba8.as_ptr()
            ),
            art,
            vertices,
            image: image.clone(),
            columns,
        })
    }

    /// Uses the actor scroll rate and a short periodic blink for the off-world model.
    pub(in crate::ui_runtime::presentation) fn frame(
        &self,
        mut icon: IconRef,
        seconds: f64,
    ) -> IconRef {
        let blink = f32::from(seconds.rem_euclid(4.0) >= 3.85);
        let offset = self.image.uv_offset(seconds as f32, blink);
        let index = (offset * self.image.frames as f32) as u32;
        let side = self.art.width / self.columns;
        let left = icon.uv[0] + (index % self.columns * side) as u16;
        let top = icon.uv[1] + (index / self.columns * side) as u16;
        icon.uv = [left, top, left + side as u16, top + side as u16];
        icon
    }
}

/// Tiles long strips before fitting them to the art page, preserving every frame boundary.
fn grid(image: &SkinAnimation) -> Option<(Artwork, u32)> {
    let side = image.width;
    if side == 0
        || !image.frames.is_power_of_two()
        || side.checked_mul(image.frames)? != image.height
        || assets::texture::policy::rgba8_bytes(side, image.height)? != image.rgba8.len()
    {
        return None;
    }
    let columns = 1 << image.frames.ilog2().div_ceil(2);
    let width = side * columns;
    let height = image.height / columns;
    let mut pixels = vec![0; image.rgba8.len()];
    let row = side as usize * 4;
    for (y, bytes) in image.rgba8.chunks_exact(row).enumerate() {
        let frame = y / side as usize;
        let x = frame % columns as usize;
        let y = frame / columns as usize * side as usize + y % side as usize;
        let start = y * width as usize * 4 + x * row;
        pixels[start..start + row].copy_from_slice(bytes);
    }
    let limit = ui_engine::pages::WHOLE_ART_PAGE / 2;
    let art = match render_model::fit_rgba_within(
        width.try_into().ok()?,
        height.try_into().ok()?,
        &pixels,
        limit,
    ) {
        Some(([width, height], pixels)) => Artwork {
            width: width.into(),
            height: height.into(),
            pixels,
        },
        None => Artwork {
            width,
            height,
            pixels,
        },
    };
    Some((art, columns))
}
