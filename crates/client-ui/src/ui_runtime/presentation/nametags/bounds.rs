//! Presentation bounds keep off-screen labels out of the shared resource budgets.

use super::super::nametag_atlas::{LineMetrics, line_metrics};
use super::*;
use glam::{Mat4, Quat};

#[cfg(test)]
mod tests;

/// Retains local bounds independently of the shared glyph-layout LRU.
#[derive(Default)]
pub(in crate::ui_runtime::presentation) struct BoundsCache {
    entries: HashMap<u64, CachedBounds>,
    font: Option<assets::FontCatalogIdentity>,
    style: Option<ui::mod_presentation::NametagStyle>,
}

struct CachedBounds {
    lines: Arc<[Arc<str>]>,
    badge: bool,
    annotation: Option<Arc<ui::mod_presentation::Spans>>,
    measured: Option<MeasuredBounds>,
    seen: bool,
    projection: Projection,
    visible: bool,
}

/// Inputs to the clip test that can change independently of local ink bounds.
#[derive(PartialEq)]
struct Projection {
    clip: Mat4,
    rotation: Quat,
    position: Vec3,
    facing: u32,
    sneaking: bool,
}

#[derive(Clone, Copy)]
struct MeasuredBounds {
    rect: [f32; 4],
    scale: f32,
    lift: f32,
}

impl BoundsCache {
    /// Starts candidate selection without discarding unchanged measurements.
    pub(in crate::ui_runtime::presentation) fn begin_frame(&mut self) {
        for entry in self.entries.values_mut() {
            entry.seen = false;
        }
    }

    /// Releases departed candidates and keeps spare buckets proportional to the live set.
    pub(in crate::ui_runtime::presentation) fn finish_frame(&mut self) {
        self.entries.retain(|_, entry| entry.seen);
        if self.entries.capacity() > self.entries.len().saturating_mul(4) {
            self.entries.shrink_to(self.entries.len().saturating_mul(2));
        }
    }

    /// Projects cached local bounds using the current camera and actor pose.
    pub(in crate::ui_runtime::presentation) fn intersects_view(
        &mut self,
        anchor: &NametagAnchor,
        clip_from_world: Mat4,
        rotation: Quat,
        font: &RuntimeFontCatalog,
        layouts: &mut TextLayoutCache,
        style: Option<&ui::mod_presentation::NametagStyle>,
    ) -> bool {
        if self.font != Some(font.identity()) || self.style.as_ref() != style {
            self.entries.clear();
            self.font = Some(font.identity());
            self.style = style.cloned();
        }
        if anchor.lines.is_empty() {
            return false;
        }
        let projection = Projection {
            clip: clip_from_world,
            rotation,
            position: anchor.position,
            facing: anchor.facing,
            sneaking: anchor.sneaking,
        };
        let mut cached = self.entries.get_mut(&anchor.runtime_id).filter(|cached| {
            (Arc::ptr_eq(&cached.lines, &anchor.lines) || cached.lines == anchor.lines)
                && cached.badge == anchor.cinnabar_badge.is_some()
                && cached.annotation == anchor.annotation
        });
        if let Some(entry) = cached.as_deref_mut() {
            entry.seen = true;
            if entry.projection == projection {
                return entry.visible;
            }
        }
        // The first plate contains the ordinary label's unlifted anchor. An on-screen
        // anchor therefore intersects the conservative hull without measuring its text.
        if !anchor.sneaking
            && render_model::visibility_bounds::points_intersect_view(
                clip_from_world,
                [anchor.position],
            )
        {
            return true;
        }
        let project =
            |bounds: MeasuredBounds| bounds.intersects_view(anchor, clip_from_world, rotation);
        if let Some(cached) = cached {
            cached.projection = projection;
            cached.visible = cached.measured.is_none_or(project);
            return cached.visible;
        }
        let measured = measure_bounds(anchor, font, layouts, style);
        let visible = measured.is_none_or(project);
        self.entries.insert(
            anchor.runtime_id,
            CachedBounds {
                lines: Arc::clone(&anchor.lines),
                badge: anchor.cinnabar_badge.is_some(),
                annotation: anchor.annotation.clone(),
                measured,
                seen: true,
                projection,
                visible,
            },
        );
        visible
    }
}

