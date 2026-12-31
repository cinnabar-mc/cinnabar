//! Touch utility menu state and placement within the safe viewport.
use super::*;

impl UiPresentationRuntime {
    /// Opens or dismisses the utility dropdown without capturing gameplay fingers.
    pub fn toggle_touch_utilities(&mut self) {
        self.screens.touch.utilities_open = !self.screens.touch.utilities_open;
    }

    /// Dismisses the dropdown when gameplay loses input or a menu choice is selected. Whether it
    /// was open.
    pub fn close_touch_utilities(&mut self) -> bool {
        std::mem::take(&mut self.screens.touch.utilities_open)
    }

    /// Finds the largest vertical roster region clear of placed utility controls.
    pub(in super::super) fn touch_roster_region(
        &mut self,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        content: [f32; 2],
    ) -> Result<std::ops::Range<f32>, UiPresentationError> {
        if !self.screens.touch.enabled {
            return Ok(0. ..content[1]);
        }
        let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        if self.screens.touch.base_viewport != Some((content, px, self.safe_area)) {
            let rollback = (nodes.len(), *next);
            self.append_touch_controls(runtime, nodes, next, metrics, content)?;
            nodes.truncate(rollback.0);
            *next = rollback.1;
        }
        let state = &self.screens.touch;
        let mut view = ViewState::default();
        let scales = place_controls(state, &mut view, content, px);
        let mut occupied = Vec::new();
        if let Some(frame) = &state.base {
            for hit in frame.hits.iter() {
                if !matches!(
                    control_id(hit.pressed.as_deref()),
                    Some(touch::PERSPECTIVE | touch::UTILITIES | touch::CHAT | touch::MENU)
                ) {
                    continue;
                }
                let dy = view.drags.get(&hit.key).map_or(0., |shift| shift[1]);
                let top = ((hit.rect.y + dy) as f32 * frame.scale).clamp(0., content[1]);
                let height = hit.rect.h * scale_of(&scales, hit);
                let bottom =
                    ((hit.rect.y + dy + height) as f32 * frame.scale).clamp(top, content[1]);
                occupied.push(top..bottom);
            }
        }
        occupied.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut clear = 0. ..0.;
        let mut cursor: f32 = 0.;
        for band in occupied
            .into_iter()
            .chain(std::iter::once(content[1]..content[1]))
        {
            if band.start - cursor > clear.end - clear.start {
                clear = cursor..band.start;
            }
            cursor = cursor.max(band.end);
        }
        Ok(clear)
    }

    /// Requests the same debug visibility toggle as the desktop binding.
    pub fn request_touch_debug_toggle(&mut self) {
        self.screens.touch.debug_toggle_pending ^= true;
    }

    /// Consumes pending touch requests once, preserving the parity of repeated toggles.
    pub fn take_touch_debug_toggle(&mut self) -> bool {
        std::mem::take(&mut self.screens.touch.debug_toggle_pending)
    }
}

/// Applies the same saved or draft control positions to painting and roster avoidance, and
/// returns every placeable control's layout name with its scale, including unit scales, since
/// a retained screen keeps a binding's last value. A scaled control keeps its top-left corner at
/// the placed position.
pub(super) fn place_controls(
    state: &TouchControls,
    view: &mut ViewState,
    content: [f32; 2],
    px: f32,
) -> Vec<(String, f64)> {
    let saved = &state.saved;
    let mut scales = Vec::new();
    let Some(base) = &state.base else {
        return scales;
    };
    let available = content.map(|side| f64::from(side / px));
    for hit in base
        .hits
        .iter()
        .filter(|hit| control_id(hit.pressed.as_deref()).is_some_and(placeable_control))
    {
        let layout_name = hit
            .pressed
            .as_deref()
            .unwrap()
            .strip_prefix("cinnabar.touch.")
            .unwrap();
        let Some(name) = mod_buttons::placement_name(&state.mod_buttons, layout_name) else {
            continue;
        };
        let (origin, factory_scale) = factory_geometry(hit, available);
        let (desired, scale) = if let Some(editor) = &state.editor {
            editor
                .rectangles()
                .find(|(id, _)| *id == name)
                .map_or((origin, factory_scale), |(_, r)| {
                    ([r[0], r[1]], r[2] / hit.rect.w.max(f64::EPSILON))
                })
        } else {
            saved.position(&name).map_or_else(
                || (origin, factory_scale),
                |position| {
                    let size = [hit.rect.w * factory_scale, hit.rect.h * factory_scale];
                    let scale = fitted_scale(saved.scale(&name), size, available);
                    let at = std::array::from_fn(|axis| {
                        f64::from(position[axis]) * (available[axis] - size[axis] * scale).max(0.)
                    });
                    (at, factory_scale * scale)
                },
            )
        };
        let shift = [desired[0] - hit.rect.x, desired[1] - hit.rect.y];
        if shift != [0., 0.] {
            view.drags.insert(hit.key.clone(), shift);
        }
        scales.push((layout_name.to_owned(), scale));
    }
    scales
}

