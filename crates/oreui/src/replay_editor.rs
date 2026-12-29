//! The offline replay editor's controls: a timeline panel below the scene, and scene and
//! export drawers above it. The viewer owns playback and input; this only draws.

use super::{
    Look, OreUiScreen,
    icons::Icon,
    paint::{Bounds, Canvas},
    settings::controls::toggle_control,
    theme::{Appearance, BODY, CAPTION, EDGE, HEADER5, NEUTRAL80, PRIMARY_ROLE, TEXT, TEXT_DIMMER},
    widgets::{self, Variant},
};
use launcher::{
    menu::{MenuAction, MenuView},
    replays::{Camera, Editor, EditorAction, Panel, Track, VideoFormat, clock},
};
use ui::UiRect;
use ui_engine::engine::screen::{PaintError, PaintFrame};

/// Narrower windows stack the transport over the camera controls.
const WIDE: f32 = 84.0;
const CONTROL: f32 = 4.0;
const GAP: f32 = 0.8;
const PAD: f32 = 1.2;
const TRACK_ROW: f32 = 3.2;
const RAIL: f32 = 0.8;
const DRAWER_WIDTH: f32 = 34.0;
const SPEED_WIDTH: f32 = 7.2;
const TRANSPORT_WIDTH: f32 = CONTROL * 5.0 + SPEED_WIDTH + GAP * 3.0;
/// The smallest area that holds the stacked controls: the transport between its margins, and the
/// top bar above a timeline panel with two rows of buttons.
const MIN_SIZE: [f32; 2] = [
    TRANSPORT_WIDTH + PAD * 2.0,
    PAD * 4.0 + TRACK_ROW + CONTROL * 3.0 + GAP * 3.0,
];

/// What one editor paint leaves the viewer's input.
pub struct ReplayEditorPaint {
    pub hits: Vec<(MenuAction, UiRect)>,
    /// Draggable rails, whose width spans the track's whole range.
    pub tracks: Vec<(Track, UiRect)>,
    /// Areas that take the pointer even between controls.
    pub panels: Vec<UiRect>,
}

struct Painter<'c, 'a> {
    canvas: &'c mut Canvas<'a>,
    view: &'c MenuView,
    editor: &'c Editor,
    tracks: Vec<(Track, UiRect)>,
    panels: Vec<UiRect>,
}

impl OreUiScreen {
    pub fn paint_replay_editor(
        &mut self,
        view: &MenuView,
        editor: &Editor,
        size: [f32; 2],
        frame: &mut PaintFrame<'_>,
    ) -> Result<ReplayEditorPaint, PaintError> {
        self.configure_accessibility(&view.settings_options);
        let originals = self
            .originals
            .clone()
            .filter(|_| self.look == Look::Originals);
        let mut canvas = Canvas::new(
            &mut *frame.nodes,
            &mut *frame.next,
            &mut *frame.layouts,
            frame.font,
            self.accessibility_metrics(frame.metrics),
            frame.solid_page,
            originals.as_deref(),
        );
        canvas.appearance = Appearance::from_dark(view.settings_options.oreui_dark_mode());
        canvas.seconds = frame.now;
        self.transitions.begin_frame(
            view.settings.control_activation,
            view.settings.control_activation_navigation,
            frame.now,
        );
        canvas.transitions = Some(&mut self.transitions);
        let (tracks, panels) = draw(&mut canvas, view, editor, size)?;
        Ok(ReplayEditorPaint {
            hits: canvas.hits,
            tracks,
            panels,
        })
    }
}

type Areas = (Vec<(Track, UiRect)>, Vec<UiRect>);

/// Draws the editor; returns its draggable tracks and the panels that take the pointer.
fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    editor: &Editor,
    size: [f32; 2],
) -> Result<Areas, PaintError> {
    let scale = (size[0] / canvas.r(MIN_SIZE[0]))
        .min(size[1] / canvas.r(MIN_SIZE[1]))
        .min(1.0);
    canvas.with_scale(scale, |canvas| {
        let mut painter = Painter {
            canvas,
            view,
            editor,
            tracks: Vec::new(),
            panels: Vec::new(),
        };
        if editor.exporting {
            painter.exporting(size)?;
        } else {
            let drawer_bottom = painter.top_bar(size)?;
            if let Some(timeline_top) = painter.timeline(size, drawer_bottom)? {
                painter.status(size, timeline_top)?;
            }
        }
        Ok((painter.tracks, painter.panels))
    })
}

