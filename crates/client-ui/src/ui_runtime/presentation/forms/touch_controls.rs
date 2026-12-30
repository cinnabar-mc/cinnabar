//! Gameplay touch controls drawn through JSON-UI; the painted rectangles are the touch regions.

use std::sync::Arc;

use json_ui::{Catalog, Context, DataSource, HitRegion, Scalar, ScreenEvent, ViewState, hit_test};
use semantic_input::{TouchBounds, TouchContact, TouchControlMode, TouchControlRegion, touch};
use ui::{FONT_DESIGN_PIXEL_TEXELS, UiNode, UiPoint};
use ui_engine::{
    cached_screen::CachedScreen,
    engine::{ScreenArt, screen::PaintFrame},
    frame::EngineFrame,
    text_metrics::TextMetrics,
};
use ui_screens::hud::{HudAction, HudContact, HudTouchPhase, press_target};

use super::super::{UiPresentationError, UiPresentationRuntime};
use crate::ui_runtime::UiRuntime;

mod editor;
mod mod_buttons;
mod preview;
mod utilities;

const SCREEN: &str = "cinnabar_touch.screen";
const LAYOUT: &[u8] = assets::TOUCH_LAYOUT;
/// Each control's name in the layout, which its `cinnabar.touch.<name>` button id and
/// `#touch_<name>_pressed` binding carry.
const CONTROLS: &[(&str, u16)] = &[
    ("look", touch::LOOK_SURFACE),
    ("joystick", touch::JOYSTICK),
    ("dpad", touch::DPAD),
    ("jump", touch::JUMP),
    ("sneak", touch::SNEAK),
    ("sprint", touch::SPRINT),
    ("gyro_pause", touch::GYRO_PAUSE),
    ("attack", touch::ATTACK),
    ("use", touch::USE),
    ("menu", touch::MENU),
    ("chat", touch::CHAT),
    ("utilities", touch::UTILITIES),
];
const UTILITY_ACTIONS: &[(&str, u16)] = &[
    ("emote", touch::EMOTE),
    ("debug_overlay", touch::DEBUG_OVERLAY),
    ("player_list", touch::PLAYER_LIST),
    ("dismiss_utilities", touch::DISMISS_UTILITIES),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TouchOpacityPercent(u8);

impl Default for TouchOpacityPercent {
    fn default() -> Self {
        Self(ui::DEFAULT_TOUCH_CONTROLS_OPACITY_PERCENT)
    }
}

#[derive(Default)]
pub(in super::super) struct TouchControls {
    enabled: bool,
    opacity: TouchOpacityPercent,
    mode: TouchControlMode,
    gyro_label: Option<&'static str>,
    utilities_open: bool,
    debug_toggle_pending: bool,
    editor: Option<mod_ui::HudEditor>,
    /// Geometry last installed in the editor, independent of ordinary HUD paints.
    editor_viewport: Option<([f32; 2], f32, ui::SafeArea)>,
    pub(super) saved: launcher::menu::settings_options::touch_layout::TouchLayout,
    base: Option<EngineFrame>,
    base_viewport: Option<([f32; 2], f32, ui::SafeArea)>,
    catalog: Option<Arc<Catalog>>,
    screen: CachedScreen,
    element_map: ui_screens::hud::ElementMap,
    /// The overlay and the HUD as the last build painted them, which touches resolve against;
    /// a build that paints neither leaves none.
    frame: Option<EngineFrame>,
    pub(super) hud: Option<EngineFrame>,
    /// The stick knob's drag key and size from the last overlay paint.
    knob: Option<(String, [f64; 2])>,
    /// Held contacts, which press their controls and move the stick's knob.
    contacts: Vec<TouchContact>,
    sprint_toggled: bool,
    sneak_toggled: bool,
    /// Presented mod buttons in load order; a button's index is its slot.
    mod_buttons: Vec<ui::mod_touch::TouchButton>,
    /// Owner token of each presented slot.
    mod_owners: Vec<u64>,
    /// The newest set received while the editor fixed the controls.
    deferred_mod_buttons: Option<Vec<(u64, ui::mod_touch::TouchButton)>>,
    /// Completed mod button taps, with their owner tokens, until the app delivers them.
    mod_taps: Vec<(u64, String)>,
    /// Advances whenever a slot's button identity changes.
    mod_button_epoch: u64,
}

impl TouchControls {
    /// Whether gameplay should publish touch-specific HUD controls.
    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Retires the last build's geometry, so hidden controls cannot take touches.
    pub(super) fn begin_frame(&mut self) {
        self.frame = None;
        self.hud = None;
    }

    /// The overlay control painted under `point`, which is `position` in window pixels.
    fn overlay_region(
        &self,
        point: UiPoint,
        position: [f32; 2],
        window: [f32; 2],
    ) -> Option<TouchControlRegion> {
        let frame = self.frame.as_ref()?;
        let hit = hit_test(&frame.hits, frame.to_virtual(point))?;
        let hit_id = control_id(hit.pressed.as_deref())
            .or_else(|| (hit.name == "knob").then_some(touch::JOYSTICK))?;
        if hit_id == touch::DPAD {
            return dpad_region(frame, hit, position, window);
        }
        // The knob moves, so the stick's activation area is its frame.
        let region = if hit_id == touch::JOYSTICK {
            frame
                .hits
                .iter()
                .find(|region| control_id(region.pressed.as_deref()) == Some(hit_id))?
        } else {
            hit
        };
        region_bounds(frame, region, window, hit_id)
    }

    /// Whether an overlay `control` takes a finger at `position` before the HUD under it: buttons
    /// and D-pad arrows do, but not the stick, the look surface or the D-pad's empty corners.
    fn on_screen_button(&self, control: &TouchControlRegion, position: [f32; 2]) -> bool {
        match control.hit_id {
            touch::LOOK_SURFACE | touch::JOYSTICK => false,
            touch::DPAD => {
                let forward = dpad_delta(&self.contacts)[1] > 0.0;
                control.bounds.dpad_steers(position, forward)
            }
            _ => true,
        }
    }
}

impl UiPresentationRuntime {
    /// Shows the gameplay touch controls; platforms without a touchscreen leave them off.
    pub fn enable_touch_controls(&mut self, enabled: bool) {
        self.screens.touch.enabled = enabled;
        if !enabled {
            self.screens.touch.contacts.clear();
            self.close_touch_utilities();
            self.cancel_hud_touch();
        }
    }

    pub fn touch_controls_enabled(&self) -> bool {
        self.screens.touch.enabled
    }

    /// Whether mods hide the gameplay touch controls.
    pub fn touch_controls_hidden(&self) -> bool {
        self.screens
            .mod_ui
            .hidden_hud_elements()
            .contains(ui::mod_hud::VanillaElement::TouchControls)
    }

    /// Whether mods hide the control `hit_id`, which then takes and holds no finger. HUD and mod
    /// buttons stay.
    pub fn touch_control_hidden(&self, hit_id: u16) -> bool {
        self.touch_controls_hidden()
            && CONTROLS
                .iter()
                .chain(UTILITY_ACTIONS)
                .any(|&(_, id)| id == hit_id)
    }

    /// Sets on-screen touch control opacity as a bounded percentage (`15..=100`).
    pub(super) fn set_touch_controls_opacity(&mut self, percent: u8) -> bool {
        let opacity = TouchOpacityPercent(percent.clamp(
            ui::MIN_TOUCH_CONTROLS_OPACITY_PERCENT,
            ui::MAX_TOUCH_CONTROLS_OPACITY_PERCENT,
        ));
        if self.screens.touch.opacity == opacity {
            return false;
        }
        self.screens.touch.opacity = opacity;
        true
    }

    /// The touch control mode the overlay and world gestures follow.
    pub fn touch_control_mode(&self) -> TouchControlMode {
        self.screens.touch.mode
    }

    /// Selects the controls the touch overlay shows; measured geometry follows the new set.
    /// Whether the mode changed.
    pub fn set_touch_control_mode(&mut self, mode: TouchControlMode) -> bool {
        let state = &mut self.screens.touch;
        if state.mode == mode {
            return false;
        }
        state.mode = mode;
        state.base_viewport = None;
        state.editor_viewport = None;
        true
    }

    /// Whether the touch mode replaces the crosshair with interacting where the finger is.
    pub(in super::super) fn touch_hides_crosshair(&self) -> bool {
        let state = &self.screens.touch;
        state.enabled && state.mode.interacts_by_touch()
    }

    /// Replaces the held contacts. Whether any was added, lifted or moved.
    pub fn set_touch_contacts(&mut self, contacts: Vec<TouchContact>) -> bool {
        if self.screens.touch.contacts == contacts {
            return false;
        }
        self.screens.touch.contacts = contacts;
        true
    }

    /// Updates the pressed artwork after movement resolves this frame's toggles.
    pub fn set_touch_toggles(&mut self, (sprint, sneak): (bool, bool)) -> bool {
        let state = &mut self.screens.touch;
        if state.sprint_toggled == sprint && state.sneak_toggled == sneak {
            return false;
        }
        state.sprint_toggled = sprint;
        state.sneak_toggled = sneak;
        true
    }

    /// Passes one finger's step at a normalized `position` to the HUD's own controls, which show
    /// the press, flip toggles and play their sounds. Whether the HUD now draws differently.
    pub fn touch_hud(
        &mut self,
        finger: u64,
        phase: HudTouchPhase,
        position: [f32; 2],
        window: [f32; 2],
        now: f64,
    ) -> bool {
        let state = &self.screens.touch;
        let Some(frame) = &state.hud else {
            return self.cancel_hud_touch();
        };
        // The layout editor and the open dropdown take every new press.
        if phase == HudTouchPhase::Down && (state.editor.is_some() || state.utilities_open) {
            return false;
        }
        let Ok(point) = UiPoint::new(position[0] * window[0], position[1] * window[1]) else {
            return false;
        };
        if phase == HudTouchPhase::Down
            && state
                .overlay_region(point, position, window)
                .is_some_and(|control| state.on_screen_button(&control, position))
        {
            return false;
        }
        let contact = HudContact {
            finger,
            phase,
            point: frame.to_virtual(point),
            now,
        };
        let touched = self.screens.hud.touch(&frame.hits, contact);
        for event in &touched.events {
            if let ScreenEvent::Sound {
                name,
                volume,
                pitch,
            } = event
            {
                crate::sound_requests::ui_sound(name, *volume, *pitch);
            }
        }
        touched.changed
    }

    /// Lets go of a held HUD press without completing it, as when gameplay loses its touches.
    /// Whether the HUD now draws differently.
    pub fn cancel_hud_touch(&mut self) -> bool {
        self.screens.hud.cancel_touch()
    }

    /// The control under a normalized `position` in a `window` of logical pixels: an on-screen
    /// button or D-pad arrow, a HUD button, then the stick, an empty D-pad corner or the look
    /// surface, whose bounds are the painted rectangle. A finger that starts on a HUD control
    /// marked `prevent_touch_input` never turns the camera, and reaches neither the stick nor the
    /// world.
    pub fn gameplay_touch_region(
        &self,
        position: [f32; 2],
        window: [f32; 2],
    ) -> Option<TouchControlRegion> {
        let state = &self.screens.touch;
        if state.editor.is_some()
            || !state.enabled
            || window.iter().any(|size| !size.is_finite() || *size <= 0.0)
        {
            return None;
        }
        let point = UiPoint::new(position[0] * window[0], position[1] * window[1]).ok()?;
        if state.utilities_open {
            let frame = state.frame.as_ref()?;
            let hit = hit_test(&frame.hits, frame.to_virtual(point))?;
            return region_bounds(frame, hit, window, control_id(hit.pressed.as_deref())?);
        }
        let control = state.overlay_region(point, position, window);
        let Some(frame) = &state.hud else {
            return control;
        };
        let point = frame.to_virtual(point);
        let area = frame
            .hits
            .iter()
            .rev()
            .find(|hit| hit.input.prevent_touch_input && hit.contains(point));
        let region = if control
            .as_ref()
            .is_some_and(|control| state.on_screen_button(control, position))
        {
            control
        } else if let Some(hit) = press_target(&frame.hits, point)
            && let Some(action) = HudAction::of(hit)
        {
            region_bounds(frame, hit, window, hud_action_id(action))
        } else if let Some(hit) = area {
            region_bounds(frame, hit, window, touch::HUD_AREA)
        } else {
            return control;
        };
        region.map(|region| TouchControlRegion {
            can_look: area.is_none(),
            ..region
        })
    }

    pub(in super::super) fn append_touch_controls(
        &mut self,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        content: [f32; 2],
    ) -> Result<(), UiPresentationError> {
        self.paint_touch_controls(runtime, nodes, next, metrics, content, None)
    }

    fn paint_touch_controls(
        &mut self,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        content: [f32; 2],
        preview_safe_area: Option<ui::SafeArea>,
    ) -> Result<(), UiPresentationError> {
        let safe_area = preview_safe_area.unwrap_or(self.safe_area);
        let settings = self.gameplay_settings();
        let gyro_label = match settings
            .value(launcher::menu::settings_options::SettingId::GyroActivation)
        {
            _ if settings.value(launcher::menu::settings_options::SettingId::GyroPause) == 0 => {
                None
            }
            v if v == semantic_input::GyroActivation::Off as i32 => None,
            v if v == semantic_input::GyroActivation::HoldButton as i32 => Some("Aim"),
            _ => Some("Pause"),
        };
        let state = if preview_safe_area.is_some() {
            &mut self.screens.touch_preview
        } else {
            &mut self.screens.touch
        };
        if state.gyro_label != gyro_label {
            state.gyro_label = gyro_label;
            state.base_viewport = None;
            state.editor_viewport = None;
        }
        if !state.enabled && state.editor.is_none() {
            return Ok(());
        }
        let Some(renderer) = self.engine.as_deref() else {
            return Ok(());
        };
        let catalog = match &state.catalog {
            Some(catalog) => Arc::clone(catalog),
            None => {
                let catalog = Arc::new(
                    layout_catalog(&state.mod_buttons).expect("built-in touch layout parses"),
                );
                state.catalog = Some(Arc::clone(&catalog));
                catalog
            }
        };
        let mut view = ViewState::default();
        if let Some((key, size)) = &state.knob
            && let Some(stick) = state
                .contacts
                .iter()
                .find(|contact| contact.hit_id == Some(touch::JOYSTICK))
        {
            view.drags.insert(
                key.clone(),
                [
                    f64::from(stick.delta[0]) * size[0],
                    -f64::from(stick.delta[1]) * size[1],
                ],
            );
        }
        let mut data = DataSource::new();
        set_mode_bindings(&mut data, state.mode);
        data.set_global("#touch_gyro_shown", Scalar::Bool(gyro_label.is_some()));
        data.set_global(
            "#touch_gyro_label",
            Scalar::Text(gyro_label.unwrap_or_default().into()),
        );
        if state.mode.uses_dpad() {
            set_dpad_bindings(&mut data, &state.contacts);
        }
        data.set_global("#touch_editor_open", Scalar::Bool(state.editor.is_some()));
        data.set_global(
            "#touch_utilities_open",
            Scalar::Bool(state.utilities_open && state.editor.is_none()),
        );
        data.set_global(
            "#touch_debug_overlay_active",
            Scalar::Bool(self.debug.debug_lines.is_some()),
        );
        data.set_global(
            "#touch_player_list_active",
            Scalar::Bool(runtime.player_list_held()),
        );
        data.set_global("#touch_never_active", Scalar::Bool(false));
        for &(name, id) in CONTROLS {
            let held = state
                .contacts
                .iter()
                .any(|contact| contact.hit_id == Some(id));
            let toggled = match id {
                touch::SPRINT => state.sprint_toggled,
                touch::SNEAK => state.sneak_toggled,
                _ => false,
            };
            data.set_global(
                format!("#touch_{name}_pressed"),
                Scalar::Bool(held || (toggled && state.editor.is_none())),
            );
        }
        for (slot, button) in state.mod_buttons.iter().enumerate() {
            data.set_global(
                mod_buttons::label_binding(slot),
                Scalar::Text(button.label.clone()),
            );
            let id = touch::mod_button(slot);
            let held = id.is_some() && state.contacts.iter().any(|c| c.hit_id == id);
            data.set_global(format!("#touch_mod_{slot}_pressed"), Scalar::Bool(held));
        }
        let translate = |key: &str| runtime.translation(key);
        let language = runtime.text_generation();
        let mut paint = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics,
            solid_page: self.images.solid_texture_page,
            safe_area,
            content,
            translate: &translate,
            language,
            // The layout has no animations, so it paints alike until an input changes.
            now: 0.0,
            nodes,
            next,
            renderers: &mut [],
        };
        let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let screen = &mut state.screen;
        let viewport_key = (content, px, safe_area);
        if state.base_viewport != Some(viewport_key) {
            let rollback = (paint.nodes.len(), *paint.next);
            let base_view = ViewState::default();
            let mut base_data = DataSource::new();
            base_data.set_global("#touch_utilities_open", Scalar::Bool(true));
            // The retained screen keeps the last bound scale, so measure every control at 1.
            let slots = (0..state.mod_buttons.len()).map(mod_buttons::layout_name);
            for name in CONTROLS
                .iter()
                .map(|(name, _)| (*name).to_owned())
                .chain(slots)
            {
                base_data.set_global(editor::scale_binding(&name), Scalar::Num(1.));
            }
            set_mode_bindings(&mut base_data, state.mode);
            base_data.set_global("#touch_gyro_shown", Scalar::Bool(gyro_label.is_some()));
            state.base = renderer.draw(ScreenArt::default(), &mut paint, |env, root| {
                screen.render_with(
                    SCREEN,
                    &catalog,
                    &Context::default(),
                    base_data,
                    (root, px, language),
                    env,
                    &base_view,
                )
            })?;
            paint.nodes.truncate(rollback.0);
            *paint.next = rollback.1;
            state.base_viewport = Some(viewport_key);
        }
        let scales = utilities::place_controls(state, &mut view, content, px);
        for (name, scale) in &scales {
            data.set_global(editor::scale_binding(name), Scalar::Num(*scale));
        }
        if state.utilities_open {
            view.pressed = state.base.as_ref().and_then(|base| {
                base.hits.iter().find_map(|hit| {
                    let id = control_id(hit.pressed.as_deref())?;
                    if !UTILITY_ACTIONS.iter().any(|(_, action)| *action == id) {
                        return None;
                    }
                    state
                        .contacts
                        .iter()
                        .any(|contact| contact.hit_id == Some(id))
                        .then(|| hit.key.clone())
                })
            });
        }
        utilities::place_dropdown(state.base.as_ref(), &mut view, &scales, content, px);
        let screen = &mut state.screen;
        let opacity = f32::from(state.opacity.0) / 100.0;
        let element = ui::mod_hud::VanillaElement::TouchControls;
        let gameplay = preview_safe_area.is_none() && state.editor.is_none();
        let hide = gameplay && self.screens.mod_ui.hidden_hud_elements().contains(element);
        let bounds = ui_engine::engine::PaintBounds::default();
        let mixed = gameplay && !state.mod_buttons.is_empty();
        let map = std::cell::RefCell::new(&mut state.element_map);
        let select = |position, _: &json_ui::DrawNode| {
            (!mixed || map.borrow().get(position).is_some()).then_some((0, hide))
        };
        let art = ScreenArt {
            select_paint: if gameplay {
                Some(ui_engine::engine::PaintSelection {
                    bounds: std::slice::from_ref(&bounds),
                    select: &select,
                })
            } else {
                None
            },
            view: Some(&view),
            opacity_scale: (opacity < 1.0).then_some(opacity),
            ..ScreenArt::default()
        };
        state.frame = renderer.draw(art, &mut paint, |env, root| {
            let render = screen.render_with(
                SCREEN,
                &catalog,
                &Context::default(),
                data,
                (root, px, language),
                env,
                &view,
            )?;
            if mixed {
                map.borrow_mut().refresh(&render.nodes, |node| {
                    (!is_mod_button(&node.key))
                        .then_some(ui::mod_hud::VanillaElement::TouchControls)
                });
            }
            Some(render)
        })?;
        if gameplay {
            self.hud.hud_elements.states[element.index()] =
                ui::mod_hud::ElementState::from_paint(bounds.get(), px);
        }
        if hide && let Some(frame) = &mut state.frame {
            frame.hits = frame
                .hits
                .iter()
                .filter(|hit| is_mod_button(&hit.key))
                .cloned()
                .collect();
            state.utilities_open = false;
        }
        state.knob = state.frame.as_ref().and_then(|frame| {
            let knob = frame.hits.iter().find(|hit| hit.name == "knob")?;
            Some((knob.key.clone(), [knob.rect.w, knob.rect.h]))
        });
        Ok(())
    }
}

