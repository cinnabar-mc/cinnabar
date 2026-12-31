//! Binding a form over templates kept from earlier forms matches resolving them again.

use json_ui::{
    ActionElement, ActionForm, Catalog, Components, Context, CustomElement, CustomForm, FormButton,
    FormModel, FormTemplates, LayoutEnv, ModalForm, ResolvedControl, TextMeasure, TextureMeta,
    TextureSource, ViewState, bind_form_over, render_bound,
};
use serde_json::json;

struct Metrics;

impl TextMeasure for Metrics {
    fn extent(&self, text: &str) -> [f64; 2] {
        [text.chars().count() as f64 * 6.0, 9.0]
    }
}

impl TextureSource for Metrics {
    fn texture(&self, _: &str) -> Option<TextureMeta> {
        None
    }
}

/// Layouts chosen by title, factory items under `$vars`, and labels that read what only the
/// popup's context sets; `screen` routes them through a content factory of its own.
fn catalog(screen: bool, greeting: &str) -> Catalog {
    let titled = |name: &str, title: &str| {
        json!({ name: {
            "type": "label", "size": [100, 10], "visible": false, "text": "#title_text",
            "bindings": [
                { "binding_name": "#title_text" },
                { "binding_type": "view", "source_property_name": format!("(#title_text = '{title}')"),
                  "target_property_name": "#visible" }
            ]
        }})
    };
    let mut file = json!({
        "namespace": "server_form",
        "item": {
            "type": "panel", "size": ["100%", 10], "$suffix|default": "none",
            "controls": [
                { "value": { "type": "label", "text": "#custom_text",
                    "bindings": [{ "binding_name": "#custom_text", "binding_type": "collection",
                                   "binding_collection_name": "custom_form" }] } },
                { "typed": { "type": "label", "text": "#custom_input_text",
                    "bindings": [{ "binding_name": "#custom_input_text", "binding_type": "collection",
                                   "binding_collection_name": "custom_form" }] } },
                { "suffix": { "type": "label", "text": "$suffix" } }
            ]
        },
        "items": {
            "type": "stack_panel", "size": ["100%", 100], "$suffix": greeting,
            "collection_name": "custom_form",
            "factory": { "name": "buttons", "control_ids": {
                "label": "@server_form.item", "input": "@server_form.item"
            }},
            "bindings": [{ "binding_name": "#custom_form_length",
                           "binding_name_override": "#collection_length" }]
        },
        "popup_only": {
            "type": "label", "size": [50, 10],
            "$button_text_binding_type|default": "outside", "text": "$button_text_binding_type"
        },
        "custom_form": { "type": "panel", "controls": [
            titled("first", "First"), titled("second", "Second"),
            { "items@server_form.items": {} }, { "scope@server_form.popup_only": {} }
        ]},
        "long_form": { "type": "panel", "controls": [
            titled("first", "First"), { "scope@server_form.popup_only": {} }
        ]}
    });
    if screen {
        file["third_party_server_screen"] = json!({
            "type": "screen", "$screen_content": "server_form.content",
            "button_mappings": [{ "from_button_id": "button.menu_cancel",
                                  "to_button_id": greeting, "mapping_type": "global" }]
        });
        file["content"] = json!({ "type": "panel", "controls": [
            { "server_form_factory": { "type": "factory", "control_ids": {
                "long_form": "@server_form.long_form", "custom_form": "@server_form.custom_form"
            }}}
        ]});
    }
    let popup = json!({
        "namespace": "popup_dialog",
        "modal_dialog_popup": { "type": "panel", "controls": [
            { "scope@server_form.popup_only": {} },
            { "accept": { "type": "label", "text": "#modal_left_button_text",
                "bindings": [{ "binding_name": "#modal_left_button_text" }] } }
        ]}
    });
    let mut catalog = Catalog::default();
    catalog.overlay_text("ui/server_form.json", &file.to_string());
    catalog.overlay_text("ui/popup_dialog.json", &popup.to_string());
    catalog
}

fn custom(title: &str, text: &str, value: &str, rows: usize) -> FormModel {
    let input = CustomElement::Input {
        text: text.into(),
        enabled: true,
        value: value.into(),
        placeholder: String::new(),
        tooltip: String::new(),
    };
    let label = CustomElement::Label { text: text.into() };
    FormModel::Custom(CustomForm {
        title: title.into(),
        elements: std::iter::once(input).chain(vec![label; rows]).collect(),
        ..Default::default()
    })
}

fn action(title: &str) -> FormModel {
    FormModel::Action(ActionForm {
        title: title.into(),
        elements: vec![ActionElement::Button(FormButton::default())],
        ..Default::default()
    })
}

fn modal(button: &str) -> FormModel {
    FormModel::Modal(ModalForm {
        button1: button.into(),
        ..Default::default()
    })
}

