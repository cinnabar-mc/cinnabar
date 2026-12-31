//! World-space actor name tags: billboards of backing plates and rasterized text,
//! laid out in font pixels as the vanilla name-tag renderer does.
use std::{ops::Range, sync::Arc};

/// Java label scale in blocks per font design pixel; debug text shares this scale.
pub const NAMETAG_BLOCKS_PER_FONT_PIXEL: f32 = 1.6 * (1.0 / 60.0);
/// Atlas coverage must exceed this value before label opacity is applied.
pub const NAMETAG_ALPHA_CUTOFF: f32 = 0.1;
/// Opacity for depth-tested sneaking text.
pub const NAMETAG_DIM_TEXT_ALPHA: f32 = 32.0 / 255.0;
pub const NAMETAG_TEXT_REVERSE_Z_BIAS: i32 = 32;
/// Side of the square RGBA8 text atlas.
pub const NAMETAG_ATLAS_SIDE: u32 = 2048;
/// Most plate and text quads drawn in one frame.
pub const MAX_NAMETAG_RECORDS: usize = 1024;
/// Font-pixel distance between stacked lines, shared with debug text.
pub const NAMETAG_LINE_PITCH_PX: f32 = 10.0;
/// Background margin left, right and above a line's centred text, in font pixels.
const NAMETAG_BACKGROUND_PADDING_PX: f32 = 1.0;

/// Left edge of a centred line, rounding fractional widths up before halving with integer truncation.
#[must_use]
pub fn nametag_line_left(width_px: f32) -> f32 {
    -((width_px.ceil() as u32 / 2) as f32)
}

/// One `[x0, y0, x1, y1]` background per line, each padded around its own centred width and
/// stacked edge to edge. A lone line under two font pixels wide gets none.
pub fn nametag_line_backgrounds(
    widths_px: impl ExactSizeIterator<Item = f32>,
) -> impl Iterator<Item = [f32; 4]> {
    let multiline = widths_px.len() > 1;
    widths_px.enumerate().filter_map(move |(index, width)| {
        let half = -nametag_line_left(width);
        let top = NAMETAG_LINE_PITCH_PX * index as f32 - NAMETAG_BACKGROUND_PADDING_PX;
        (multiline || half > 0.0).then_some([
            -(half + NAMETAG_BACKGROUND_PADDING_PX),
            top,
            half + NAMETAG_BACKGROUND_PADDING_PX,
            top + NAMETAG_LINE_PITCH_PX,
        ])
    })
}

/// One actor plate spanning every row, including blank spacer rows.
#[must_use]
pub fn nametag_background(widest_px: f32, rows: usize) -> [f32; 4] {
    let edge = -nametag_line_left(widest_px) + NAMETAG_BACKGROUND_PADDING_PX;
    [
        -edge,
        -NAMETAG_BACKGROUND_PADDING_PX,
        edge,
        8.0 + NAMETAG_LINE_PITCH_PX * rows.saturating_sub(1) as f32,
    ]
}

/// The `text` value of a mod annotation glyph: drawn as any glyph, but nametag styles keep
/// its own colour.
pub const NAMETAG_ANNOTATION_TEXT: u32 = 2;

/// One quad of a tag as the GPU reads it: a plate when `uv[2] < 0`, else a text line.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct NametagRecord {
    /// World point the tag's font-pixel origin hangs at.
    pub anchor: [f32; 3],
    /// Nonzero for glyphs, which write depth only in the tested pass; 0 for a backing plate and
    /// for shadows that must not write it. Mod annotation glyphs use [`NAMETAG_ANNOTATION_TEXT`].
    pub text: u32,
    /// `[x0, y0, x1, y1]` in font pixels; +x is the viewer's right, +y is down.
    pub rect: [f32; 4],
    /// Normalized atlas rect `[u0, v0, u1, v1]`; `u1 < 0` draws the flat colour.
    pub uv: [f32; 4],
    /// Straight-alpha RGBA multiplier.
    pub color: [f32; 4],
    /// Multiline world-Y translation, independent of the camera rotation.
    pub line_lift: f32,
    /// Nonzero when this quad tests world depth; tested glyphs also write depth.
    pub depth_tested: u32,
    /// Actor identity retained for local-player cosmetic styling; unused by the shader.
    pub runtime_id: u64,
    /// What 32-bit rounding took from `anchor`, for drawing only.
    pub anchor_remainder: [f32; 3],
    /// Packed billboard angles for multiline text, or zero for camera-aligned labels.
    pub facing: u32,
    /// World displacement per tick and the partial tick sampled by `anchor`.
    pub anchor_motion: [f32; 4],
}

/// Bedrock's cubic angle approximation, shared with primitive text.
pub const TEXT_ACOS_LINEAR: f32 = 0.87266463;
pub const TEXT_ACOS_CUBIC: f32 = -0.698_131_7;
pub const TEXT_HORIZONTAL_ZERO: f32 = 0.0001;

