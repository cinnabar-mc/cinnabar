use json_ui::{
    ActionElement, ActionForm, BindState, Catalog, Context, CustomElement, CustomForm, FormButton,
    FormModel, bind_form,
};
use serde_json::json;

fn model(count: usize) -> FormModel {
    FormModel::Action(ActionForm {
        elements: (0..count)
            .map(|index| {
                ActionElement::Button(FormButton {
                    text: format!("Choice {index}"),
                    image: None,
                })
            })
            .collect(),
        ..Default::default()
    })
}

fn catalog(descendants: usize) -> Catalog {
    let mut catalog = Catalog::default();
    let controls: Vec<_> = (0..descendants)
        .map(|index| json!({format!("child_{index}"): {"type":"panel"}}))
        .collect();
    catalog.overlay_text("ui/server_form.json", &json!({
        "namespace":"server_form",
        "long_form": {
            "type":"stack_panel", "collection_name":"form_buttons",
            "factory":{"name":"buttons", "control_ids":{"button":"server_form.button"}},
            "bindings":[{"binding_name":"#form_button_contents", "binding_name_override":"#collection_length"}]
        },
        "button":{"type":"button", "controls":controls}
    }).to_string());
    catalog
}

#[test]
fn over_capacity_forms_are_rejected_instead_of_publishing_a_shorter_menu() {
    assert!(
        bind_form(
            &model(BindState::new().node_limit() + 1),
            &catalog(0),
            &Context::desktop()
        )
        .is_none()
    );
}

#[test]
fn form_capacity_counts_every_descendant_in_each_button_hierarchy() {
    assert!(bind_form(&model(300), &catalog(700), &Context::desktop()).is_none());
}

#[test]
fn complete_menus_above_4096_keep_the_final_collection_cursor() {
    for count in [257usize, 300, 4_200] {
        let bound = bind_form(&model(count), &catalog(2), &Context::desktop()).unwrap();
        assert_eq!(bound.children.len(), count);
        let last = &bound.children[count - 1];
        assert_eq!(
            last.properties.get("collection_index"),
            Some(&json!(count - 1))
        );
    }
}

/// A custom form whose dropdown and multi-select list their options while open.
fn options_catalog() -> Catalog {
    let element = |name: &str| {
        let bind = |source: String, target: &str| {
            json!({
                "binding_type": "collection", "binding_collection_name": "custom_form",
                "binding_name": source, "binding_name_override": target
            })
        };
        json!({"type": "panel", "controls": [{"options": {
            "type": "stack_panel", "collection_name": name,
            "factory": {"name": "options", "control_name": "server_form.option"},
            "bindings": [
                bind(format!("#{name}"), "#visible"),
                bind(format!("#{name}_length"), "#collection_length")
            ]
        }}]})
    };
    let mut catalog = Catalog::default();
    catalog.overlay_text(
        "ui/server_form.json",
        &json!({
            "namespace": "server_form",
            "custom_form": {
                "type": "stack_panel", "collection_name": "custom_form",
                "factory": {"name": "elements", "control_ids": {
                    "dropdown": "server_form.dropdown",
                    "multiselect": "server_form.multiselect"
                }}
            },
            "dropdown": element("custom_dropdown"),
            "multiselect": element("custom_multiselect"),
            "option": {"type": "panel"}
        })
        .to_string(),
    );
    catalog
}

// Options past 4,096 neither refuse the form nor get cut, and cost no controls while closed.
#[test]
fn dropdowns_and_multi_selects_list_every_option_past_4096() {
    const OPTIONS: usize = 4_200;
    let catalog = options_catalog();
    let options: Vec<_> = (0..OPTIONS)
        .map(|index| format!("Option {index}"))
        .collect();
    for open in [false, true] {
        let model = FormModel::Custom(CustomForm {
            elements: vec![
                CustomElement::Dropdown {
                    text: "Mode".into(),
                    options: options.clone(),
                    index: 0,
                    open,
                    tooltip: String::new(),
                },
                CustomElement::MultiSelect {
                    text: "Channels".into(),
                    options: options.clone(),
                    selected: vec![0],
                    open,
                    tooltip: String::new(),
                },
            ],
            ..Default::default()
        });
        let bound = bind_form(&model, &catalog, &Context::desktop()).unwrap();
        assert_eq!(bound.children.len(), 2);
        for element in &bound.children {
            let list = element.child("options").unwrap();
            assert_eq!(list.children.len(), if open { OPTIONS } else { 0 });
            if let Some(last) = list.children.last() {
                assert_eq!(
                    last.properties.get("collection_index"),
                    Some(&json!(OPTIONS - 1))
                );
            }
        }
    }
}