impl Painter<'_, '_> {
    fn r(&self, value: f32) -> f32 {
        self.canvas.r(value)
    }

    fn panel(&mut self, b: Bounds) -> Result<(), PaintError> {
        let mut fill = self.canvas.role(NEUTRAL80).fill;
        fill[3] = 232;
        self.canvas.fill(b, fill)?;
        self.canvas
            .frame(b, EDGE, self.canvas.role(NEUTRAL80).border)?;
        self.panels.push(bounds(b)?);
        Ok(())
    }

    fn button(
        &mut self,
        b: Bounds,
        variant: Variant,
        label: &str,
        action: Option<EditorAction>,
    ) -> Result<(), PaintError> {
        widgets::button(
            self.canvas,
            self.view,
            b,
            variant,
            label,
            action.map(MenuAction::from),
        )
    }

    fn icon(&mut self, b: Bounds, icon: Icon, action: EditorAction) -> Result<(), PaintError> {
        let variant = if action == EditorAction::TogglePlay {
            Variant::Primary
        } else {
            Variant::Secondary
        };
        widgets::icon_button(
            self.canvas,
            self.view,
            b,
            variant,
            icon,
            Some(action.into()),
        )
    }

    /// A rail with its filled part and knob, dragged along its whole width.
    fn track(
        &mut self,
        track: Track,
        [left, top, right]: [f32; 3],
        fraction: f32,
    ) -> Result<(), PaintError> {
        let middle = top + self.r(TRACK_ROW) * 0.5;
        let half = self.r(RAIL) * 0.5;
        let rail = [left, middle - half, right, middle + half];
        let at = left + (right - left) * fraction.clamp(0.0, 1.0);
        self.canvas.fill(rail, [0, 0, 0, 160])?;
        self.canvas
            .fill([left, rail[1], at, rail[3]], PRIMARY_ROLE.fill)?;
        if track == Track::Timeline {
            for key in &self.editor.keyframes {
                let x = left + (right - left) * self.editor.fraction(*key);
                let side = self.r(0.5);
                self.canvas.fill(
                    [x - side, middle - side * 2.4, x + side, middle + side * 2.4],
                    [255, 200, 64, 255],
                )?;
            }
        }
        let [knob_x, knob_y] = [self.r(0.4), self.r(1.2)];
        let knob = [at - knob_x, middle - knob_y, at + knob_x, middle + knob_y];
        self.canvas.fill(knob, [255; 4])?;
        self.canvas.frame(knob, EDGE, [0, 0, 0, 255])?;
        let action = MenuAction::from(EditorAction::Drag(track));
        let area = [left, top, right, top + self.r(TRACK_ROW)];
        self.canvas.hit(action, area)?;
        self.tracks.push((track, bounds(area)?));
        Ok(())
    }

    /// The bottom panel; returns its top edge, or `None` when an open drawer needs its place.
    fn timeline(
        &mut self,
        [width, height]: [f32; 2],
        drawer_bottom: Option<f32>,
    ) -> Result<Option<f32>, PaintError> {
        let margin = self.r(1.2).min(width * 0.02);
        let pad = self.r(PAD);
        let gap = self.r(GAP);
        let control = self.r(CONTROL);
        let inner = width - (margin + pad) * 2.0;
        let wide = inner >= self.r(WIDE);
        let rows = if wide { 1.0 } else { 2.0 };
        let bottom = height - margin;
        let top = bottom - pad * 2.0 - self.r(TRACK_ROW) - (control + gap) * rows;
        if drawer_bottom.is_some_and(|drawer| drawer + gap > top) {
            return Ok(None);
        }
        self.panel([margin, top, width - margin, bottom])?;
        let left = margin + pad;
        let right = width - margin - pad;
        let label = self.r(5.6);
        let text_top = top + pad + (self.r(TRACK_ROW) - self.r(CAPTION.line)) * 0.5;
        let editor = self.editor;
        self.canvas
            .text_line(&clock(editor.at), [left, text_top], label, CAPTION, TEXT)?;
        let length = clock(editor.length);
        let length_width = self.canvas.measure(&length, CAPTION)?;
        self.canvas.text_line(
            &length,
            [right - length_width, text_top],
            length_width + 1.0,
            CAPTION,
            TEXT_DIMMER,
        )?;
        self.track(
            Track::Timeline,
            [left + label, top + pad, right - label],
            editor.fraction(editor.at),
        )?;
        let row = top + pad + self.r(TRACK_ROW) + gap;
        let transport = if wide {
            left
        } else {
            (width - self.r(TRANSPORT_WIDTH)) * 0.5
        };
        let transport_right = self.transport(transport, row)?;
        let camera = if wide {
            [transport_right + gap * 2.0, row, right]
        } else {
            [left, row + control + gap, right]
        };
        self.camera(camera)?;
        Ok(Some(top))
    }

