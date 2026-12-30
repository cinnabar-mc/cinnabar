//! Prepared texture frames for the menu character's shared depth pass.

use super::{ActorVertex, Arc, ArmPose, PreparedModel, part, preview_vertex};
use crate::ui_runtime::presentation::frame_clock::FrameClock;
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
        vertices: Arc<[ActorVertex]>,
    ) -> Self {
        let mut layers = Vec::new();
        let mut arm_pose = ArmPose::default();
        let bounds = source.as_ref().map(|source| {
            layers.extend(
                source
                    .animations
                    .iter()
                    .filter_map(|image| Layer::prepare(source, image, &vertices)),
            );
            arm_pose = ArmPose::from_patch(&source.resource_patch);
            super::super::fitting::OrbitBounds::new(
                vertices
                    .iter()
                    .chain(layers.iter().flat_map(|layer| &layer.vertices)),
                arm_pose,
            )
        });
        Self {
            source,
            vertices,
            arm_pose,
            bounds,
            layers: layers.into(),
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

    /// Selects a cell using the actor's scroll rate or the preview's periodic blink.
    pub(in crate::ui_runtime::presentation) fn frame(
        &self,
        mut icon: IconRef,
        clock: &FrameClock,
    ) -> IconRef {
        let index = if self.image.frames == 1 {
            0
        } else if self.image.kind == SkinAnimationKind::Face && self.image.blinking {
            const PERIOD: u64 = 4_000;
            const CLOSE: u64 = 3_850;
            // The old seconds comparison can round the closing instant down by one ulp.
            let closed = |ms: u64| {
                (ms as f64 / 1_000.0).rem_euclid(PERIOD as f64 / 1_000.0) >= CLOSE as f64 / 1_000.0
            };
            let now = clock.steps_until(0, 1, |now| {
                let start = now - now % PERIOD;
                if closed(now) {
                    return start.checked_add(PERIOD);
                }
                let close = start.checked_add(CLOSE)?;
                close.checked_add(u64::from(!closed(close)))
            });
            let blink = f32::from(closed(now));
            (self.image.uv_offset(0.0, blink) * self.image.frames as f32) as u32
        } else {
            let now = clock.steps_until(0, 1, next_scroll);
            self.scroll_index(now)
        };
        let side = self.art.width / self.columns;
        let left = icon.uv[0] + (index % self.columns * side) as u16;
        let top = icon.uv[1] + (index / self.columns * side) as u16;
        icon.uv = [left, top, left + side as u16, top + side as u16];
        icon
    }

    /// The cell a scrolling strip draws at `millis`.
    fn scroll_index(&self, millis: u64) -> u32 {
        let offset = self.image.uv_offset(life_seconds(millis), 0.0);
        (offset * self.image.frames as f32) as u32
    }
}

/// Keep the actor's floating-point frame selection, including at long session times.
fn life_seconds(millis: u64) -> f32 {
    (millis as f64 / 1_000.0) as f32
}

/// Bracket the next frame, then find its first millisecond without copying the actor's playback
/// rate. The count is not wrapped: a short strip can return to its cell within one bracket.
fn next_scroll(now: u64) -> Option<u64> {
    let played = |millis| SkinAnimation::frames_played(life_seconds(millis));
    let current = played(now);
    let mut span = 1;
    while played(now.checked_add(span)?) == current {
        span = span.checked_mul(2)?;
    }
    let mut low = now + span / 2;
    let mut high = now + span;
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if played(mid) == current {
            low = mid;
        } else {
            high = mid;
        }
    }
    Some(high)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// After days of play, rounding leaves some frames shorter than the search's last bracket.
    /// Holding past one would skip it.
    #[test]
    fn a_two_frame_scroll_holds_only_until_its_next_frame_after_days_of_play() {
        let image = SkinAnimation {
            kind: SkinAnimationKind::Body32,
            width: 1,
            height: 2,
            rgba8: Arc::from([255; 8]),
            frames: 2,
            blinking: false,
        };
        let (art, columns) = grid(&image).unwrap();
        let layer = Layer {
            key: String::new(),
            art,
            vertices: Vec::new(),
            image,
            columns,
        };
        let icon = IconRef {
            color_mask: None,
            page: 0,
            uv: [0; 4],
            glint: false,
        };
        let next_frame = |now: u64| {
            let clock = FrameClock::new(now);
            let shown = layer.frame(icon, &clock);
            let change = (now + 1..)
                .find(|&ms| layer.frame(icon, &FrameClock::new(ms)) != shown)
                .unwrap();
            assert!(clock.holds_at(change - 1), "from {now}: early");
            assert!(!clock.holds_at(change), "from {now}: past {change}");
            change
        };
        assert_eq!(next_frame(262_144_010), 262_144_141);
        for start in [0, 262_144_000] {
            for now in start..start + 1_000 {
                next_frame(now);
            }
        }
    }
}