/// The uniform scale `place_controls` reported for a painted control, or `1`.
pub(super) fn scale_of(scales: &[(String, f64)], hit: &HitRegion) -> f64 {
    hit.pressed
        .as_deref()
        .and_then(|pressed| pressed.strip_prefix("cinnabar.touch."))
        .and_then(|name| scales.iter().find(|(scaled, _)| scaled == name))
        .map_or(1., |(_, scale)| *scale)
}

/// The saved scale of a control of factory `size`, reduced until it fits inside `viewport`.
pub(super) fn fitted_scale(saved: f32, size: [f64; 2], viewport: [f64; 2]) -> f64 {
    f64::from(saved)
        .min(viewport[0] / size[0])
        .min(viewport[1] / size[1])
}

/// Sizes height-relative controls by the shorter safe dimension and fits their factory position.
pub(super) fn factory_geometry(hit: &HitRegion, viewport: [f64; 2]) -> ([f64; 2], f64) {
    let id = control_id(hit.pressed.as_deref());
    let scales_with_viewport = matches!(
        id,
        Some(
            touch::JOYSTICK
                | touch::DPAD
                | touch::JUMP
                | touch::SPRINT
                | touch::SNEAK
                | touch::ATTACK
                | touch::USE
        )
    );
    let scale = if scales_with_viewport {
        (viewport[0] / viewport[1]).min(1.)
    } else {
        1.
    };
    let mut origin = [hit.rect.x, hit.rect.y];
    if scale < 1. || id == Some(touch::DPAD) {
        let size = [hit.rect.w, hit.rect.h];
        let scaled = size.map(|side| side * scale);
        origin = std::array::from_fn(|axis| {
            (origin[axis] + (size[axis] - scaled[axis]) / 2.)
                .clamp(0., (viewport[axis] - scaled[axis]).max(0.))
        });
    }
    (origin, scale)
}

/// Places the dropdown below its movable trigger, or above it when space is short.
pub(super) fn place_dropdown(
    base: Option<&EngineFrame>,
    view: &mut ViewState,
    scales: &[(String, f64)],
    content: [f32; 2],
    px: f32,
) {
    let Some(base) = base else {
        return;
    };
    let Some(trigger) = base
        .hits
        .iter()
        .find(|hit| control_id(hit.pressed.as_deref()) == Some(touch::UTILITIES))
    else {
        return;
    };
    let Some(first) = base
        .hits
        .iter()
        .find(|hit| control_id(hit.pressed.as_deref()) == Some(touch::DEBUG_OVERLAY))
    else {
        return;
    };
    let Some(last) = base
        .hits
        .iter()
        .find(|hit| control_id(hit.pressed.as_deref()) == Some(touch::EMOTE))
    else {
        return;
    };
    let shift = view.drags.get(&trigger.key).copied().unwrap_or_default();
    let viewport = content.map(|size| f64::from(size / px));
    let width = first.rect.w;
    let height = last.rect.y + last.rect.h - first.rect.y;
    let x = (trigger.rect.x + shift[0]).clamp(0., (viewport[0] - width).max(0.));
    let below = trigger.rect.y + shift[1] + trigger.rect.h * scale_of(scales, trigger) + 2.;
    let y = if below + height <= viewport[1] {
        below
    } else {
        (trigger.rect.y + shift[1] - height - 2.).max(0.)
    };
    let Some(dropdown) = base
        .hits
        .iter()
        .find(|hit| hit.name == "utilities_dropdown")
    else {
        return;
    };
    // A stack's children are packed; translate the whole surface.
    view.drags
        .insert(dropdown.key.clone(), [x - first.rect.x, y - first.rect.y]);
}