    /// Playback and speed controls; returns their right edge.
    fn transport(&mut self, left: f32, top: f32) -> Result<f32, PaintError> {
        let control = self.r(CONTROL);
        let gap = self.r(GAP);
        let play = if self.editor.playing {
            Icon::Pause
        } else {
            Icon::Play
        };
        let mut x = left;
        for (icon, action) in [
            (Icon::SkipBack, EditorAction::JumpToStart),
            (play, EditorAction::TogglePlay),
            (Icon::SkipForward, EditorAction::JumpToEnd),
        ] {
            self.icon([x, top, x + control, top + control], icon, action)?;
            x += control + gap;
        }
        self.button(
            [x, top, x + control, top + control],
            Variant::Secondary,
            "-",
            Some(EditorAction::Slower),
        )?;
        x += control + gap;
        let speed_width = self.r(SPEED_WIDTH);
        self.canvas.text_centred(
            &format!("{}x", self.editor.speed),
            [x - gap, top, x + speed_width - gap, top + control],
            BODY,
            TEXT,
            false,
        )?;
        x += speed_width - gap;
        self.button(
            [x, top, x + control, top + control],
            Variant::Secondary,
            "+",
            Some(EditorAction::Faster),
        )?;
        Ok(x + control)
    }

    fn camera(&mut self, [left, top, right]: [f32; 3]) -> Result<(), PaintError> {
        let control = self.r(CONTROL);
        let gap = self.r(GAP);
        let key_width = self.r(13.6).min((right - left) * 0.36);
        let choice = |label, camera| {
            (
                label,
                MenuAction::from(EditorAction::Camera(camera)),
                self.editor.camera == camera,
            )
        };
        let options = [
            choice("Recorded", Camera::Recorded),
            choice("Free", Camera::Free),
            choice("Path", Camera::Path),
        ];
        widgets::segmented(
            self.canvas,
            self.view,
            [left, top, right - key_width - gap, top + control],
            &options,
        )?;
        let label = if self.editor.on_keyframe() {
            "Remove key"
        } else {
            "Add key"
        };
        self.button(
            [right - key_width, top, right, top + control],
            Variant::Neutral,
            label,
            Some(EditorAction::ToggleKeyframe),
        )
    }

    /// The buttons along the top and the open drawer, whose bottom edge it returns.
    fn top_bar(&mut self, [width, height]: [f32; 2]) -> Result<Option<f32>, PaintError> {
        let margin = self.r(1.2).min(width * 0.02);
        let gap = self.r(GAP);
        let control = self.r(CONTROL);
        let bottom = margin + control;
        widgets::icon_button(
            self.canvas,
            self.view,
            [margin, margin, margin + control, bottom],
            Variant::Secondary,
            Icon::ArrowBack,
            Some(EditorAction::Close.into()),
        )?;
        let mut right = width - margin;
        let button = self
            .r(8.8)
            .min((width - margin * 2.0 - control - gap * 3.0) / 3.0);
        let panel = self.editor.panel;
        let mut entries = vec![("Hide", Variant::Neutral, EditorAction::ToggleInterface)];
        if self.editor.can_export {
            entries.push((
                "Export",
                Variant::Primary,
                EditorAction::Panel(Panel::Export),
            ));
        }
        entries.push((
            "Scene",
            Variant::Secondary,
            EditorAction::Panel(Panel::Scene),
        ));
        for (label, variant, action) in entries {
            self.button(
                [right - button, margin, right, bottom],
                variant,
                label,
                Some(action),
            )?;
            right -= button + gap;
        }
        let drawer_width = self.r(DRAWER_WIDTH).min(width - margin * 2.0);
        let drawer = [width - margin - drawer_width, bottom + gap, width - margin];
        panel
            .map(|panel| self.open_drawer(panel, drawer, height - margin))
            .transpose()
    }

