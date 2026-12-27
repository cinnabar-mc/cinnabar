use std::sync::OnceLock;

use render_model::ActorVertex;

use super::{
    HEAD_PIVOT, PLAYER_EYE_HEIGHT, PLAYER_MODEL_SCALE, PREVIEW_FEET_Y, PREVIEW_HEIGHT,
    PREVIEW_PIXELS_PER_BLOCK, PREVIEW_WIDTH, SHOULDER_PIVOTS, bob_degrees, model::ArmPose,
};

/// A fixed orbit envelope prevents pointer look and idle sway from resizing the character.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::ui_runtime::presentation) struct OrbitBounds {
    radius: f32,
    low: f32,
    high: f32,
    companion: Option<Companion>,
    depth: f32,
}

#[derive(Clone, Copy, PartialEq)]
struct Companion {
    radius: f32,
    floor: f32,
    height: f32,
}

impl Companion {
    /// Leaves two model pixels between the two full turns.
    fn distance(self, player_radius: f32) -> f32 {
        player_radius + 2.0 / 16.0 + self.radius
    }
}

/// The classic inventory's renderer sits 14 GUI pixels above its panel centre.
pub(super) fn inventory_panel(control: [f32; 4], pixel: f32) -> [f32; 4] {
    let [left, top, right, bottom] = control;
    if (right - left - 30.0 * pixel).abs() > 1.0 || (bottom - top - 30.0 * pixel).abs() > 1.0 {
        return control;
    }
    let x = (left + right) * 0.5;
    let y = (top + bottom) * 0.5 + 14.0 * pixel;
    [
        x - 26.0 * pixel,
        y - 35.0 * pixel,
        x + 26.0 * pixel,
        y + 35.0 * pixel,
    ]
}

/// Maximum projection of two perpendicular extents across the live renderer's pointer range.
fn live_extent(axis: f32, depth: f32) -> f32 {
    let (sin, cos) = (std::f32::consts::FRAC_PI_2 * super::POINTER_ANGLE_FACTOR)
        .to_radians()
        .sin_cos();
    if depth * cos > axis * sin {
        axis * cos + depth * sin
    } else {
        axis.hypot(depth)
    }
}

