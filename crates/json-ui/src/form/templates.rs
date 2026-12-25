//! The resolved controls a server form binds, kept while only its contents change.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{
    ActionElement, ActionForm, ButtonImage, CustomElement, CustomForm, FormButton, FormModel,
    ModalForm, ResolveCache, bind_form_over, form_context, form_factory_id, form_template,
};
use crate::catalog::Catalog;
use crate::tree::ResolvedControl;
use crate::vanilla::{Button, Reference, Variable};
use crate::{Context, resolve};

/// Each form kind's resolved root and factory prototypes, plus the form screen's own Escape
/// route. Belongs to one catalog and base context: replace it when either changes.
#[derive(Debug, Default)]
pub struct FormTemplates {
    /// Keyed by [`form_template`], which names a form's kind.
    kinds: BTreeMap<&'static str, FormTemplate>,
    screen_cancel: Option<Option<String>>,
}

/// One form kind's resolution under its own context.
#[derive(Debug)]
pub(super) struct FormTemplate {
    pub(super) context: Context,
    pub(super) root: Option<Arc<ResolvedControl>>,
    /// The id the screen's content factory creates; none when `root` is the bare template.
    pub(super) factory_id: Option<&'static str>,
    pub(super) prototypes: ResolveCache,
}

impl FormTemplates {
    /// Resolves every form kind and the controls its elements create, so a session's first form
    /// only binds. Off the frame thread this costs what that form otherwise would on it.
    pub fn prepare(catalog: &Catalog, base: &Context) -> Self {
        let mut templates = Self::default();
        let components = crate::Components::default();
        for model in samples() {
            bind_form_over(&model, catalog, base, &components, &mut templates);
        }
        templates.screen_cancel(catalog);
        templates
    }

    /// `model`'s kind, resolved on its first use.
    pub(super) fn get(
        &mut self,
        model: &FormModel,
        catalog: &Catalog,
        base: &Context,
    ) -> &FormTemplate {
        self.kinds
            .entry(form_template(model))
            .or_insert_with(|| FormTemplate::new(model, catalog, base))
    }

    /// Where the form screen routes `button.menu_cancel` (Escape), from its own
    /// global mappings, which sit above the content a form renders.
    pub fn screen_cancel(&mut self, catalog: &Catalog) -> Option<&str> {
        self.screen_cancel
            .get_or_insert_with(|| screen_cancel(catalog))
            .as_deref()
    }
}

impl FormTemplate {
    /// Action and custom forms open through the screen's content factory, so a
    /// pack's screen override applies; the bare template is the fallback.
    fn new(model: &FormModel, catalog: &Catalog, base: &Context) -> Self {
        let context = form_context(model, base);
        let routed = form_factory_id(model)
            .and_then(|id| Some((screen_content(catalog, &context)?, Some(id))));
        let (root, factory_id) = match routed {
            Some((root, id)) => (Some(root), id),
            None => (
                resolve(catalog, form_template(model), &context).control,
                None,
            ),
        };
        Self {
            context,
            root: root.map(Arc::new),
            factory_id,
            prototypes: ResolveCache::default(),
        }
    }
}

/// One form of each kind holding every element, since each element creates its own control.
fn samples() -> [FormModel; 3] {
    let text = String::new;
    [
        FormModel::Action(ActionForm {
            elements: vec![
                ActionElement::Button(FormButton {
                    image: Some(ButtonImage::Path(text())),
                    ..FormButton::default()
                }),
                ActionElement::Label(text()),
                ActionElement::Header(text()),
                ActionElement::Divider,
            ],
            ..ActionForm::default()
        }),
        FormModel::Custom(CustomForm {
            elements: vec![
                CustomElement::Label { text: text() },
                CustomElement::Header { text: text() },
                CustomElement::Divider,
                CustomElement::Toggle {
                    text: text(),
                    enabled: true,
                    on: false,
                    tooltip: text(),
                },
                CustomElement::Slider {
                    text: text(),
                    enabled: true,
                    fraction: 0.0,
                    timeout: 0.0,
                    tooltip: text(),
                },
                CustomElement::StepSlider {
                    text: text(),
                    enabled: true,
                    steps: 2,
                    index: 0,
                    tooltip: text(),
                },
                CustomElement::Dropdown {
                    text: text(),
                    options: vec![text()],
                    index: 0,
                    open: true,
                    tooltip: text(),
                },
                CustomElement::MultiSelect {
                    text: text(),
                    options: vec![text()],
                    selected: Vec::new(),
                    open: true,
                    tooltip: text(),
                },
                CustomElement::Input {
                    text: text(),
                    enabled: true,
                    value: text(),
                    placeholder: text(),
                    tooltip: text(),
                },
            ],
            ..CustomForm::default()
        }),
        FormModel::Modal(ModalForm::default()),
    ]
}

/// Resolves the content factory under the form screen's selected variables.
fn screen_content(catalog: &Catalog, context: &Context) -> Option<ResolvedControl> {
    let (namespace, name) = Reference::ServerFormThirdPartyServerScreen
        .as_str()
        .split_once('.')?;
    crate::Resolver::new(catalog).resolve_variable_content(
        namespace,
        name,
        Variable::ScreenContent.as_str(),
        &context.root_env(catalog),
    )
}

/// Reads the form screen's global `button.menu_cancel` mapping.
fn screen_cancel(catalog: &Catalog) -> Option<String> {
    let (namespace, name) = Reference::ServerFormThirdPartyServerScreen
        .as_str()
        .split_once('.')?;
    let (screen, _) = crate::merge::flatten_def(catalog, namespace, name, &mut Vec::new())?;
    screen
        .props
        .get("button_mappings")?
        .as_array()?
        .iter()
        .find(|mapping| {
            mapping["from_button_id"] == Button::MenuCancel.as_str()
                && mapping["mapping_type"] == "global"
        })?
        .get("to_button_id")?
        .as_str()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// A new element kind fails these matches until the samples hold it too.
    #[test]
    fn samples_hold_every_element_kind() {
        let [
            FormModel::Action(action),
            FormModel::Custom(custom),
            FormModel::Modal(_),
        ] = samples()
        else {
            panic!("one sample for each form kind");
        };
        let action: BTreeSet<_> = (action.elements.iter())
            .map(|element| match element {
                ActionElement::Button(_) => 0,
                ActionElement::Label(_) => 1,
                ActionElement::Header(_) => 2,
                ActionElement::Divider => 3,
            })
            .collect();
        assert_eq!(action, (0..=3).collect());
        let custom: BTreeSet<_> = (custom.elements.iter())
            .map(|element| match element {
                CustomElement::Label { .. } => 0,
                CustomElement::Header { .. } => 1,
                CustomElement::Divider => 2,
                CustomElement::Toggle { .. } => 3,
                CustomElement::Slider { .. } => 4,
                CustomElement::StepSlider { .. } => 5,
                CustomElement::Dropdown { .. } => 6,
                CustomElement::MultiSelect { .. } => 7,
                CustomElement::Input { .. } => 8,
            })
            .collect();
        assert_eq!(custom, (0..=8).collect());
    }
}
