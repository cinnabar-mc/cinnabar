//! Live state for a form drawn by the JSON-UI engine: the caller-held view state
//! (hover, press, focus, scroll) plus each custom-form element's current value,
//! seeded from the decoded defaults and edited by input until submission.

use std::sync::Arc;

use json_ui::ViewState;
use protocol::{CustomFormValue, ServerFormModel, slider_grid_value};

/// One custom-form element's value; decorations hold `None` so indexes align.
#[derive(Debug, Clone, PartialEq)]
pub enum FormValue {
    None,
    Toggle(bool),
    /// The slider's actual value (already snapped to its step).
    Slider(f64),
    Step(i32),
    Dropdown(i32),
    Text(String),
    MultiSelect(Vec<i32>),
}

impl From<CustomFormValue> for FormValue {
    fn from(value: CustomFormValue) -> Self {
        match value {
            CustomFormValue::Null => Self::None,
            CustomFormValue::Toggle(on) => Self::Toggle(on),
            CustomFormValue::Slider(value) => Self::Slider(value),
            CustomFormValue::Step(index) => Self::Step(index),
            CustomFormValue::Dropdown(index) => Self::Dropdown(index),
            CustomFormValue::Input(text) => Self::Text(text),
            CustomFormValue::MultiSelect(indexes) => Self::MultiSelect(indexes.to_vec()),
        }
    }
}

/// A pointer drag the engine path is tracking.
#[derive(Debug, Clone, PartialEq)]
pub enum FormDrag {
    /// A scrollbar box: the scroll view key and the pointer's last position along its axis.
    ScrollBox { view: String, last: f64 },
    /// A `draggable` control: its key and the pointer's last position.
    Control { key: String, last: [f64; 2] },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FormEngineState {
    pub view: ViewState,
    pub values: Vec<FormValue>,
    /// Expanded dropdowns retain their own option lists.
    pub open_dropdowns: std::collections::BTreeSet<usize>,
    /// Expanded multiselects retain independent option lists.
    pub open_multiselects: std::collections::BTreeSet<usize>,
    /// Sliders whose last change set a track position.
    pub position_sliders: std::collections::BTreeSet<usize>,
    pub drag: Option<FormDrag>,
    /// A touch pan on this scroll view key, with the pointer's last position.
    pub scroll_touch: Option<(String, [f64; 2])>,
    /// When scroll dynamics last stepped.
    pub scroll_clock: Option<web_time::Instant>,
    /// The template's input components (mappings, hover, slider tracks).
    pub dispatcher: json_ui::Dispatcher,
    /// App-clock seconds at the last input frame, for caret blinks.
    pub clock: f64,
    /// The pointer's virtual position in the last input frame.
    pub pointer_at: Option<[f64; 2]>,
    /// Where the pointer rested when the keyboard last moved focus. Until the pointer moves,
    /// presses or scrolls, hover follows keyboard focus rather than the resting pointer.
    pub keyboard_hover: Option<Option<[f64; 2]>>,
}

impl FormEngineState {
    /// Drops transient input without changing the retained form or its draft. Whether any was
    /// held.
    pub fn cancel_pointer_input(&mut self) -> bool {
        let mut held = self.clear_pointer_activation();
        self.scroll_clock = None;
        for scroll in self.view.scroll_state.values_mut() {
            held |= scroll.motion.take().is_some();
        }
        held
    }

    /// Clears control capture after a pan while preserving its released scroll motion. Whether
    /// any was held.
    pub(super) fn clear_pointer_activation(&mut self) -> bool {
        // The dispatcher also retains slider tracks, gestures and button edges.
        // Reset them without dispatching a release that could submit the form.
        self.dispatcher = json_ui::Dispatcher::default();
        self.view.hovered.take().is_some()
            | self.view.pressed.take().is_some()
            | self.view.pointer.take().is_some()
            | self.drag.take().is_some()
            | self.scroll_touch.take().is_some()
    }

    pub fn for_model(model: &ServerFormModel) -> Self {
        let values = match model {
            ServerFormModel::Custom(form) => form
                .elements
                .iter()
                .map(|element| element.initial_value().into())
                .collect(),
            _ => Vec::new(),
        };
        Self {
            values,
            ..Self::default()
        }
    }

