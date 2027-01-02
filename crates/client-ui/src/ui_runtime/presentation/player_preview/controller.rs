use ui::{UiNode, UiNodeId, UiPoint, UiRect, UiVisual};

use super::{PreviewView, UiPresentationRuntime, renderer_frame};
use launcher::menu::MenuScreen;
use ui_engine::text_metrics::TextMetrics;
use {
    crate::ui_runtime::presentation::{UiPresentationError, rect},
    ui::FONT_DESIGN_PIXEL_TEXELS,
};

const DRAG_DEGREES_PER_GUI_PIXEL: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuPreviewConfig {
    pub starting_rotation: f32,
    pub camera_tilt_degrees: f32,
    pub gesture_rotation: bool,
    pub fit_to_control: bool,
    pub idle_animation: bool,
    /// Draw the current player entity instead of the selected skin.
    pub live_player: bool,
}

impl MenuPreviewConfig {
    pub const MENU: Self = Self {
        starting_rotation: 30.0,
        camera_tilt_degrees: -10.0,
        gesture_rotation: true,
        fit_to_control: false,
        idle_animation: false,
        live_player: false,
    };

    pub const DRESSING_ROOM: Self = Self {
        fit_to_control: true,
        idle_animation: true,
        ..Self::MENU
    };

    pub(super) fn from_data(data: &std::collections::BTreeMap<String, serde_json::Value>) -> Self {
        let number = |key: &str| data.get(key).and_then(serde_json::Value::as_f64);
        Self {
            starting_rotation: number("starting_rotation").unwrap_or(0.0) as f32,
            camera_tilt_degrees: number("camera_tilt_degrees").unwrap_or(0.0) as f32,
            gesture_rotation: data.get("rotation").and_then(serde_json::Value::as_str)
                == Some("gesture_x"),
            fit_to_control: false,
            idle_animation: false,
            live_player: data
                .get("use_live_player")
                .and_then(serde_json::Value::as_bool)
                == Some(true),
        }
    }

