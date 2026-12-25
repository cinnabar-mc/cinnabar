//! Draws the editor's controls over the scene and turns pointer and touch input into them.

use super::{Playback, Pose, ReplayCamera, look};
use bevy::{
    input::{
        mouse::MouseButton,
        touch::{TouchInput, TouchPhase, Touches},
    },
    prelude::{
        AppExit, ButtonInput, DetectChangesMut, MessageReader, MessageWriter, Projection, Res,
        ResMut, Resource, Single, Time, Transform, Vec2, Window, With,
    },
    time::Real,
    window::PrimaryWindow,
};
use client_ui::ui_runtime::{
    presentation::standalone::StandalonePainter, render_adapter::UiRenderViewport,
};
use launcher::{
    menu::{MenuAction, MenuView, settings_options::SettingsOptions},
    replays::{Action, Editor, EditorAction, Track},
};
use oreui::replay_editor::ReplayEditorPaint;
use render_scene::{UiRenderSceneResource, UiRenderStatsResource, shaderpack::ShaderPackStatus};
use std::{sync::Arc, time::Duration};
use ui::{DpiScale, SafeArea, UiPoint};

/// How long press and switch animations keep repainting a still editor.
const SETTLE: Duration = Duration::from_millis(500);
/// A press on the scene that moves less than this is a tap.
const TAP_TRAVEL: f32 = 6.0;
/// A dragged playhead this close to a keyframe lands on it.
const KEYFRAME_SNAP: f32 = 6.0;

#[derive(Resource)]
pub(super) struct Overlay {
    painter: StandalonePainter,
    view: MenuView,
    areas: Option<ReplayEditorPaint>,
    press: Option<Press>,
    finger: Option<u64>,
    painted: Option<Painted>,
    settled_at: Duration,
}

#[derive(Clone, Copy)]
enum Press {
    Control(EditorAction),
    Track(Track),
    /// A drag over the scene, from its last position and with the distance so far.
    Scene {
        last: Vec2,
        travel: f32,
    },
    /// Held on a panel between its controls.
    Panel,
}

#[derive(PartialEq)]
struct Painted {
    /// `None` while the interface is hidden.
    editor: Option<Editor>,
    viewport: ([u32; 2], f32),
    hovered: Option<MenuAction>,
    pressed: Option<MenuAction>,
}

impl Overlay {
    pub(super) fn new(painter: StandalonePainter, settings: Arc<SettingsOptions>) -> Self {
        Self {
            painter,
            view: MenuView {
                settings_options: settings,
                ..MenuView::new(true, String::new())
            },
            areas: None,
            press: None,
            finger: None,
            painted: None,
            settled_at: Duration::ZERO,
        }
    }
}

/// The finger that started the press, or the mouse.
struct Pointer {
    /// `None` off the window and for a canceled touch.
    at: Option<Vec2>,
    down: bool,
    began: bool,
    /// The finger still on the screen.
    finger: Option<u64>,
}

impl Pointer {
    /// Follows the `held` finger, or else one that just landed; other fingers do nothing.
    fn read(
        window: &Window,
        mouse: &ButtonInput<MouseButton>,
        touches: &Touches,
        ended: &[TouchInput],
        held: Option<u64>,
    ) -> Self {
        let landed = || {
            touches
                .iter()
                .map(|touch| touch.id())
                .chain(ended.iter().map(|touch| touch.id))
                .find(|id| touches.just_pressed(*id))
        };
        if let Some(id) = held.or_else(landed) {
            let down = touches.get_pressed(id);
            let lifted = ended
                .iter()
                .find(|touch| touch.id == id && touch.phase == TouchPhase::Ended);
            return Self {
                at: down
                    .map(|touch| touch.position())
                    .or(lifted.map(|touch| touch.position)),
                down: down.is_some(),
                began: held.is_none(),
                finger: down.map(|_| id),
            };
        }
        let buttons = [MouseButton::Left, MouseButton::Right];
        Self {
            at: window.cursor_position(),
            down: mouse.any_pressed(buttons),
            began: mouse.any_just_pressed(buttons),
            finger: None,
        }
    }
}

fn control_at(areas: &ReplayEditorPaint, point: UiPoint) -> Option<EditorAction> {
    areas
        .hits
        .iter()
        .rev()
        .find(|(_, bounds)| bounds.contains(point))
        .and_then(|(action, _)| match action {
            MenuAction::Replays(Action::Editor(action)) => Some(*action),
            _ => None,
        })
}

fn press_at(areas: Option<&ReplayEditorPaint>, at: Vec2) -> Press {
    let scene = Press::Scene {
        last: at,
        travel: 0.0,
    };
    let (Some(areas), Ok(point)) = (areas, UiPoint::new(at.x, at.y)) else {
        return scene;
    };
    match control_at(areas, point) {
        Some(EditorAction::Drag(track)) => Press::Track(track),
        Some(action) => Press::Control(action),
        None if areas.panels.iter().any(|panel| panel.contains(point)) => Press::Panel,
        None => scene,
    }
}

impl Playback {
    /// Moves `track` to `fraction` along its rail of `width` logical pixels.
    fn drag(&mut self, track: Track, fraction: f32, width: f32) {
        if self.busy() {
            return;
        }
        match track {
            Track::Timeline => {
                let length = self.clip.duration();
                let at = length.mul_f32(fraction);
                let reach = length.mul_f32((KEYFRAME_SNAP / width).min(1.0));
                let near = self
                    .path
                    .range(at.saturating_sub(reach)..=at + reach)
                    .min_by_key(|(key, _)| key.abs_diff(at))
                    .map(|(key, _)| *key);
                self.playing = false;
                self.seek(near.unwrap_or(at));
            }
            Track::TimeOfDay => {
                self.sky_ticks =
                    ((fraction * world::TICKS_PER_DAY as f32) as u32).min(world::TICKS_PER_DAY - 1);
            }
        }
    }
}

