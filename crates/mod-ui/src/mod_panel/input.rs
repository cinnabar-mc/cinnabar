use super::*;

impl ModUi {
    /// Returns whether the panel lost hover or capture.
    pub fn cancel_mod_panel_pointer_input(&mut self) -> bool {
        self.mod_panel
            .as_mut()
            .is_some_and(ModPanel::cancel_pointer_input)
    }

    /// Returns None for an idle pointer. Hover and release can redraw without emitting events.
    pub fn update_mod_panel_pointer(
        &mut self,
        position: [f32; 2],
        pressed: bool,
        held: bool,
    ) -> Option<Vec<Event>> {
        let panel = self.mod_panel.as_mut()?;
        if !panel.open || !position.iter().all(|value| value.is_finite()) {
            return panel.cancel_pointer_input().then(Vec::new);
        }
        if !pressed
            && panel.pointer == Some(position)
            && panel.held == held
            && (held || panel.view.pressed.is_none())
            && !(panel.panel.motion && panel.motion.active())
            && !matches!(&panel.edit, Some(edit::Editor::Field { state, .. }) if state.dragging)
        {
            return None;
        }
        Some(panel.pointer_events(position, pressed, held, !self.reduced_motion))
    }
}

/// A pointer press on a declared control and its hit box in panel units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Press {
    pub(super) control: usize,
    pub(super) rect: [f32; 4],
    /// Drawn panel units to the box's layout coordinates, `[a, b, c, d, e, f]`.
    pub(super) to_local: [f32; 6],
    pub(super) held: bool,
}

impl ModPanel {
    /// Releases captured movement and visual pointer states without closing the panel.
    pub(super) fn cancel_pointer_input(&mut self) -> bool {
        let mut changed = self.drag.take().is_some()
            | self.vector_drag.take().is_some()
            | self.scroll_drag.take().is_some()
            | self.pointer.take().is_some()
            | std::mem::take(&mut self.held)
            | self.view.hovered.take().is_some()
            | self.view.pressed.take().is_some()
            | self.view.pointer.take().is_some();
        if let Some(press) = &mut self.press {
            changed |= std::mem::take(&mut press.held);
        }
        if let Some(edit::Editor::Field { state, .. }) = &mut self.edit {
            changed |= std::mem::take(&mut state.dragging);
        }
        changed
    }