    pub(super) fn view(self, offset: [f32; 2]) -> PreviewView {
        if self.idle_animation {
            PreviewView::SkinSelector {
                yaw: self.starting_rotation,
                tilt: self.camera_tilt_degrees,
                offset,
            }
        } else if self.live_player {
            PreviewView::LiveDoll {
                yaw: self.starting_rotation,
                tilt: self.camera_tilt_degrees,
                offset: self.gesture_rotation.then_some(offset),
            }
        } else if self.gesture_rotation {
            PreviewView::DollLook {
                yaw: self.starting_rotation,
                tilt: self.camera_tilt_degrees,
                offset,
            }
        } else {
            PreviewView::Doll {
                yaw: self.starting_rotation,
                tilt: self.camera_tilt_degrees,
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PreviewControl {
    pub(crate) bounds: UiRect,
    pub(crate) gui_pixel: f32,
}

#[derive(Default)]
pub(crate) struct MenuPreview {
    screen: Option<MenuScreen>,
    rotations: [f32; 3],
    pub(crate) control: Option<PreviewControl>,
    pub(crate) pointer: Option<UiPoint>,
    captured: bool,
    previous: Option<UiPoint>,
}

impl MenuPreview {
    fn slot(&self) -> Option<usize> {
        match self.screen? {
            MenuScreen::Home => Some(0),
            MenuScreen::Pause => Some(1),
            MenuScreen::DressingRoom => Some(2),
            _ => None,
        }
    }

    fn select_screen(&mut self, screen: Option<MenuScreen>) {
        if self.screen != screen {
            self.control = None;
            self.cancel();
            self.screen = screen;
        }
    }

    pub(crate) fn begin_frame(&mut self, screen: Option<MenuScreen>) {
        self.select_screen(screen);
        self.control = None;
    }

    pub(crate) fn rotation(&self) -> f32 {
        self.slot().map_or(0.0, |slot| self.rotations[slot])
    }

    /// Drops any gesture; whether one was in progress.
    fn cancel(&mut self) -> bool {
        let active = self.captured || self.previous.is_some() || self.pointer.is_some();
        self.revoke_capture();
        self.pointer = None;
        active
    }

    pub(crate) fn revoke_capture(&mut self) {
        self.captured = false;
        self.previous = None;
    }

    fn update(
        &mut self,
        screen: Option<MenuScreen>,
        point: Option<UiPoint>,
        held: bool,
        press: bool,
    ) -> bool {
        self.select_screen(screen);
        self.pointer = point;
        let Some(slot) = self.slot() else {
            self.cancel();
            return false;
        };
        if press {
            self.captured = point.is_some_and(|point| {
                self.control
                    .is_some_and(|control| control.bounds.contains(point))
            });
            self.previous = point;
        }
        let owns = self.captured;
        if held && self.captured {
            if let (Some(previous), Some(point), Some(control)) =
                (self.previous, point, self.control)
            {
                self.rotations[slot] = (self.rotations[slot]
                    - (point.x() - previous.x()) / control.gui_pixel * DRAG_DEGREES_PER_GUI_PIXEL)
                    .rem_euclid(360.0);
            }
            self.previous = point;
        } else {
            self.captured = false;
            self.previous = None;
        }
        owns
    }
}

impl PreviewView {
    pub(crate) fn with_menu_rotation(self, rotation: f32) -> Self {
        match self {
            Self::DollLook { yaw, tilt, offset } => Self::DollLook {
                yaw: yaw + rotation,
                tilt,
                offset,
            },
            Self::LiveDoll {
                yaw,
                tilt,
                offset: Some(offset),
            } => Self::LiveDoll {
                yaw: yaw + rotation,
                tilt,
                offset: Some(offset),
            },
            Self::SkinSelector { yaw, tilt, offset } => Self::SkinSelector {
                yaw: yaw + rotation,
                tilt,
                offset,
            },
            _ => self,
        }
    }
}

impl UiPresentationRuntime {
    /// The interactive character's window-logical input rectangle in the current frame.
    pub fn menu_player_preview_bounds(&self) -> Option<UiRect> {
        self.preview
            .menu_preview
            .control
            .map(|control| control.bounds)
    }

    /// Body yaw, head yaw, head pitch and camera tilt drawn by the current preview.
    pub fn menu_player_preview_angles(&self) -> [f32; 4] {
        self.preview.player_preview_view.angles()
    }

    /// The pointer and body rotation the next menu frame will draw.
    pub fn menu_player_preview_input(&self) -> (Option<UiPoint>, f32) {
        let preview = &self.preview.menu_preview;
        (preview.pointer, preview.rotation())
    }

    /// Captures a press on the character until release, retaining its final body rotation.
    pub fn menu_player_preview_pointer(
        &mut self,
        screen: Option<MenuScreen>,
        point: Option<UiPoint>,
        held: bool,
        press: bool,
    ) -> bool {
        let previous = self.menu_player_preview_input();
        let owns = self.preview.menu_preview.update(screen, point, held, press);
        if previous != self.menu_player_preview_input() {
            self.publication.last_frame = None;
        }
        owns
    }

    /// Revokes pointer capture when another screen owns input or the window loses focus.
    /// Whether a gesture was in progress.
    pub fn cancel_menu_player_preview_input(&mut self) -> bool {
        if self.preview.menu_preview.pointer.is_some() {
            self.publication.last_frame = None;
        }
        self.preview.menu_preview.cancel()
    }

    /// Registers and draws the shared interactive character under the caller's clip.
    #[allow(clippy::too_many_arguments)]
    pub fn append_menu_player_preview(
        &mut self,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        control: [f32; 4],
        clip: [f32; 4],
        config: MenuPreviewConfig,
    ) -> Result<(), UiPresentationError> {
        let Some(icon) = self.preview.player_preview_icon else {
            return Ok(());
        };
        let visible = [
            control[0].max(clip[0]),
            control[1].max(clip[1]),
            control[2].min(clip[2]),
            control[3].min(clip[3]),
        ];
        if visible[0] >= visible[2] || visible[1] >= visible[3] {
            self.preview.menu_preview.control = None;
            return Ok(());
        }
        let gui_pixel = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let origin = [self.safe_area.left(), self.safe_area.top()];
        let fit = config.fit_to_control
            || self
                .preview
                .menu_preview_model
                .bounds
                .is_some_and(|b| b.has_companion());
        let frame = if fit {
            self.preview
                .menu_preview_model
                .fitted_bounds()
                .frame(control, config.camera_tilt_degrees)
        } else {
            let data = std::collections::BTreeMap::new();
            renderer_frame("paper_doll_renderer", &data, control, gui_pixel, None).1
        };
        let centre = if fit {
            super::fitting::head_origin(frame, config.camera_tilt_degrees)
        } else {
            [
                (control[0] + control[2]) * 0.5,
                (control[1] + control[3]) * 0.5,
            ]
        };
        let offset = self.preview.menu_preview.pointer.map_or([0.0; 2], |point| {
            [
                (centre[0] + origin[0] - point.x()) / gui_pixel,
                (centre[1] + origin[1] - point.y()) / gui_pixel,
            ]
        });
        self.preview.player_preview_view = config
            .view(offset)
            .with_menu_rotation(self.preview.menu_preview.rotation());
        if config.idle_animation {
            self.preview.player_preview_bob = super::bob_degrees(self.time.clock.menu_seconds());
        }
        if config.gesture_rotation {
            self.preview.menu_preview.control = Some(PreviewControl {
                bounds: rect(
                    visible[0] + origin[0],
                    visible[1] + origin[1],
                    visible[2] + origin[0],
                    visible[3] + origin[1],
                )?,
                gui_pixel,
            });
        }
        let parent = UiNodeId::new(*next);
        *next += 1;
        nodes.push(
            UiNode::new(parent, None, rect(clip[0], clip[1], clip[2], clip[3])?)
                .with_clip_children(true),
        );
        let id = UiNodeId::new(*next);
        *next += 1;
        nodes.push(
            UiNode::new(
                id,
                Some(parent),
                rect(
                    frame[0] - clip[0],
                    frame[1] - clip[1],
                    frame[2] - clip[0],
                    frame[3] - clip[1],
                )?,
            )
            .with_visual(UiVisual::Sprite {
                texture_page: icon.page,
                uv: icon.uv,
                color: [255; 4],
            }),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