    /// The response array, one entry per element in wire order.
    pub fn submission(&self) -> Arc<[CustomFormValue]> {
        self.values
            .iter()
            .map(|value| match value {
                FormValue::None => CustomFormValue::Null,
                FormValue::Toggle(on) => CustomFormValue::Toggle(*on),
                FormValue::Slider(value) => CustomFormValue::Slider(*value),
                FormValue::Step(index) => CustomFormValue::Step(*index),
                FormValue::Dropdown(index) => CustomFormValue::Dropdown(*index),
                FormValue::MultiSelect(indexes) => {
                    CustomFormValue::MultiSelect(indexes.clone().into())
                }
                FormValue::Text(text) => CustomFormValue::Input(text.clone()),
            })
            .collect()
    }
}

/// Returns the float track position, or zero for a collapsed range.
pub(crate) fn slider_fraction(min: f64, max: f64, current: f64) -> f64 {
    let (min, max, current) = (min as f32, max as f32, current as f32);
    if max > min {
        f64::from((current - min) / (max - min))
    } else {
        0.0
    }
}

/// Snaps a drag position with float arithmetic, retaining the result as a JSON number.
pub fn slider_value_at(min: f64, max: f64, step: f64, fraction: f64) -> f64 {
    f64::from(slider_grid_value(
        min as f32,
        max as f32,
        step as f32,
        fraction as f32,
        0.0,
    ))
}

/// Advances an unchanged snapped value by one step when directional input moves.
pub(super) fn slider_value_after_step(
    min: f64,
    max: f64,
    step: f64,
    fraction: f64,
    current: f64,
) -> f64 {
    const CHANGE_THRESHOLD: f32 = 1e-5;
    let (min, max, step, fraction, current) = (
        min as f32,
        max as f32,
        step as f32,
        fraction as f32,
        current as f32,
    );
    let snapped = slider_grid_value(min, max, step, fraction, 0.0);
    let delta = fraction - (current - min) / (max - min);
    let nudge = if delta.abs() > CHANGE_THRESHOLD && (snapped - current).abs() <= CHANGE_THRESHOLD {
        if delta > 0.0 { 1.0 } else { -1.0 }
    } else {
        0.0
    };
    f64::from(slider_grid_value(min, max, step, fraction, nudge))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_drags_snap_to_the_step_grid() {
        assert_eq!(slider_value_at(0.0, 10.0, 2.0, 0.34), 4.0);
        assert_eq!(slider_value_at(0.0, 10.0, 2.0, 1.0), 10.0);
        assert_eq!(slider_value_at(5.0, 5.0, 1.0, 0.7), 5.0);
    }

    #[test]
    fn submission_keeps_decorations_as_nulls_in_order() {
        let state = FormEngineState {
            values: vec![
                FormValue::None,
                FormValue::Toggle(true),
                FormValue::Text("hi".into()),
            ],
            ..FormEngineState::default()
        };
        assert_eq!(
            state.submission().as_ref(),
            [
                CustomFormValue::Null,
                CustomFormValue::Toggle(true),
                CustomFormValue::Input("hi".into())
            ]
        );
    }

    #[test]
    fn pointer_cancellation_preserves_form_values_focus_and_scroll_position() {
        let mut state = FormEngineState {
            values: vec![FormValue::Text("unsent draft".into())],
            open_dropdowns: [0].into_iter().collect(),
            ..Default::default()
        };
        state.view.focused = Some("editor".into());
        state.view.hovered = Some("slider".into());
        state.view.pressed = Some("slider".into());
        state.view.pointer = Some([12.0, 13.0]);
        state.view.scroll.insert("list".into(), 25.0);
        state.drag = Some(FormDrag::Control {
            key: "slider".into(),
            last: [12.0, 13.0],
        });
        state.scroll_touch = Some(("list".into(), [12.0, 13.0]));
        assert!(state.cancel_pointer_input());
        assert_eq!(state.values, vec![FormValue::Text("unsent draft".into())]);
        assert!(state.open_dropdowns.contains(&0));
        assert_eq!(state.view.focused.as_deref(), Some("editor"));
        assert_eq!(state.view.scroll.get("list"), Some(&25.0));
        assert!(state.drag.is_none() && state.scroll_touch.is_none());
        assert!(state.view.pressed.is_none() && state.view.hovered.is_none());
        assert!(state.view.pointer.is_none());
        assert_eq!(state.dispatcher, json_ui::Dispatcher::default());
        assert!(!state.cancel_pointer_input(), "nothing is left to drop");
    }
}

#[cfg(test)]
mod float_precision_tests {
    use super::slider_value_at;

    #[test]
    fn slider_responses_use_native_float_precision() {
        assert_eq!(slider_value_at(0.0, 1.0, 0.1, 0.3), f64::from(0.3_f32));
    }
}
