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

    /// Allows an extended live pose to clear the follower without moving its ground plane.
    pub(in crate::ui_runtime::presentation) fn with_actor(
        mut self,
        geometry: &render_model::ActorRigGeometry,
        transforms: &[glam::Affine3A],
    ) -> Self {
        for (index, transform) in transforms.iter().enumerate() {
            let Some((low, high)) = geometry.bone_bounds(index) else {
                continue;
            };
            let pivot = glam::Vec3::from(geometry.bone_pivots[index]);
            for x in [low[0], high[0]] {
                for y in [low[1], high[1]] {
                    for z in [low[2], high[2]] {
                        self.include(
                            transform
                                .transform_point3(pivot + glam::Vec3::new(x, y, z))
                                .into(),
                        );
                    }
                }
            }
        }
        self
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