/// Mod buttons keep their own artwork and touch regions when gameplay controls are hidden.
fn is_mod_button(key: &str) -> bool {
    key.split('/')
        .any(|part| mod_buttons::slot(part.split(['[', '~']).next().unwrap_or_default()).is_some())
}

/// Publishes which controls the mode shows.
fn set_mode_bindings(data: &mut DataSource, mode: TouchControlMode) {
    data.set_global("#touch_joystick_shown", Scalar::Bool(!mode.uses_dpad()));
    data.set_global("#touch_dpad_shown", Scalar::Bool(mode.uses_dpad()));
    data.set_global(
        "#touch_action_buttons_shown",
        Scalar::Bool(!mode.interacts_by_touch()),
    );
}

/// The direction the D-pad's finger holds.
fn dpad_delta(contacts: &[TouchContact]) -> [f32; 2] {
    contacts
        .iter()
        .find(|contact| contact.hit_id == Some(touch::DPAD))
        .map_or([0.0; 2], |contact| contact.delta)
}

/// Publishes the D-pad's pressed arrows from its finger's direction. The forward diagonals show
/// only while that finger moves forward.
fn set_dpad_bindings(data: &mut DataSource, contacts: &[TouchContact]) {
    let [x, y] = dpad_delta(contacts);
    for (name, pressed) in [
        ("up", x == 0.0 && y > 0.0),
        ("down", y < 0.0),
        ("left", x < 0.0 && y == 0.0),
        ("right", x > 0.0 && y == 0.0),
        ("up_left", x < 0.0 && y > 0.0),
        ("up_right", x > 0.0 && y > 0.0),
    ] {
        data.set_global(format!("#touch_dpad_{name}_pressed"), Scalar::Bool(pressed));
    }
    data.set_global("#touch_dpad_forward", Scalar::Bool(y > 0.0));
}