impl NametagRecord {
    /// Face the eye from the unlifted anchor, using the same angles as primitive text.
    /// Store signed fractions of pi in the existing spare word of each GPU record.
    #[must_use]
    pub fn billboard_facing(direction: glam::Vec3) -> u32 {
        use std::f32::consts::{FRAC_PI_2, PI};
        let length = direction.length();
        if !length.is_finite() || length == 0.0 {
            return 0;
        }
        let nonzero = |v| if v == 0.0 { TEXT_HORIZONTAL_ZERO } else { v };
        let horizontal = glam::Vec2::new(nonzero(direction.x), nonzero(direction.z)).normalize();
        let acos = |t: f32| TEXT_ACOS_CUBIC * t * t * t - TEXT_ACOS_LINEAR * t + FRAC_PI_2;
        let yaw = acos(-horizontal.y) * -horizontal.x.signum();
        let dot = glam::Vec2::new(direction.x, direction.z).dot(horizontal) / length;
        let pitch = acos(dot) * direction.y.signum();
        let pack = |v: f32| (v * (i16::MAX as f32 / PI)).round() as i16 as u16 as u32;
        // Reserve zero for ordinary screen-aligned names.
        (pack(yaw) | (pack(pitch) << 16)).max(1)
    }

    /// Whether this record tests depth on a plane tilted away from the camera's. Coplanar quads
    /// there interpolate slightly different depths, so one that writes depth can reject the next.
    #[must_use]
    pub fn tilted_depth(&self) -> bool {
        self.depth_tested != 0 && self.facing != 0
    }

    /// This glyph's drop shadow, `offset` font pixels right and down. It keeps the glyph's depth
    /// state, except that a [tilted](Self::tilted_depth) shadow never writes depth.
    #[must_use]
    pub fn shadow(&self, offset: f32) -> Self {
        Self {
            rect: self.rect.map(|edge| edge + offset),
            color: [0., 0., 0., self.color[3] * 0.8],
            text: if self.tilted_depth() { 0 } else { self.text },
            ..*self
        }
    }

    /// Evaluates a software label fragment, rejecting low atlas coverage before color opacity.
    /// Flat plates ignore the supplied texel; sampled RGB is already in the desired color space.
    /// Fully transparent cosmetic fragments leave both scene color and alpha untouched.
    #[must_use]
    pub fn fragment_color(&self, texel: [f32; 4]) -> Option<[f32; 4]> {
        let texel = if self.uv[2] < 0.0 { [1.0; 4] } else { texel };
        if texel[3] <= NAMETAG_ALPHA_CUTOFF {
            return None;
        }
        let color = std::array::from_fn(|channel| self.color[channel] * texel[channel]);
        (color[3] > 0.0).then_some(color)
    }

    /// Builds the world quad from the camera's world rotation, as in the shader.
    /// Multiline actors supply their own axes. Other labels follow the camera.
    /// Returns `None` for non-finite geometry or a camera rotation that is not normalized.
    #[must_use]
    pub fn world_corners(&self, camera_rotation: glam::Quat) -> Option<[[f32; 3]; 4]> {
        use glam::Vec3;
        let anchor = Vec3::from_array(self.anchor);
        if !anchor.is_finite() || !camera_rotation.is_finite() || !camera_rotation.is_normalized() {
            return None;
        }
        let (right, up) = if self.facing == 0 {
            (camera_rotation * Vec3::X, camera_rotation * Vec3::Y)
        } else {
            let angle = |word: u32| word as i16 as f32 * (std::f32::consts::PI / i16::MAX as f32);
            let (sy, cy) = angle(self.facing).sin_cos();
            let (sp, cp) = angle(self.facing >> 16).sin_cos();
            (Vec3::new(-cy, 0.0, sy), Vec3::new(sy * sp, cp, cy * sp))
        };
        let [x0, y0, x1, y1] = self.rect;
        let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x, y]| {
            (anchor
                + Vec3::Y * self.line_lift
                + (right * x - up * y) * NAMETAG_BLOCKS_PER_FONT_PIXEL)
                .to_array()
        });
        corners
            .iter()
            .flatten()
            .all(|value| value.is_finite())
            .then_some(corners)
    }
}

/// Immutable pixels for one non-overlapping atlas cell.
#[derive(Clone, Debug, PartialEq)]
pub struct NametagAtlasRect {
    /// Atlas x, y, width and height in texels.
    pub cell: [u32; 4],
    pub rgba8: Arc<[u8]>,
}