impl OrbitBounds {
    /// Fits the posed body and its animated layers over their full idle sway.
    pub(super) fn new<'a>(
        vertices: impl IntoIterator<Item = &'a ActorVertex>,
        arm_pose: ArmPose,
    ) -> Self {
        let mut bounds = Self {
            radius: 0.0,
            low: f32::INFINITY,
            high: f32::NEG_INFINITY,
            companion: None,
            depth: 0.0,
        };
        let bob = bob_degrees(0.0).to_radians();
        for vertex in vertices {
            let [x, y, z] = arm_pose.position(*vertex);
            match vertex.part {
                0 => {
                    let radius = ((x - HEAD_PIVOT[0]).powi(2)
                        + (y - HEAD_PIVOT[1]).powi(2)
                        + (z - HEAD_PIVOT[2]).powi(2))
                    .sqrt();
                    bounds.radius = bounds.radius.max(radius);
                    bounds.low = bounds.low.min(HEAD_PIVOT[1] - radius);
                    bounds.high = bounds.high.max(HEAD_PIVOT[1] + radius);
                }
                2 | 3 => {
                    let pivot = SHOULDER_PIVOTS[(vertex.part - 2) as usize];
                    let (low, high) = if vertex.part == 2 {
                        (-bob, 0.0)
                    } else {
                        (0.0, bob)
                    };
                    let (dx, dy) = (x - pivot[0], y - pivot[1]);
                    let x_extreme = (-dy).atan2(dx);
                    let y_extreme = dx.atan2(dy);
                    for angle in [
                        low,
                        high,
                        x_extreme - std::f32::consts::PI,
                        x_extreme,
                        x_extreme + std::f32::consts::PI,
                        y_extreme - std::f32::consts::PI,
                        y_extreme,
                        y_extreme + std::f32::consts::PI,
                    ] {
                        if angle >= low && angle <= high {
                            let (sin, cos) = angle.sin_cos();
                            bounds.include([
                                pivot[0] + dx * cos - dy * sin,
                                pivot[1] + dx * sin + dy * cos,
                                z,
                            ]);
                        }
                    }
                }
                _ => bounds.include(vertex.position),
            }
        }
        bounds
    }

    fn include(&mut self, [x, y, z]: [f32; 3]) {
        self.radius = self.radius.max(x.hypot(z));
        self.low = self.low.min(y);
        self.high = self.high.max(y);
    }

    pub(super) fn with_static_geometry(mut self, vertices: &[ActorVertex]) -> Self {
        for vertex in vertices {
            self.include(vertex.position);
        }
        self
    }

    /// Keeps a follower's ground and turning envelope separate from worn geometry.
    pub(super) fn with_cosmetic(mut self, item: cosmetics::Item) -> Self {
        let rig = render_model::hats::rig(item);
        let Some(controller) = rig.companion() else {
            return self.with_static_geometry(&rig.rest_vertices);
        };
        let mut bounds =
            Self::new(&[], ArmPose::default()).with_static_geometry(&rig.rest_vertices);
        let floor = bounds.low;
        for section in controller.clearance() {
            let [x, z] = section.centre;
            bounds.radius = bounds.radius.max(x.hypot(z) + section.radius);
            bounds.high = bounds.high.max(section.top);
        }
        self.low = self.low.min(0.0);
        self.companion = Some(Companion {
            radius: bounds.radius,
            floor,
            height: bounds.high - floor,
        });
        self
    }

    /// Extends the resting silhouette across a whole swing and the live renderer's limited yaw.
    pub(in crate::ui_runtime::presentation) fn with_actor(
        mut self,
        geometry: &render_model::ActorRigGeometry,
        parts: [Option<usize>; 6],
        scale: f32,
        lying: bool,
    ) -> Self {
        let mut depth = self.radius;
        for (part, index) in parts.into_iter().enumerate() {
            let Some(index) = index else { continue };
            let Some((low, high)) = geometry.bone_bounds(index) else {
                continue;
            };
            let [x, y, z] = geometry.bone_pivots[index];
            let extent = glam::Vec3::from(low)
                .abs()
                .max(glam::Vec3::from(high).abs());
            if part == 0 {
                let radius = extent.length();
                self.radius = self.radius.max((x.hypot(z) + radius) * scale);
                self.high = self.high.max((y + radius) * scale);
                continue;
            }
            let side = (x + low[0]).abs().max((x + high[0]).abs());
            let swing = extent.y.hypot(extent.z);
            let reach = z.abs() + if part == 1 { extent.z } else { swing };
            self.radius = self.radius.max(live_extent(side, reach) * scale);
            self.high = self
                .high
                .max((y + if part == 1 { high[1] } else { swing }) * scale);
            self.low = self.low.min((y - swing) * scale);
            depth = depth.max(side.hypot(reach) * scale);
        }
        if lying {
            let length = self.high.hypot(depth);
            self.radius = live_extent(self.radius, length);
            self.low = -length;
            self.high = length + super::HUD_SWIM_OFFSET / PLAYER_MODEL_SCALE;
            depth = length;
        }
        self.depth = depth;
        self
    }

    /// The inventory's resting foot line stays fixed through pointer pitch and yaw.
    pub(super) fn inventory_frame(self, panel: [f32; 4], native: [f32; 4]) -> [f32; 4] {
        let Some(pet) = self.companion else {
            return native;
        };
        let left = self.radius * PLAYER_MODEL_SCALE;
        let right = (pet.distance(self.radius) + pet.radius) * PLAYER_MODEL_SCALE;
        let depth = self.depth.max(self.radius).max(pet.radius) * PLAYER_MODEL_SCALE;
        let eye = PLAYER_EYE_HEIGHT;
        let high = eye + live_extent(self.high.max(pet.height) * PLAYER_MODEL_SCALE - eye, depth);
        let low = eye - live_extent(eye - self.low * PLAYER_MODEL_SCALE, depth);
        let native_scale = (native[2] - native[0]) / PREVIEW_WIDTH as f32;
        let block = (native_scale * PREVIEW_PIXELS_PER_BLOCK)
            .min((panel[2] - panel[0]) / (left + right))
            .min((panel[3] - panel[1]) / (high - low));
        let scale = block / PREVIEW_PIXELS_PER_BLOCK;
        let centre = (panel[0] + panel[2] - (right - left) * block) * 0.5;
        let feet = (native[1] + PREVIEW_FEET_Y * native_scale)
            .min(panel[3] + low * block)
            .max(panel[1] + high * block);
        let x = centre - PREVIEW_WIDTH as f32 * 0.5 * scale;
        let y = feet - PREVIEW_FEET_Y * scale;
        [
            x,
            y,
            x + PREVIEW_WIDTH as f32 * scale,
            y + PREVIEW_HEIGHT as f32 * scale,
        ]
    }

    /// Reports whether a second, independent silhouette shares the control.
    pub(super) fn has_companion(self) -> bool {
        self.companion.is_some()
    }

    /// Cancels body yaw only for the translation, preserving the companion's own turn.
    pub(in crate::ui_runtime::presentation) fn companion_offset(
        self,
        view: super::PreviewView,
    ) -> Option<glam::Vec3> {
        let pet = self.companion?;
        let [yaw, ..] = view.angles();
        Some(
            super::rotate_y(
                [pet.distance(self.radius), -pet.floor, 0.0],
                -yaw.to_radians(),
                [0.0; 3],
            )
            .into(),
        )
    }

    /// Includes all corners of an attachment's worker-prepared motion envelope.
    pub(super) fn with_box(mut self, [min, max]: [[f32; 3]; 2]) -> Self {
        for x in [min[0], max[0]] {
            for y in [min[1], max[1]] {
                for z in [min[2], max[2]] {
                    self.include([x, y, z]);
                }
            }
        }
        self
    }

    /// Fits the full turn at a uniform scale and aligns its lower edge to the control.
    pub(super) fn frame(self, control: [f32; 4], tilt: f32) -> [f32; 4] {
        let (sin, cos) = tilt.to_radians().sin_cos();
        let radius = self.radius * PLAYER_MODEL_SCALE;
        let right = self.companion.map_or(radius, |pet| {
            (pet.distance(self.radius) + pet.radius) * PLAYER_MODEL_SCALE
        });
        let depth = self
            .companion
            .map_or(radius, |pet| radius.max(pet.radius * PLAYER_MODEL_SCALE));
        let high = self
            .companion
            .map_or(self.high, |pet| self.high.max(pet.height));
        let endpoints = [self.low, high]
            .map(|y| PLAYER_EYE_HEIGHT + (y * PLAYER_MODEL_SCALE - PLAYER_EYE_HEIGHT) * cos);
        let low = endpoints[0].min(endpoints[1]) - depth * sin.abs();
        let high = endpoints[0].max(endpoints[1]) + depth * sin.abs();
        let projected = [
            PREVIEW_WIDTH as f32 * 0.5 - radius * PREVIEW_PIXELS_PER_BLOCK,
            PREVIEW_FEET_Y - high * PREVIEW_PIXELS_PER_BLOCK,
            PREVIEW_WIDTH as f32 * 0.5 + right * PREVIEW_PIXELS_PER_BLOCK,
            PREVIEW_FEET_Y - low * PREVIEW_PIXELS_PER_BLOCK,
        ];
        let scale = ((control[2] - control[0]) / (projected[2] - projected[0]))
            .min((control[3] - control[1]) / (projected[3] - projected[1]));
        let left = (control[0] + control[2]) * 0.5
            - (PREVIEW_WIDTH as f32 * 0.5 + (right - radius) * PREVIEW_PIXELS_PER_BLOCK * 0.5)
                * scale;
        let top = control[3] - projected[3] * scale;
        [
            left,
            top,
            left + PREVIEW_WIDTH as f32 * scale,
            top + PREVIEW_HEIGHT as f32 * scale,
        ]
    }
}

pub(super) fn standard() -> OrbitBounds {
    static BOUNDS: OnceLock<OrbitBounds> = OnceLock::new();
    *BOUNDS.get_or_init(|| {
        let mut vertices = render_model::standard_biped_vertices();
        vertices.extend(render_model::standard_biped_overlay_vertices());
        OrbitBounds::new(&vertices, ArmPose::default())
    })
}

pub(super) fn head_origin(frame: [f32; 4], tilt: f32) -> [f32; 2] {
    let scale = (frame[2] - frame[0]) / PREVIEW_WIDTH as f32;
    let y = PLAYER_EYE_HEIGHT
        + (HEAD_PIVOT[1] * PLAYER_MODEL_SCALE - PLAYER_EYE_HEIGHT) * tilt.to_radians().cos();
    [
        (frame[0] + frame[2]) * 0.5,
        frame[1] + (PREVIEW_FEET_Y - y * PREVIEW_PIXELS_PER_BLOCK) * scale,
    ]
}