/// A press on the D-pad: its centre cell is a jump button and the rest steers.
fn dpad_region(
    frame: &EngineFrame,
    pad: &HitRegion,
    position: [f32; 2],
    window: [f32; 2],
) -> Option<TouchControlRegion> {
    let whole = region_bounds(frame, pad, window, touch::DPAD)?;
    let third = |axis: usize| (whole.bounds.max[axis] - whole.bounds.min[axis]) / 3.0;
    let centre = TouchBounds {
        min: [
            whole.bounds.min[0] + third(0),
            whole.bounds.min[1] + third(1),
        ],
        max: [
            whole.bounds.max[0] - third(0),
            whole.bounds.max[1] - third(1),
        ],
    };
    let in_centre =
        (0..2).all(|axis| centre.min[axis] <= position[axis] && position[axis] <= centre.max[axis]);
    Some(if in_centre {
        TouchControlRegion {
            hit_id: touch::JUMP,
            bounds: centre,
            ..whole
        }
    } else {
        whole
    })
}

/// The authored layout plus presented mod buttons, all placeable, and the editor captions.
fn layout_catalog(
    mod_buttons: &[ui::mod_touch::TouchButton],
) -> Result<Catalog, json_ui::LoadError> {
    let mut layout: serde_json::Value =
        serde_json::from_slice(LAYOUT).expect("built-in touch layout parses");
    mod_buttons::append_nodes(
        layout["screen"]["controls"]
            .as_array_mut()
            .expect("touch controls array"),
        mod_buttons,
    );
    editor::enable_placement(&mut layout);
    let controls = layout["screen"]["controls"]
        .as_array_mut()
        .expect("touch controls array");
    for (name, text, y, scale) in [
        ("editor_title", "Touch controls", 28., 1.2),
        (
            "editor_help",
            "Drag a control or a corner to resize it. Guides align edges and centers.",
            44.,
            0.65,
        ),
    ] {
        controls.push(serde_json::json!({name: {"type":"label", "text":text,
            "localize":false, "font_scale_factor":scale, "shadow":true, "text_alignment":"center",
            "anchor_from":"top_middle", "anchor_to":"top_middle", "offset":[0,y],
            "size":["100%",14], "color":[1,1,1], "visible":false,
            "bindings":[{"binding_name":"#touch_editor_open","binding_name_override":"#visible"}]}}));
    }
    let bytes = serde_json::to_vec(&layout).expect("touch layout serializes");
    Catalog::from_files([
        ("ui/_global_variables.json", &b"{}"[..]),
        (
            "ui/_ui_defs.json",
            &br#"{"ui_defs":["ui/cinnabar_touch.json"]}"#[..],
        ),
        ("ui/cinnabar_touch.json", bytes.as_slice()),
    ])
    .map(Catalog::with_paint_transforms)
}

