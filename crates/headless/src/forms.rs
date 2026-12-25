//! The open server form, its answers, and the busy replies owed to forms that could not open.

use crate::messages::bounded;
use anyhow::{Context, Result, bail, ensure};
use client_session::PacketSendError;
use developer_control::protocol::FormAnswer;
use protocol::{
    CustomForm, CustomFormElement, CustomFormValue, FormControlLock, FormKind, FormRequestEvent,
    ModalFormResponseSelection, Packet, ServerFormModel, custom_form_submit_response,
    modal_form_busy_response, modal_form_cancel_response, modal_form_submit_response,
    slider_grid_value,
};
use serde_json::{Value, json};
use std::collections::VecDeque;

#[derive(Default)]
pub struct Forms {
    open: Option<FormRequestEvent>,
    /// Forms refused because a screen was already up, oldest first.
    busy: VecDeque<u32>,
}

impl Forms {
    /// Whether this client can show a form of `kind`. NPC dialogues answer through their actor,
    /// and settings forms belong to a screen this client lacks.
    pub fn shows(kind: FormKind) -> bool {
        !matches!(kind, FormKind::NpcDialogue | FormKind::ServerSettings)
    }

    /// Opens `form`, or owes it a busy reply while another form or screen is up.
    pub fn receive(&mut self, form: FormRequestEvent, other_screen: bool) {
        if other_screen || self.is_open() {
            self.busy.push_back(form.form_id);
        } else {
            self.open = Some(form);
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Drops the open form and every owed reply, which a dimension change makes void.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Sends `answer` and closes the form. A refused or unsent answer leaves it open.
    pub fn respond(
        &mut self,
        form_id: u32,
        answer: &FormAnswer,
        send: impl FnOnce(Packet) -> Result<(), PacketSendError>,
    ) -> Result<()> {
        let form = self.open.as_ref().context("no form is open")?;
        ensure!(
            form.form_id == form_id,
            "form {form_id} is not open; form {} is",
            form.form_id
        );
        send(response(form, answer)?)?;
        self.open = None;
        Ok(())
    }

    /// Sends the busy replies owed, keeping those a full queue refuses.
    pub fn flush(
        &mut self,
        mut send: impl FnMut(Packet) -> Result<(), PacketSendError>,
    ) -> Result<()> {
        while let Some(&form_id) = self.busy.front() {
            match send(modal_form_busy_response(form_id)) {
                Ok(()) => self.busy.pop_front(),
                Err(PacketSendError::Full(_)) => break,
                Err(error) => bail!(error),
            };
        }
        Ok(())
    }

    /// The open form when its title or JSON contains `matches`.
    pub fn find(&self, matches: &str) -> Option<Value> {
        self.open
            .as_ref()
            .filter(|form| {
                form.json.contains(matches)
                    || form.title.as_deref().is_some_and(|t| t.contains(matches))
            })
            .map(report)
    }

    /// The open form for `state`, or null.
    pub fn report(&self) -> Value {
        json!(self.open.as_ref().map(report))
    }
}

fn report(form: &FormRequestEvent) -> Value {
    json!({
        "id": form.form_id,
        "kind": format!("{:?}", form.kind),
        "title": form.title.as_deref().map(bounded),
        "content": bounded(&form.json),
    })
}

/// Encodes `answer` as the graphical client does, or names why `form` cannot take it.
fn response(form: &FormRequestEvent, answer: &FormAnswer) -> Result<Packet> {
    let id = form.form_id;
    let menu = |index: u32, buttons: usize| {
        ensure!(
            usize::try_from(index).is_ok_and(|index| index < buttons),
            "the menu has {buttons} buttons"
        );
        Ok(modal_form_submit_response(
            id,
            ModalFormResponseSelection::ButtonIndex(index),
        ))
    };
    match (answer, &form.model) {
        (FormAnswer::Close, _) => Ok(modal_form_cancel_response(id)),
        (FormAnswer::Button { index }, ServerFormModel::TextMenu(form)) => {
            menu(*index, form.buttons.len())
        }
        (FormAnswer::Button { index }, ServerFormModel::ElementMenu(form)) => {
            menu(*index, form.button_count())
        }
        (FormAnswer::Confirm { accept }, ServerFormModel::Modal(_)) => Ok(
            modal_form_submit_response(id, ModalFormResponseSelection::ModalButton(*accept)),
        ),
        (FormAnswer::Submit { values }, ServerFormModel::Custom(form)) => {
            Ok(custom_form_submit_response(id, &submitted(form, values)?))
        }
        _ => bail!("a {:?} form does not take that answer", form.kind),
    }
}

/// Resolves one value per element of `form`.
fn submitted(form: &CustomForm, values: &[Value]) -> Result<Vec<CustomFormValue>> {
    ensure!(
        values.len() == form.elements.len(),
        "the form has {} elements and needs a value for each",
        form.elements.len()
    );
    form.elements
        .iter()
        .zip(values)
        .enumerate()
        .map(|(index, (element, value))| {
            element_value(element, value).with_context(|| format!("element {index}"))
        })
        .collect()
}

/// The value `element` submits once set to `value`; null leaves it as the server sent it. Only
/// values its control can reach are accepted.
fn element_value(element: &CustomFormElement, value: &Value) -> Result<CustomFormValue> {
    use CustomFormElement as Element;
    if value.is_null() {
        return Ok(element.initial_value());
    }
    let lock = match element {
        Element::Toggle { control_locked, .. }
        | Element::Slider { control_locked, .. }
        | Element::StepSlider { control_locked, .. }
        | Element::Input { control_locked, .. } => *control_locked,
        _ => FormControlLock::None,
    };
    ensure!(lock.is_enabled(true), "the server locked this control");
    let option = |value: &Value, options: usize| {
        value
            .as_u64()
            .and_then(|index| i32::try_from(index).ok())
            .filter(|index| usize::try_from(*index).is_ok_and(|index| index < options))
            .with_context(|| format!("expected an option index below {options}"))
    };
    match element {
        Element::Label { .. } | Element::Header { .. } | Element::Divider => {
            bail!("expected null, since nothing here can be set")
        }
        Element::Toggle { .. } => value
            .as_bool()
            .map(CustomFormValue::Toggle)
            .context("expected true or false"),
        Element::Slider { min, max, step, .. } => value
            .as_f64()
            .and_then(|wanted| slider_value([min.get(), max.get(), step.get()], wanted))
            .map(CustomFormValue::Slider)
            .context("expected a number the slider can stop at"),
        Element::StepSlider { steps, .. } => option(value, steps.len()).map(CustomFormValue::Step),
        Element::Dropdown { options, .. } => {
            option(value, options.len()).map(CustomFormValue::Dropdown)
        }
        Element::MultiSelect { options, .. } => {
            let mut indexes = value
                .as_array()
                .context("expected a list of option indexes")?
                .iter()
                .map(|value| option(value, options.len()))
                .collect::<Result<Vec<_>>>()?;
            // Edited selections submit in option order.
            indexes.sort_unstable();
            indexes.dedup();
            Ok(CustomFormValue::MultiSelect(indexes.into()))
        }
        Element::Input { .. } => value
            .as_str()
            .map(|text| CustomFormValue::Input(text.to_owned()))
            .context("expected text"),
    }
}

/// The exact value a slider submits when it stops at `wanted`, or `None` off its grid.
fn slider_value(range: [f64; 3], wanted: f64) -> Option<f64> {
    let [min, max, step] = range.map(|value| value as f32);
    let wanted = wanted as f32;
    let fraction = if max > min {
        (wanted - min) / (max - min)
    } else {
        0.
    };
    let value = slider_grid_value(min, max, step, fraction, 0.);
    ((value - wanted).abs() <= step * 0.01).then_some(f64::from(value))
}

#[cfg(test)]
mod tests;