    /// Routes one pointer sample through the last frame's hits; `exit` lets a close action
    /// play the surface's exit transitions.
    fn pointer_events(
        &mut self,
        position: [f32; 2],
        pressed: bool,
        held: bool,
        exit: bool,
    ) -> Vec<Event> {
        // A press stays held wherever the pointer goes, inside or outside the panel, until the
        // button is released.
        if pressed {
            self.press = None;
        } else if !held && let Some(press) = &mut self.press {
            press.held = false;
        }
        if let Some(edit::Editor::Field { state, .. }) = &mut self.edit
            && state.dragging
        {
            if !pressed {
                state.place_cursor(position[0], true);
                if held {
                    return Vec::new();
                }
            }
            state.dragging = false;
        }
        let Some(frame) = self.frame.as_ref() else {
            return Vec::new();
        };
        self.pointer = Some(position);
        self.held = held;
        let point = [
            f64::from((position[0] - frame.origin[0]) / frame.scale),
            f64::from((position[1] - frame.origin[1]) / frame.scale),
        ];
        if self.scroll_pointer(point, pressed, held) {
            self.drag = None;
            self.vector_drag = None;
            return Vec::new();
        }
        if let Some(events) = self.vector_pointer(point, pressed, held) {
            return events;
        }
        let Some(frame) = self.frame.as_ref() else {
            return Vec::new();
        };
        let hit = json_ui::hit_test(&frame.hits, point);
        let hovered = hit.map(|hit| hit.key.as_str());
        if self.view.hovered.as_deref() != hovered {
            self.view.hovered = hovered.map(str::to_owned);
            self.motion_data_dirty = true;
        }
        if pressed {
            self.view.pressed = hovered.map(str::to_owned);
        } else if !held {
            self.view.pressed = None;
        }
        if !held && !pressed {
            self.drag = None;
        }
        let action = pressed
            .then(|| hit.and_then(|hit| hit.pressed.as_deref()))
            .flatten();
        if pressed {
            self.press = hit
                .zip(
                    action
                        .and_then(|action| {
                            action
                                .strip_prefix("mod.control:")
                                .or_else(|| action.strip_prefix("mod.edit:"))
                        })
                        .and_then(|index| index.parse::<usize>().ok()),
                )
                .and_then(|(hit, control)| {
                    // A hit transform is invertible: a collapsed one takes no presses.
                    let local = hit
                        .transform
                        .map_or(Some(json_ui::transform::Affine::IDENTITY), |t| t.inverse())?;
                    let [a, b, c, d] = local.linear;
                    let [e, f] = local.translation;
                    Some(Press {
                        control,
                        rect: [hit.rect.x, hit.rect.y, hit.rect.w, hit.rect.h].map(|v| v as f32),
                        to_local: [a, b, c, d, e, f].map(|v| v as f32),
                        held,
                    })
                });
        }
        if pressed {
            if action == Some("mod.dismiss") {
                self.cancel_edit();
                return Vec::new();
            }
            if action == Some("mod.editor") {
                if let Some(edit::Editor::Field { state, .. }) = &mut self.edit {
                    state.place_cursor(position[0], false);
                    state.dragging = held;
                }
                return Vec::new();
            }
            if let Some(index) = action
                .and_then(|action| action.strip_prefix("mod.edit:"))
                .and_then(|index| index.parse::<usize>().ok())
            {
                if !self.panel.capture_key
                    || matches!(self.panel.controls.get(index), Some(Control::Text { .. }))
                {
                    let rect = hit.map(|hit| [hit.rect.x, hit.rect.y, hit.rect.w, hit.rect.h]);
                    if let Some(rect) = rect {
                        self.open_editor(index, rect);
                    }
                }
                return Vec::new();
            }
            if let Some(index) = action
                .and_then(|action| action.strip_prefix("mod.control:"))
                .and_then(|index| index.parse::<usize>().ok())
                && matches!(self.panel.controls.get(index), Some(Control::Text { .. }))
            {
                if let Some(hit) = hit {
                    self.open_editor(index, [hit.rect.x, hit.rect.y, hit.rect.w, hit.rect.h]);
                }
                return Vec::new();
            }
            if self.edit.is_some() {
                self.cancel_edit();
                return Vec::new();
            }
        }
        if action == Some("mod.close") {
            self.close(exit);
            return Vec::new();
        }
        let selected = action
            .and_then(|action| action.strip_prefix("mod.control:"))
            .and_then(|index| index.parse::<usize>().ok());
        if let Some(index) = selected {
            self.drag = matches!(self.panel.controls.get(index), Some(Control::Slider { .. }))
                .then_some(index);
        }
        let index = selected.or(self.drag.filter(|_| held));
        let Some(index) = index else {
            return Vec::new();
        };
        let Some(control) = self.panel.controls.get_mut(index) else {
            return Vec::new();
        };
        let value = match control {
            Control::Toggle { value, .. } if pressed => {
                *value = !*value;
                f32::from(u8::from(*value))
            }

            Control::Button { .. } | Control::Keybind { .. } if pressed => 1.0,
            Control::Slider {
                value,
                min,
                max,
                step,
                ..
            } => {
                let action = format!("mod.control:{index}");
                let Some(region) = frame
                    .hits
                    .iter()
                    .find(|hit| hit.pressed.as_deref() == Some(&action))
                else {
                    self.drag = None;
                    return Vec::new();
                };
                let raw = *min + region.fraction_at(region.local(point)[0]) as f32 * (*max - *min);
                let next = (*min + ((raw - *min) / *step).round() * *step).clamp(*min, *max);
                if *value == next {
                    return Vec::new();
                }
                *value = next;
                next
            }
            _ => return Vec::new(),
        };
        let event = Event {
            id: control.id().to_owned(),
            value,
        };
        self.refresh_data();
        vec![event]
    }
}