/// Measures local ink, plates and extensions under every admitted line prefix.
fn measure_bounds(
    anchor: &NametagAnchor,
    font: &RuntimeFontCatalog,
    layouts: &mut TextLayoutCache,
    style: Option<&ui::mod_presentation::NametagStyle>,
) -> Option<MeasuredBounds> {
    let name = line_metrics(&anchor.lines[0], font, layouts)?;
    let mut runs: Vec<LineMetrics> = Vec::new();
    let mut counter_width = 0.0;
    let mut gap = 0.0;
    if let Some(spans) = &anchor.annotation {
        for text in spans.texts() {
            let metrics = line_metrics(text, font, layouts)?;
            counter_width += metrics.width_px;
            runs.push(metrics);
        }
        let space = line_metrics(" ", font, layouts)?;
        gap = space.width_px;
    }
    let separate = anchor
        .annotation
        .as_deref()
        .is_some_and(super::annotation::separate);
    let before = anchor
        .annotation
        .as_deref()
        .is_some_and(super::annotation::before);
    let inline_width = if anchor.annotation.is_some() && !separate {
        counter_width + gap
    } else {
        0.0
    };
    let badge_size = if anchor.cinnabar_badge.is_some() {
        (name.ink_y_px[1] - name.ink_y_px[0]).max(0.0)
    } else {
        0.0
    };
    let badge_width = if badge_size > 0.0 {
        badge_size + 1.0
    } else {
        0.0
    };
    let first_width = name.width_px + badge_width + inline_width;
    let name_start = usize::from(separate && before);
    let mut widest = first_width;
    let mut bounds = Bounds { rect: None, style };
    for (index, text) in anchor.lines.iter().enumerate() {
        let other;
        let metrics = if index == 0 {
            &name
        } else {
            other = line_metrics(text, font, layouts)?;
            &other
        };
        let width = if index == 0 {
            first_width
        } else {
            metrics.width_px
        };
        let left = nametag_line_left(width)
            + if index == 0 {
                badge_width + if before { inline_width } else { 0.0 }
            } else {
                0.0
            };
        let top = (index + name_start) as f32 * NAMETAG_LINE_PITCH_PX;
        bounds.include(metrics.rect, [left, top], true);
        widest = widest.max(width);
    }
    if anchor.annotation.is_some() {
        let (mut left, index) = if separate {
            (
                nametag_line_left(counter_width),
                if before { 0 } else { anchor.lines.len() },
            )
        } else {
            (
                nametag_line_left(first_width)
                    + if before {
                        0.0
                    } else {
                        badge_width + name.width_px + gap
                    },
                0,
            )
        };
        let top = index as f32 * NAMETAG_LINE_PITCH_PX;
        for run in runs {
            bounds.include(run.rect, [left, top], true);
            left += run.width_px;
        }
        if separate {
            widest = widest.max(counter_width);
        }
    }
    bounds.include(
        nametag_background(widest, anchor.lines.len() + usize::from(separate)),
        [0.0; 2],
        false,
    );
    if badge_size > 0.0 {
        let left = nametag_line_left(first_width)
            + if before && !separate {
                inline_width
            } else {
                0.0
            };
        bounds.include(
            [0.0, name.ink_y_px[0], badge_size, name.ink_y_px[1]],
            [left, name_start as f32 * NAMETAG_LINE_PITCH_PX],
            true,
        );
    }
    let scale = style.map_or(1.0, |style| style.scale);
    let lift = EXTRA_LINE_LIFT
        * (anchor.lines.len() + usize::from(separate)).saturating_sub(1) as f32
        * scale;
    Some(MeasuredBounds {
        rect: bounds.rect?,
        scale,
        lift,
    })
}