    /// Draws `panel`, scaled down when it would pass `limit`; returns its bottom edge.
    fn open_drawer(&mut self, panel: Panel, b: [f32; 3], limit: f32) -> Result<f32, PaintError> {
        let [left, top, right] = b;
        let height = match panel {
            Panel::Scene => self.scene_height(),
            Panel::Export => self.export_heights(right - left)?.0,
        };
        let scale = ((limit - top) / height).clamp(0.5, 1.0);
        let (view, editor) = (self.view, self.editor);
        let (tracks, panels) = (&mut self.tracks, &mut self.panels);
        self.canvas.with_scale(scale, |canvas| {
            let mut drawer = Painter {
                canvas,
                view,
                editor,
                tracks: std::mem::take(tracks),
                panels: std::mem::take(panels),
            };
            match panel {
                Panel::Scene => drawer.scene(b)?,
                Panel::Export => drawer.export(b)?,
            }
            (*tracks, *panels) = (drawer.tracks, drawer.panels);
            Ok(())
        })?;
        Ok(top + height * scale)
    }

    /// The editor's message, or how to fly, above the timeline.
    fn status(&mut self, [width, _]: [f32; 2], timeline_top: f32) -> Result<(), PaintError> {
        let margin = self.r(1.2).min(width * 0.02);
        let flying = self.editor.camera == Camera::Free && self.editor.panel.is_none();
        let note = self
            .editor
            .message
            .as_deref()
            .or(flying.then_some("Drag to look. WASD to fly, Q and E to change height."));
        if let Some(note) = note {
            self.note(note, [margin, timeline_top - self.r(GAP), width - margin])?;
        }
        Ok(())
    }

    /// One line above the timeline, as wide as its text.
    fn note(&mut self, text: &str, [left, bottom, right]: [f32; 3]) -> Result<(), PaintError> {
        let pad = self.r(0.8);
        let natural = self.canvas.measure(text, CAPTION)? + pad * 2.0;
        let width = natural.min(right - left);
        let top = bottom - self.r(CAPTION.line) - pad;
        self.canvas
            .fill([left, top, left + width, bottom], [0, 0, 0, 160])?;
        self.canvas.text_line(
            text,
            [left + pad, top + pad * 0.5],
            width - pad * 2.0 + 1.0,
            CAPTION,
            TEXT,
        )?;
        Ok(())
    }

    /// A drawer's frame and title; returns the first row's top.
    fn drawer(
        &mut self,
        [left, top, right]: [f32; 3],
        height: f32,
        title: &str,
    ) -> Result<f32, PaintError> {
        let pad = self.r(PAD);
        self.panel([left, top, right, top + height])?;
        self.canvas.text_line(
            title,
            [left + pad, top + pad],
            right - left - pad * 2.0,
            HEADER5,
            TEXT,
        )?;
        Ok(top + pad + self.r(HEADER5.line + GAP))
    }

    fn scene_height(&self) -> f32 {
        let switches = 1.0 + f32::from(u8::from(self.editor.shader.is_some()));
        self.r(PAD * 2.0 + HEADER5.line + GAP + CAPTION.line + TRACK_ROW + CONTROL * switches)
    }

    fn scene(&mut self, b: [f32; 3]) -> Result<(), PaintError> {
        let [left, _, right] = b;
        let pad = self.r(PAD);
        let mut y = self.drawer(b, self.scene_height(), "SCENE")?;
        self.canvas.text_line(
            &format!("Time of day  {}", time_label(self.editor.time_of_day)),
            [left + pad, y],
            right - left - pad * 2.0,
            CAPTION,
            TEXT_DIMMER,
        )?;
        y += self.r(CAPTION.line);
        self.track(
            Track::TimeOfDay,
            [left + pad, y, right - pad],
            self.editor.time_of_day,
        )?;
        y += self.r(TRACK_ROW);
        self.switch(
            [left + pad, y, right - pad],
            "Rain",
            self.editor.raining,
            EditorAction::Rain(!self.editor.raining),
        )?;
        if let Some(on) = self.editor.shader {
            y += self.r(CONTROL);
            self.switch(
                [left + pad, y, right - pad],
                "Shader pack",
                on,
                EditorAction::ToggleShader,
            )?;
        }
        Ok(())
    }