fn region_bounds(
    frame: &EngineFrame,
    region: &HitRegion,
    window: [f32; 2],
    hit_id: u16,
) -> Option<TouchControlRegion> {
    // A resized control's rect is in layout coordinates; its clip is already where it draws.
    let rect = &region.rect;
    let corners = [[rect.x, rect.y], [rect.x + rect.w, rect.y + rect.h]]
        .map(|corner| region.transform.map_or(corner, |map| map.apply(corner)));
    let left = corners[0][0].min(corners[1][0]).max(region.clip.x);
    let top = corners[0][1].min(corners[1][1]).max(region.clip.y);
    let right = corners[0][0]
        .max(corners[1][0])
        .min(region.clip.x + region.clip.w);
    let bottom = corners[0][1]
        .max(corners[1][1])
        .min(region.clip.y + region.clip.h);
    if left >= right || top >= bottom {
        return None;
    }
    let normalized = |x: f64, y: f64| {
        [
            (frame.origin[0] + x as f32 * frame.scale) / window[0],
            (frame.origin[1] + y as f32 * frame.scale) / window[1],
        ]
    };
    Some(TouchControlRegion {
        hit_id,
        bounds: TouchBounds {
            min: normalized(left, top),
            max: normalized(right, bottom),
        },
        can_look: true,
    })
}