impl NametagAtlasRect {
    /// Returns changed cells, including updates missed between render extractions.
    pub fn updates<'a>(
        current: &'a [Self],
        previous: &'a [Self],
    ) -> impl Iterator<Item = &'a Self> {
        current
            .iter()
            .enumerate()
            .filter_map(move |(index, rectangle)| {
                let unchanged = previous.get(index).is_some_and(|old| {
                    old.cell == rectangle.cell && Arc::ptr_eq(&old.rgba8, &rectangle.rgba8)
                });
                (!unchanged).then_some(rectangle)
            })
    }
}

/// This frame's complete labels in draw order, with depth selection on each record.
#[derive(Clone, Debug, Default)]
pub struct NametagScene {
    pub records: Vec<NametagRecord>,
    /// Whole-label boundaries and admission priority, independent of draw order.
    pub labels: Vec<NametagLabel>,
    /// All live cells, sharing unchanged pixels across publications.
    pub atlas: Arc<[NametagAtlasRect]>,
    /// Advances whenever `atlas` changes, so one source's equal revisions hold equal cells.
    pub atlas_revision: u64,
}

impl PartialEq for NametagScene {
    /// Compares the atlas by revision, never walking its cells.
    fn eq(&self, other: &Self) -> bool {
        let Self {
            records,
            labels,
            atlas: _,
            atlas_revision,
        } = self;
        *atlas_revision == other.atlas_revision
            && *records == other.records
            && *labels == other.labels
    }
}

/// A complete label's contiguous records and unlifted camera depth.
#[derive(Clone, Debug, PartialEq)]
pub struct NametagLabel {
    pub records: Range<usize>,
    pub view_depth: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{EulerRot, Quat, Vec3};

    /// A steady frame costs one revision comparison however many cells the atlas holds.
    #[test]
    fn scenes_compare_the_atlas_revision_and_not_its_cells() {
        let scene = |cells: usize, atlas_revision| NametagScene {
            atlas: vec![
                NametagAtlasRect {
                    cell: [0, 0, 1, 1],
                    rgba8: Arc::from([0; 4]),
                };
                cells
            ]
            .into(),
            atlas_revision,
            ..Default::default()
        };
        assert_eq!(scene(1, 7), scene(2, 7));
        assert_ne!(scene(1, 7), scene(1, 8));
        let record = NametagScene {
            records: vec![NametagRecord::default()],
            ..scene(1, 7)
        };
        assert_ne!(record, scene(1, 7));
        let label = NametagScene {
            labels: vec![NametagLabel {
                records: 0..0,
                view_depth: 1.0,
            }],
            ..scene(1, 7)
        };
        assert_ne!(label, scene(1, 7));
    }

    #[test]
    fn multiline_facing_uses_the_eye_before_lift_and_keeps_vertical_views_finite() {
        for eye in [
            Vec3::X,
            -Vec3::X,
            Vec3::Y,
            -Vec3::Y,
            Vec3::Z,
            -Vec3::Z,
            Vec3::new(1., 1., 2.),
        ] {
            let record = NametagRecord {
                rect: [-10., -1., 10., 18.],
                facing: NametagRecord::billboard_facing(eye),
                line_lift: 0.125,
                ..Default::default()
            };
            assert_ne!(record.facing, 0);
            let corners = record.world_corners(Quat::IDENTITY).unwrap();
            assert_eq!(
                Some(corners),
                record.world_corners(Quat::from_rotation_x(0.5))
            );
            let [a, b, _, d] = corners.map(Vec3::from_array);
            let normal = (b - a).cross(a - d).normalize();
            // The cubic approximation is exact on axes but differs from acos off axis.
            let expected = if eye == Vec3::new(1., 1., 2.) {
                Vec3::new(0.2782, 0.2407, 0.9299)
            } else {
                eye
            };
            assert!(normal.abs_diff_eq(expected, 0.001), "{eye:?} {normal:?}");
        }
        assert_eq!(NametagRecord::billboard_facing(Vec3::ZERO), 0);
    }