    fn switch(
        &mut self,
        [left, top, right]: [f32; 3],
        label: &str,
        on: bool,
        action: EditorAction,
    ) -> Result<(), PaintError> {
        let width = self.r(6.4);
        self.canvas.text_line(
            label,
            [left, top + (self.r(CONTROL) - self.r(BODY.line)) * 0.5],
            right - left - width,
            BODY,
            TEXT,
        )?;
        self.canvas
            .hit(action.into(), [left, top, right, top + self.r(CONTROL)])?;
        toggle_control(
            self.canvas,
            self.view,
            [right - width, top + self.r(CONTROL - 3.2) * 0.5],
            on,
            action.into(),
            true,
        )
    }

    fn export_text(&self) -> &'static str {
        match self.editor.camera {
            Camera::Recorded => "Exports the whole clip from the recorded camera at this speed.",
            Camera::Free => "Exports the whole clip from where the free camera is now.",
            Camera::Path => "Exports the whole clip along your camera path at this speed.",
        }
    }

    /// The heights of a `width` wide export drawer and of the text in it.
    fn export_heights(&mut self, width: f32) -> Result<(f32, f32), PaintError> {
        let pad = self.r(PAD) * 2.0;
        let text = self
            .canvas
            .measure_height(self.export_text(), width - pad, CAPTION)?;
        let rest = self.r(HEADER5.line + GAP * 2.0 + (CONTROL + GAP) * 2.0);
        Ok((pad + text + rest, text))
    }

    fn export(&mut self, b: [f32; 3]) -> Result<(), PaintError> {
        let [left, _, right] = b;
        let pad = self.r(PAD);
        let gap = self.r(GAP);
        let width = right - left - pad * 2.0;
        let (height, text_height) = self.export_heights(right - left)?;
        let mut y = self.drawer(b, height, "EXPORT VIDEO")?;
        self.canvas.text(
            self.export_text(),
            [left + pad, y],
            width,
            CAPTION,
            TEXT_DIMMER,
            false,
        )?;
        y += text_height + gap;
        for (label, format) in [
            ("Landscape 16:9", VideoFormat::Landscape),
            ("Vertical 9:16", VideoFormat::Portrait),
        ] {
            self.button(
                [left + pad, y, right - pad, y + self.r(CONTROL)],
                Variant::Primary,
                label,
                Some(EditorAction::Export(format)),
            )?;
            y += self.r(CONTROL + GAP);
        }
        Ok(())
    }

    /// The window stops drawing the scene while its camera renders the video.
    fn exporting(&mut self, [width, height]: [f32; 2]) -> Result<(), PaintError> {
        let panel_width = self.r(44.0).min(width * 0.9);
        let left = (width - panel_width) * 0.5;
        let pad = self.r(2.4);
        let text = "The window title shows progress. Press Escape to cancel.";
        let inner = panel_width - pad * 2.0;
        let text_height = self.canvas.measure_height(text, inner, CAPTION)?;
        let panel_height = pad * 2.0 + self.r(HEADER5.line + GAP) + text_height;
        let top = (height - panel_height) * 0.5;
        self.panel([left, top, left + panel_width, top + panel_height])?;
        let title = [
            left + pad,
            top + pad,
            left + pad + inner,
            top + pad + self.r(HEADER5.line),
        ];
        self.canvas
            .text_centred("EXPORTING VIDEO", title, HEADER5, TEXT, false)?;
        self.canvas.centered_wrapped_text(
            text,
            [left + pad, title[3] + self.r(GAP)],
            inner,
            CAPTION,
            TEXT_DIMMER,
        )?;
        Ok(())
    }
}

fn bounds(b: Bounds) -> Result<UiRect, PaintError> {
    ui_engine::engine::rect(b[0], b[1], b[2], b[3])
}

/// The game's day starts at sunrise, 06:00.
fn time_label(fraction: f32) -> String {
    let minutes = (f64::from(fraction) * 1440.0 + 360.0) as u32 % 1440;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

#[cfg(test)]
mod tests;