/// The touch control that carries out a HUD button's action.
fn hud_action_id(action: HudAction) -> u16 {
    match action {
        HudAction::SelectSlot(slot) => touch::HOTBAR_1 + u16::from(slot),
        HudAction::PreviousSlot => touch::HOTBAR_PREVIOUS,
        HudAction::NextSlot => touch::HOTBAR_NEXT,
        HudAction::OpenInventory => touch::INVENTORY,
    }
}

/// Only permanent controls and mod buttons participate in saved placement and the editor.
fn placeable_control(id: u16) -> bool {
    (id != touch::LOOK_SURFACE && CONTROLS.iter().any(|&(_, control)| control == id))
        || touch::mod_button_slot(id).is_some()
}

fn control_id(pressed: Option<&str>) -> Option<u16> {
    let name = pressed?.strip_prefix("cinnabar.touch.")?;
    CONTROLS
        .iter()
        .chain(UTILITY_ACTIONS)
        .find_map(|&(control, id)| (control == name).then_some(id))
        .or_else(|| mod_buttons::slot(name).and_then(touch::mod_button))
}

#[cfg(test)]
mod layout_tests;

#[cfg(test)]
mod editor_tests;

#[cfg(test)]
mod hud_button_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Every overlay control names a layout button in some mode, so a renamed control cannot go
    /// unreachable, and each mode paints exactly its own movement and action controls.
    #[test]
    fn every_control_is_a_layout_button() {
        let mut presentation = crate::test_support::mini_engine_presentation();
        presentation.enable_touch_controls(true);
        presentation.toggle_touch_utilities();
        let mut options = launcher::menu::settings_options::SettingsOptions::default();
        options.set(
            launcher::menu::settings_options::SettingId::GyroActivation.index(),
            semantic_input::GyroActivation::AlwaysOn as i32,
        );
        presentation.set_chat_settings_snapshot((Arc::new(options), None));
        let mut actual = std::collections::BTreeSet::new();
        for mode in [
            TouchControlMode::Touch,
            TouchControlMode::Crosshair,
            TouchControlMode::Classic,
        ] {
            presentation.set_touch_control_mode(mode);
            presentation
                .append_touch_controls(
                    &UiRuntime::new(1),
                    &mut Vec::new(),
                    &mut 0,
                    TextMetrics::for_viewport([854, 480], ui::DpiScale::new(1.).unwrap(), None),
                    [854., 480.],
                )
                .unwrap();
            let painted: std::collections::BTreeSet<_> = presentation
                .screens
                .touch
                .base
                .as_ref()
                .unwrap()
                .hits
                .iter()
                .filter_map(|hit| hit.pressed.as_deref())
                .filter(|action| action.starts_with("cinnabar.touch."))
                .map(|action| {
                    control_id(Some(action)).expect("painted touch action has an input id")
                })
                .collect();
            assert_eq!(painted.contains(&touch::DPAD), mode.uses_dpad(), "{mode:?}");
            assert_eq!(
                painted.contains(&touch::JOYSTICK),
                !mode.uses_dpad(),
                "{mode:?}"
            );
            assert_eq!(
                painted.contains(&touch::JUMP),
                !mode.uses_dpad(),
                "{mode:?}"
            );
            for action in [touch::ATTACK, touch::USE] {
                assert_eq!(
                    painted.contains(&action),
                    !mode.interacts_by_touch(),
                    "{mode:?}"
                );
            }
            actual.extend(painted);
        }
        let expected: std::collections::BTreeSet<_> = CONTROLS
            .iter()
            .chain(UTILITY_ACTIONS)
            .map(|&(_, id)| id)
            .collect();
        assert_eq!(expected.len(), CONTROLS.len() + UTILITY_ACTIONS.len());
        assert_eq!(actual, expected);
    }

    /// The D-pad's centre cell presses jump with its own bounds; the rest of the pad steers.
    #[test]
    fn the_dpad_centre_presses_jump() {
        let mut presentation = crate::test_support::mini_engine_presentation();
        presentation.enable_touch_controls(true);
        presentation.set_touch_control_mode(TouchControlMode::Classic);
        let size = [854.0_f32, 480.0];
        presentation
            .append_touch_controls(
                &UiRuntime::new(1),
                &mut Vec::new(),
                &mut 0,
                TextMetrics::for_viewport([854, 480], ui::DpiScale::new(1.).unwrap(), None),
                size,
            )
            .unwrap();
        let pad = presentation
            .screens
            .touch
            .frame
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .find(|hit| hit.pressed.as_deref() == Some("cinnabar.touch.dpad"))
            .expect("classic mode paints the pad")
            .clone();
        let frame = presentation.screens.touch.frame.as_ref().unwrap();
        let at = |x: f64, y: f64| {
            [
                (frame.origin[0] + (pad.rect.x + pad.rect.w * x) as f32 * frame.scale) / size[0],
                (frame.origin[1] + (pad.rect.y + pad.rect.h * y) as f32 * frame.scale) / size[1],
            ]
        };
        let (centre, arrow) = (at(0.5, 0.5), at(0.5, 0.1));
        let centre_hit = presentation.gameplay_touch_region(centre, size).unwrap();
        assert_eq!(centre_hit.hit_id, touch::JUMP);
        let arrow_hit = presentation.gameplay_touch_region(arrow, size).unwrap();
        assert_eq!(arrow_hit.hit_id, touch::DPAD);
        assert!(
            arrow_hit.bounds.max[0] - arrow_hit.bounds.min[0]
                > 2.0 * (centre_hit.bounds.max[0] - centre_hit.bounds.min[0])
        );
    }

    #[test]
    fn named_elements_hide_touch_art_and_retire_its_hits() {
        use ui::mod_hud::{HiddenElements, VanillaElement::TouchControls};
        let mut presentation = crate::test_support::mini_engine_presentation();
        presentation
            .enable_json_ui_inline(crate::test_support::mini_carrier_with_textures(&[
                assets::UiTexturePlacement {
                    path: "textures/gui/controls/jump_dpad".into(),
                    page: 0,
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                },
            ]))
            .unwrap();
        presentation.enable_touch_controls(true);
        presentation.set_touch_control_mode(TouchControlMode::Classic);
        let mut shown = None;
        for hidden in [false, true, false] {
            presentation
                .mod_ui_mut()
                .set_hidden_hud_elements(HiddenElements::from_elements(
                    hidden.then_some(TouchControls),
                ));
            let mut nodes = Vec::new();
            presentation
                .append_touch_controls(
                    &UiRuntime::new(1),
                    &mut nodes,
                    &mut 0,
                    TextMetrics::for_viewport([854, 480], ui::DpiScale::new(1.).unwrap(), None),
                    [854., 480.],
                )
                .unwrap();
            let state = presentation.hud_elements().1[TouchControls.index()];
            assert_eq!(state, *shown.get_or_insert(state));
            assert!(state.visible && state.bounds.is_some());
            assert_eq!(nodes.is_empty(), hidden);
            assert_eq!(
                presentation
                    .screens
                    .touch
                    .frame
                    .as_ref()
                    .unwrap()
                    .hits
                    .is_empty(),
                hidden
            );
        }
    }

    /// Hotbar cells and overlay controls from an earlier build cannot take touches once a build
    /// stops painting them, as when the HUD is hidden.
    #[test]
    fn a_build_that_paints_nothing_leaves_no_touch_regions() {
        let painted = || EngineFrame {
            hits: Arc::from([]),
            report: json_ui::LayoutReport::default(),
            cancel_target: None,
            origin: [0.0; 2],
            scale: 1.0,
            panel: None,
            edit_texts: Vec::new(),
            top: Vec::new(),
        };
        let mut controls = TouchControls {
            frame: Some(painted()),
            hud: Some(painted()),
            ..TouchControls::default()
        };
        controls.begin_frame();
        assert!(controls.frame.is_none() && controls.hud.is_none());
    }
}