/// The forms a session opens and edits, returning to each kind and layout.
fn session() -> Vec<FormModel> {
    vec![
        custom("First", "Name", "", 1),
        custom("First", "Name", "a", 1),
        custom("First", "Name", "ab", 1),
        modal("Yes"),
        custom("Second", "Name", "ab", 3),
        action("First"),
        modal("No"),
        action("Other"),
        custom("Other", "Name", "", 0),
        custom("First", "Name", "", 1),
    ]
}

fn cold(model: &FormModel, catalog: &Catalog, components: &Components) -> ResolvedControl {
    bind_form_over(
        model,
        catalog,
        &Context::desktop(),
        components,
        &mut FormTemplates::default(),
    )
    .expect("form binds")
}

#[test]
fn kept_templates_bind_every_form_as_a_fresh_resolution_does() {
    let context = Context::desktop();
    let components = Components::default();
    for screen in [true, false] {
        let catalog = catalog(screen, "hello");
        let mut templates = FormTemplates::default();
        for model in session() {
            let kept = bind_form_over(&model, &catalog, &context, &components, &mut templates);
            assert_eq!(kept, Some(cold(&model, &catalog, &components)), "{model:?}");
        }
    }
}

#[test]
fn rebinding_a_form_resolves_nothing_from_the_catalog() {
    let context = Context::desktop();
    let components = Components::default();
    let catalog = catalog(true, "hello");
    let mut templates = FormTemplates::default();
    for model in session() {
        bind_form_over(&model, &catalog, &context, &components, &mut templates);
    }
    let edited = custom("Second", "Renamed", "typed", 5);
    assert_eq!(
        bind_form_over(
            &edited,
            &Catalog::default(),
            &context,
            &components,
            &mut templates
        ),
        Some(cold(&edited, &catalog, &components))
    );
}

/// A pack worker prepares templates, so the frame that opens a session's first form must not
/// resolve anything.
#[test]
fn prepared_templates_open_every_first_form_without_the_catalog() {
    let context = Context::desktop();
    let components = Components::default();
    for screen in [true, false] {
        let catalog = catalog(screen, "hello");
        for model in session() {
            let mut templates = FormTemplates::prepare(&catalog, &context);
            let empty = Catalog::default();
            let bound = bind_form_over(&model, &empty, &context, &components, &mut templates);
            assert_eq!(
                bound,
                Some(cold(&model, &catalog, &components)),
                "{model:?}"
            );
            let route = screen.then_some("hello");
            assert_eq!(templates.screen_cancel(&empty), route);
        }
    }
}

#[test]
fn worker_bound_forms_restart_with_live_contents_and_reuse_static_controls() {
    let context = Context::desktop();
    let components = Components::default();
    for routed in [true, false] {
        let catalog = catalog(routed, "back");
        for model in session() {
            let mut templates = FormTemplates::prepare(&catalog, &context);
            let mut state = json_ui::BindState::new();
            let first = templates
                .bind_incremental(&model, &catalog, &context, &components, &mut state, None)
                .unwrap();
            assert_eq!(first.control(), &cold(&model, &catalog, &components));
            assert!(
                state.rebuilt_total() > state.rebuilt(),
                "worker bind was discarded"
            );
            let again = templates
                .bind_incremental(
                    &model,
                    &catalog,
                    &context,
                    &components,
                    &mut state,
                    Some(first),
                )
                .unwrap();
            assert_eq!(again.control(), &cold(&model, &catalog, &components));
        }
    }
}

#[test]
fn component_writes_bind_over_kept_templates_without_staying_in_them() {
    let context = Context::desktop();
    let catalog = catalog(true, "hello");
    let model = custom("First", "Name", "", 1);
    let plain = cold(&model, &catalog, &Components::default());
    let env = LayoutEnv {
        text: &Metrics,
        textures: &Metrics,
    };
    let drawn = render_bound(plain.clone(), [320.0, 180.0], &env, &ViewState::default());
    let mut written = Components::default();
    written.set_slider_value(&drawn.nodes.first().expect("a label draws").key, 0.5);

    let mut templates = FormTemplates::default();
    let mut bind =
        |components| bind_form_over(&model, &catalog, &context, components, &mut templates);
    let with_writes = bind(&written);
    assert_eq!(with_writes, Some(cold(&model, &catalog, &written)));
    assert_ne!(with_writes.as_ref(), Some(&plain));
    assert_eq!(bind(&Components::default()), Some(plain));
}

#[test]
fn an_unknown_template_stays_unbound() {
    let mut templates = FormTemplates::default();
    for _ in 0..2 {
        assert!(
            bind_form_over(
                &custom("First", "Name", "", 1),
                &Catalog::default(),
                &Context::desktop(),
                &Components::default(),
                &mut templates,
            )
            .is_none()
        );
        assert_eq!(templates.screen_cancel(&Catalog::default()), None);
    }
}
