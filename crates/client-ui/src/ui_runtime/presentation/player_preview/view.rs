//! How each UI player renderer turns and frames the model.

use super::{POINTER_ANGLE_FACTOR, POINTER_DISTANCE_GUI_PIXELS, fitting};

/// How a UI renderer shows the player model; both face the viewer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PreviewView {
    /// `live_player_renderer`: the model turns toward the pointer, `offset` the
    /// renderer's centre minus the pointer in GUI pixels.
    Live { offset: [f32; 2] },
    /// `paper_doll_renderer`: a fixed turn (`starting_rotation`) under a camera tilt
    /// (`camera_tilt_degrees`), both in degrees.
    Doll { yaw: f32, tilt: f32 },
    /// A gesture-controlled paper doll keeps its camera tilt while its head follows the pointer.
    DollLook {
        yaw: f32,
        tilt: f32,
        offset: [f32; 2],
    },
    /// A paper doll with `use_live_player`: the current player entity under the doll's turn and
    /// tilt. Its head follows the pointer at `offset` when a gesture controls it.
    LiveDoll {
        yaw: f32,
        tilt: f32,
        offset: Option<[f32; 2]>,
    },
    /// The skin selector retains menu head tracking while playing the player idle sway.
    SkinSelector {
        yaw: f32,
        tilt: f32,
        offset: [f32; 2],
    },
    /// Native fixed body yaw while the actor keeps its animated pose and relative head look.
    Hud,
}

impl Default for PreviewView {
    fn default() -> Self {
        Self::Live { offset: [0.0; 2] }
    }
}

impl PreviewView {
    /// Whether the renderer draws the current player entity, in the actor's UI context, rather
    /// than a skin. Without a captured one the menu model stands in.
    pub(in crate::ui_runtime::presentation) fn draws_live_player(self) -> bool {
        matches!(self, Self::Live { .. } | Self::LiveDoll { .. })
    }

    /// The same view with a doll's body turned `degrees` further. Other views turn by themselves.
    pub(super) fn turned(mut self, degrees: f32) -> Self {
        if let Self::Doll { yaw, .. }
        | Self::DollLook { yaw, .. }
        | Self::LiveDoll { yaw, .. }
        | Self::SkinSelector { yaw, .. } = &mut self
        {
            *yaw += degrees;
        }
        self
    }

    /// Fits a second silhouette inside the control while preserving the native solo frame.
    pub(in crate::ui_runtime::presentation) fn fit_pair(
        self,
        frame: [f32; 4],
        control: [f32; 4],
        pixel: f32,
        pair: Option<fitting::OrbitBounds>,
    ) -> [f32; 4] {
        match (self, pair) {
            (Self::Hud, _) | (_, None) => frame,
            (Self::Live { .. }, Some(bounds)) => {
                bounds.inventory_frame(fitting::inventory_panel(control, pixel), frame)
            }
            (_, Some(bounds)) => bounds.frame(control, self.angles()[3]),
        }
    }

    /// `(body yaw, head yaw, head pitch, model pitch)` in degrees. A live renderer
    /// turns the body `atan(dx / 40) * 20`, head
    /// `atan(dx / 40) * 40` and `atan(dy / 40) * -20`, the whole model tilted by
    /// `atan(dy / 40) * -20` about the eyes.
    pub(super) fn angles(self) -> [f32; 4] {
        match self {
            Self::Live { offset: [dx, dy] } => {
                let (x, y) = (
                    (dx / POINTER_DISTANCE_GUI_PIXELS).atan(),
                    (dy / POINTER_DISTANCE_GUI_PIXELS).atan(),
                );
                [
                    x * POINTER_ANGLE_FACTOR,
                    x * POINTER_ANGLE_FACTOR * 2.0,
                    y * -POINTER_ANGLE_FACTOR,
                    y * -POINTER_ANGLE_FACTOR,
                ]
            }
            Self::Doll { yaw, tilt }
            | Self::LiveDoll {
                yaw,
                tilt,
                offset: None,
            } => [yaw, yaw, 0.0, tilt],
            Self::DollLook {
                yaw,
                tilt,
                offset: [dx, dy],
            }
            | Self::LiveDoll {
                yaw,
                tilt,
                offset: Some([dx, dy]),
            }
            | Self::SkinSelector {
                yaw,
                tilt,
                offset: [dx, dy],
            } => {
                let direction = if ((yaw + 180.0).rem_euclid(360.0) - 180.0).abs() > 90.0 {
                    -1.0
                } else {
                    1.0
                };
                [
                    yaw,
                    yaw + (dx / POINTER_DISTANCE_GUI_PIXELS).atan()
                        * POINTER_ANGLE_FACTOR
                        * direction,
                    (dy / POINTER_DISTANCE_GUI_PIXELS).atan() * -POINTER_ANGLE_FACTOR,
                    tilt,
                ]
            }
            Self::Hud => {
                // Vanilla fixes both HUD body-yaw samples.
                // rotate_y already uses the native yaw direction.
                let yaw = -22.5;
                [yaw, yaw, 0.0, 0.0]
            }
        }
    }
}