pub(super) fn input(
    mut overlay: ResMut<Overlay>,
    mut playback: ResMut<Playback>,
    camera: Single<(&mut Transform, &Projection), With<ReplayCamera>>,
    window: Single<&Window, With<PrimaryWindow>>,
    (mouse, touches, mut touch_events): (
        Res<ButtonInput<MouseButton>>,
        Res<Touches>,
        MessageReader<TouchInput>,
    ),
    mut exit: MessageWriter<AppExit>,
) {
    let (mut camera, projection) = camera.into_inner();
    let overlay = overlay.bypass_change_detection();
    let ended: Vec<_> = touch_events
        .read()
        .filter(|touch| matches!(touch.phase, TouchPhase::Ended | TouchPhase::Canceled))
        .copied()
        .collect();
    let pointer = Pointer::read(&window, &mouse, &touches, &ended, overlay.finger);
    overlay.finger = pointer.finger;
    if let Some(at) = pointer.at
        && pointer.began
    {
        overlay.press = Some(press_at(overlay.areas.as_ref(), at));
    }
    let over = pointer
        .at
        .and_then(|at| UiPoint::new(at.x, at.y).ok())
        .and_then(|point| control_at(overlay.areas.as_ref()?, point));
    match (overlay.press, pointer.at) {
        (Some(Press::Track(track)), Some(at)) => {
            let rail = overlay.areas.as_ref().and_then(|areas| {
                let (_, rail) = areas.tracks.iter().find(|(found, _)| *found == track)?;
                Some((rail.min().x(), rail.width()))
            });
            if let Some((left, width)) = rail
                && width > 0.0
            {
                playback.drag(track, ((at.x - left) / width).clamp(0.0, 1.0), width);
            }
        }
        (Some(Press::Scene { last, travel }), Some(at)) => {
            let moved = at - last;
            if playback.camera == super::Camera::Free && !playback.busy() && moved != Vec2::ZERO {
                look(&mut camera, moved);
            }
            overlay.press = Some(Press::Scene {
                last: at,
                travel: travel + moved.length(),
            });
        }
        _ => {}
    }
    if !pointer.down {
        match overlay.press.take() {
            Some(Press::Control(action)) if over == Some(action) => {
                if action == EditorAction::Close {
                    exit.write(AppExit::Success);
                } else {
                    playback.act(action, Pose::of(&camera, projection));
                }
            }
            Some(Press::Scene { travel, .. })
                if pointer.at.is_some() && travel < TAP_TRAVEL && playback.interface_hidden =>
            {
                playback.act(EditorAction::ToggleInterface, Pose::of(&camera, projection));
            }
            _ => {}
        }
    }
    overlay.view.hovered = over.map(MenuAction::from);
    overlay.view.pressed = match overlay.press {
        Some(Press::Control(action)) if over == Some(action) => Some(action.into()),
        _ => None,
    };
}

pub(super) fn paint(
    mut overlay: ResMut<Overlay>,
    playback: Res<Playback>,
    window: Single<&Window, With<PrimaryWindow>>,
    shader: Option<Res<ShaderPackStatus>>,
    time: Res<Time<Real>>,
    (mut scene, stats): (ResMut<UiRenderSceneResource>, Res<UiRenderStatsResource>),
) {
    let overlay = overlay.bypass_change_detection();
    let Ok(dpi_scale) = DpiScale::new(window.scale_factor()) else {
        return;
    };
    // The interface draws on every camera, so an export hides it from the video; the window
    // keeps its last frame until the camera returns.
    let visible = !playback.exporting && (!playback.interface_hidden || playback.busy());
    let physical_size = [window.physical_width(), window.physical_height()];
    if visible && physical_size.contains(&0) {
        return;
    }
    let physical_size = physical_size.map(|side| side.max(1));
    let next = Painted {
        editor: visible.then(|| playback.editor(shader.as_deref())),
        viewport: (physical_size, dpi_scale.get()),
        hovered: overlay.view.hovered,
        pressed: overlay.view.pressed,
    };
    let now = time.elapsed();
    if overlay.painted.as_ref() != Some(&next) {
        overlay.settled_at = now + SETTLE;
    } else if now >= overlay.settled_at {
        return;
    }
    let view = &overlay.view;
    let painted = overlay.painter.render(
        UiRenderViewport {
            physical_size,
            dpi_scale,
            safe_area: SafeArea::ZERO,
        },
        now.as_secs_f64(),
        |screen, size, frame| {
            next.editor
                .as_ref()
                .map(|editor| screen.paint_replay_editor(view, editor, size, frame))
                .transpose()
        },
    );
    let published = painted
        .map_err(|error| error.to_string())
        .and_then(|(input, areas)| {
            scene
                .0
                .publish(input, &stats)
                .map(|()| areas)
                .map_err(|error| error.to_string())
        });
    match published {
        Ok(areas) => overlay.areas = areas,
        Err(error) => bevy::log::error!("The replay editor could not draw: {error}"),
    }
    overlay.painted = Some(next);
}

#[cfg(test)]
mod tests;