    #[test]
    fn tag_plane_matches_the_camera_at_center_and_frustum_edges() {
        let record = NametagRecord {
            rect: [-20.0, -5.0, 20.0, 5.0],
            line_lift: 0.25,
            ..Default::default()
        };
        let eye = Vec3::new(3.0, 2.0, -1.0);
        let edge = (std::f32::consts::FRAC_PI_4).tan() * 0.95;
        for camera_rotation in [
            Quat::IDENTITY,
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Quat::from_rotation_y(std::f32::consts::PI),
            Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            Quat::from_euler(EulerRot::YXZ, 0.7, -0.4, 0.3),
            Quat::from_euler(EulerRot::YXZ, -2.1, 1.2, -0.6),
        ] {
            let forward = camera_rotation * Vec3::NEG_Z;
            for depth in [1.0, 8.0] {
                for offset in [
                    Vec3::NEG_Z,
                    Vec3::new(edge, 0.0, -1.0),
                    Vec3::new(-edge, edge, -1.0),
                    Vec3::new(edge, -edge, -1.0),
                ] {
                    let tag = NametagRecord {
                        anchor: (eye + camera_rotation * (offset * depth)).to_array(),
                        ..record
                    };
                    let corners = tag
                        .world_corners(camera_rotation)
                        .unwrap()
                        .map(Vec3::from_array);
                    let right = corners[1] - corners[0];
                    let down = corners[3] - corners[0];
                    let normal = right.cross(down).normalize();
                    assert!(
                        (normal - forward).length() < 1e-5,
                        "rotation {camera_rotation:?}, offset {offset:?}, depth {depth}: normal {normal:?}"
                    );
                    for corner in corners {
                        assert!((corner - corners[0]).dot(forward).abs() < 1e-5);
                    }
                    assert!((right.normalize() - camera_rotation * Vec3::X).length() < 1e-5);
                    assert!((down.normalize() + camera_rotation * Vec3::Y).length() < 1e-5);
                }
            }
        }
    }

    #[test]
    fn screen_alignment_rejects_invalid_geometry_and_camera_rotations() {
        let record = NametagRecord {
            rect: [0.0, 0.0, 1.0, 1.0],
            ..Default::default()
        };
        // A tag at the camera position still has a defined screen-aligned plane.
        assert!(record.world_corners(Quat::IDENTITY).is_some());
        for rotation in [
            Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
            Quat::from_xyzw(0.0, 0.0, 0.0, 2.0),
            Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0),
            Quat::from_xyzw(0.0, f32::INFINITY, 0.0, 1.0),
        ] {
            assert!(record.world_corners(rotation).is_none());
        }
        for invalid in [
            NametagRecord {
                anchor: [f32::NAN; 3],
                ..record
            },
            NametagRecord {
                rect: [f32::INFINITY; 4],
                ..record
            },
            NametagRecord {
                line_lift: f32::NAN,
                ..record
            },
        ] {
            assert!(invalid.world_corners(Quat::IDENTITY).is_none());
        }
    }

    #[test]
    fn transparent_cosmetics_discard_without_rejecting_faint_visible_fragments() {
        for uv in [[0., 0., -1., -1.], [0., 0., 1., 1.]] {
            let invisible = NametagRecord {
                uv,
                color: [0.; 4],
                ..Default::default()
            };
            assert_eq!(invisible.fragment_color([1.; 4]), None);
            let faint = NametagRecord {
                color: [0., 0., 0., 0.01],
                ..invisible
            };
            assert_eq!(faint.fragment_color([1.; 4]), Some(faint.color));
        }
    }

    /// A short second line gets its own narrow background, not a slab sized to the widest line.
    #[test]
    fn each_line_gets_its_own_background_stacked_without_overlap() {
        let backgrounds: Vec<_> = nametag_line_backgrounds([41.0, 12.0].into_iter()).collect();
        assert_eq!(
            backgrounds,
            [[-21.0, -1.0, 21.0, 9.0], [-7.0, 9.0, 7.0, 19.0]]
        );
        assert_eq!(backgrounds[0][3], backgrounds[1][1]);
    }

    #[test]
    fn single_line_background_keeps_its_padded_half_width() {
        let single: Vec<_> = nametag_line_backgrounds([41.0].into_iter()).collect();
        assert_eq!(single, [[-21.0, -1.0, 21.0, 9.0]]);
        assert_eq!(nametag_line_backgrounds([1.0].into_iter()).count(), 0);
        assert_eq!(nametag_line_backgrounds([1.0, 1.0].into_iter()).count(), 2);
    }

    #[test]
    fn fractional_line_widths_keep_the_full_right_padding() {
        for width in [2.5, 3.5, 40.5, 41.5] {
            let plate = nametag_background(width, 1);
            let left = nametag_line_left(width);
            assert_eq!(plate[0], left - 1.0);
            assert!(plate[2] >= left + width);
            assert!(plate[2] - (left + width) >= 0.5);
        }
    }

    #[test]
    fn java_label_scale_and_plate_bounds_match_the_font_pixel_contract() {
        let record = NametagRecord {
            rect: [0.0, 0.0, 1.0, 1.0],
            ..Default::default()
        };
        let corners = record
            .world_corners(Quat::IDENTITY)
            .unwrap()
            .map(Vec3::from_array);
        assert_eq!(corners[1] - corners[0], Vec3::new(0.026_666_67, 0.0, 0.0));
        assert_eq!(corners[3] - corners[0], Vec3::new(0.0, -0.026_666_67, 0.0));
        assert_eq!(nametag_background(41.0, 2), [-21.0, -1.0, 21.0, 18.0]);
        assert_eq!(nametag_background(1.0, 1), [-1.0, -1.0, 1.0, 8.0]);
    }
}