impl MeasuredBounds {
    /// Applies live sneak placement and projects the complete range of possible line lifts, plus
    /// the camera-aligned plane a turned tag uses when only one of its rows is drawn.
    fn intersects_view(self, anchor: &NametagAnchor, clip: Mat4, rotation: Quat) -> bool {
        let mut rect = self.rect;
        if anchor.sneaking {
            let drop = SNEAK_LABEL_DROP / render_model::NAMETAG_BLOCKS_PER_FONT_PIXEL * self.scale;
            rect[1] += drop;
            rect[3] += drop;
        }
        // A turned multiline label needs two sets of billboard axes plus its flat fallback.
        // Behind the eye, first test a box enclosing both orientations and every line lift.
        // Depth alone cannot reject a tilted plate, or an orthographic camera's label.
        if anchor.facing != 0 && anchor.view_depth < 0.0 && rotation.is_normalized() {
            let [left, top, right, bottom] = rect.map(f32::abs);
            let reach =
                (left.max(right) + top.max(bottom)) * render_model::NAMETAG_BLOCKS_PER_FONT_PIXEL;
            // Twice the sum covers rounding of the separate lift and corner translations.
            let radius = Vec3::splat(2.0 * (reach + self.lift.abs()));
            if !render_model::visibility_bounds::box_intersects_view(
                clip,
                (anchor.position - radius).to_array(),
                (anchor.position + radius).to_array(),
            ) {
                return false;
            }
        }
        let record = NametagRecord {
            anchor: anchor.position.to_array(),
            facing: anchor.facing,
            rect,
            ..Default::default()
        };
        let Some(base) = record.world_corners(rotation) else {
            return true;
        };
        if self.lift == 0.0 {
            return render_model::visibility_bounds::points_intersect_view(
                clip,
                base.map(Vec3::from_array),
            );
        }
        let Some(lifted) = (NametagRecord {
            line_lift: self.lift,
            ..record
        })
        .world_corners(rotation) else {
            return true;
        };
        let points: [Vec3; 8] = std::array::from_fn(|index| {
            Vec3::from_array(if index < 4 {
                base[index]
            } else {
                lifted[index - 4]
            })
        });
        if render_model::visibility_bounds::points_intersect_view(clip, points) {
            return true;
        }
        anchor.facing != 0
            && NametagRecord {
                facing: 0,
                ..record
            }
            .world_corners(rotation)
            .is_none_or(|corners| {
                render_model::visibility_bounds::points_intersect_view(
                    clip,
                    corners.map(Vec3::from_array),
                )
            })
    }
}

struct Bounds<'a> {
    rect: Option<[f32; 4]>,
    style: Option<&'a ui::mod_presentation::NametagStyle>,
}

impl Bounds<'_> {
    /// Includes a scaled quad and every cosmetic extension that can paint outside it.
    fn include(&mut self, rect: [f32; 4], [x, y]: [f32; 2], text: bool) {
        let scale = self.style.map_or(1.0, |style| style.scale);
        let mut rect = [
            (rect[0] + x) * scale,
            (rect[1] + y) * scale,
            (rect[2] + x) * scale,
            (rect[3] + y) * scale,
        ];
        if let Some(style) = self.style {
            if text && style.shadow {
                rect[2] += scale;
                rect[3] += scale;
            } else if !text && style.border_color.is_some() {
                let width = style.border_width * scale;
                rect = [
                    rect[0] - width,
                    rect[1] - width,
                    rect[2] + width,
                    rect[3] + width,
                ];
            }
        }
        self.rect = Some(self.rect.map_or(rect, |old| {
            [
                old[0].min(rect[0]),
                old[1].min(rect[1]),
                old[2].max(rect[2]),
                old[3].max(rect[3]),
            ]
        }));
    }
}
