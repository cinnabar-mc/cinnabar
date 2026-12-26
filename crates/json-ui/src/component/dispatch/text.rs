//! Typed input and screen-driven updates to edit boxes.

use super::{Dispatch, Dispatcher, deselect, reachable, text_event};
use crate::component::edit::{CharOutcome, type_text, write_text};
use crate::input::HitRegion;
use crate::layout::TextMeasure;
use crate::state::ViewState;

impl Dispatcher {
    /// Typed text for the selected edit box and any `always_listening` one.
    pub fn text(
        &mut self,
        regions: &[HitRegion],
        view: &mut ViewState,
        input: &str,
        measure: Option<&dyn TextMeasure>,
    ) -> Dispatch {
        let mut out = Dispatch::default();
        let components = &mut view.components;
        let selected = components.selected().map(str::to_owned);
        for region in reachable(regions).filter(|region| region.enabled) {
            let Some(meta) = &region.widget.edit else {
                continue;
            };
            if selected.as_deref() != Some(region.key.as_str()) && !meta.always_listening {
                continue;
            }
            out.consumed = true;
            let edit = components.edit_mut(&region.key, &meta.text);
            match type_text(meta, edit, input, measure) {
                CharOutcome::Changed => {
                    let text = edit.text.clone();
                    write_text(region, &text, true, components);
                    out.events.push(text_event(region, &text, false));
                }
                CharOutcome::Enter if meta.can_be_deselected => {
                    deselect(region, components, &mut out);
                }
                _ => {}
            }
        }
        out
    }

    /// A screen controller's text for the edit boxes whose `text_box_name` is `name`, as vanilla
    /// sets an edit box's text: it replaces the text, cut to `max_length` characters, keeps each
    /// box's selection, and raises no event.
    pub fn set_edit_text(
        &mut self,
        regions: &[HitRegion],
        view: &mut ViewState,
        name: &str,
        text: &str,
    ) -> Dispatch {
        let components = &mut view.components;
        for region in regions {
            let Some(meta) = &region.widget.edit else {
                continue;
            };
            if meta.name.as_deref() != Some(name) {
                continue;
            }
            let limit = usize::try_from(meta.max_length).unwrap_or(0);
            let cut: String = text.chars().take(limit).collect();
            let selected = components.selected() == Some(region.key.as_str());
            let edit = components.edit_mut(&region.key, &meta.text);
            edit.caret = cut.chars().count();
            edit.text.clone_from(&cut);
            write_text(region, &cut, selected, components);
        }
        Dispatch::default()
    }
}
