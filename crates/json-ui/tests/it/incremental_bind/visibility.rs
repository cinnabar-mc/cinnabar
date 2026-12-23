//! Visibility-scheduled bindings follow the visibility ancestors leave a control, whether its
//! subtree was dropped, kept or built while hidden.

use super::*;

/// A screen whose `label` sits in a static panel under `panel`, given the fields that show it.
fn screen(condition: &str, mut panel: Value) -> Catalog {
    panel["type"] = "panel".into();
    panel["size"] = serde_json::json!([100, 20]);
    panel["controls"] = serde_json::json!([{ "inner": {
        "type": "panel", "size": [100, 20],
        "controls": [ { "label": {
            "type": "label", "text": "#text", "size": ["default", 10],
            "property_bag": { "#text": "seed", "#ready": true },
            "bindings": [ {
                "binding_name": "#source", "binding_name_override": "#text",
                "binding_condition": condition
            } ]
        } } ]
    } }]);
    let ui = serde_json::json!({
        "namespace": "vis",
        "root": { "type": "panel", "size": ["100%", "100%"], "controls": [
            { "switch": {
                "type": "panel", "size": [0, 0],
                "bindings": [ { "binding_name": "#shown", "binding_name_override": "#on" } ]
            } },
            { "panel": panel }
        ] }
    });
    Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/vis.json"]}"#.as_slice(),
        ),
        ("ui/vis.json", ui.to_string().as_bytes()),
    ])
    .unwrap()
}

fn data(shown: bool, source: &str) -> DataSource {
    let mut data = DataSource::new();
    data.set_global("#shown", Scalar::Bool(shown));
    data.set_global("#source", Scalar::Text(source.into()));
    data
}

/// The label's text after the last refresh; `None` while its subtree is not built.
fn label(pair: &Pair) -> Option<String> {
    fn walk(control: &ResolvedControl) -> Option<String> {
        if control.name == "label" {
            return control.properties["text"].as_str().map(str::to_owned);
        }
        control.children.iter().find_map(walk)
    }
    walk(&pair.laid.as_ref().unwrap().bound)
}

/// A global binding drops the hidden subtree at once; a view hides it after it was built.
fn ways_to_hide() -> [Value; 2] {
    [
        serde_json::json!({ "bindings": [
            { "binding_name": "#shown", "binding_name_override": "#visible" }
        ] }),
        serde_json::json!({ "bindings": [
            { "binding_type": "view", "source_control_name": "switch",
              "source_property_name": "#on", "target_property_name": "#visible" }
        ] }),
    ]
}

// A panel hidden while its data changed reopened with the text of its first opening.
#[test]
fn reopening_an_ancestor_reruns_visibility_changed_bindings() {
    for panel in ways_to_hide() {
        // How many refreshes the panel stays hidden, and whether the text changes on
        // hiding or on showing.
        for hidden in 1..=3 {
            for on_hide in [false, true] {
                let step = format!("{panel}, hidden {hidden}, on hide {on_hide}");
                let catalog = screen("visibility_changed", panel.clone());
                let mut pair = Pair::new(&catalog, "vis.root", Context::desktop());
                for _ in 0..3 {
                    pair.refresh(data(true, "first"), &step);
                }
                assert_eq!(label(&pair).as_deref(), Some("first"), "{step}");
                for _ in 0..hidden {
                    pair.refresh(data(false, if on_hide { "second" } else { "first" }), &step);
                }
                pair.refresh(data(true, "second"), &step);
                assert_eq!(label(&pair).as_deref(), Some("second"), "{step}");
                // Staying shown keeps the text it reopened with.
                for text in ["third", "fourth"] {
                    pair.refresh(data(true, text), &step);
                    assert_eq!(label(&pair).as_deref(), Some("second"), "{step}");
                }
            }
        }
    }
}

// Hiding a kept subtree leaves a transition to consume, which must not rebind forever.
#[test]
fn hiding_an_ancestor_settles() {
    for panel in ways_to_hide() {
        let catalog = screen("visibility_changed", panel.clone());
        let mut pair = Pair::new(&catalog, "vis.root", Context::desktop());
        for shown in [true, false, true] {
            for _ in 0..3 {
                pair.refresh(data(shown, "text"), "settle");
            }
            assert!(!pair.incremental.0.has_pending_visibility(), "{panel}");
            let idle = pair.refresh(data(shown, "text"), "idle").rebuilt;
            assert!(idle.is_empty(), "{panel}: idle refresh rebuilt {idle:?}");
        }
    }
}

// A view naming a control inside a hidden panel builds it hidden. Once that view shows the panel,
// the bindings that waited run on the next refresh, which hosts are told to make.
#[test]
fn bindings_built_hidden_run_once_a_view_shows_their_ancestor() {
    for condition in ["visible", "always_when_visible", "visibility_changed"] {
        let catalog = screen(
            condition,
            serde_json::json!({
                "visible": false, "property_bag": { "#visible": false },
                "bindings": [
                    { "binding_type": "view", "source_control_name": "label",
                      "source_property_name": "#ready", "target_property_name": "#visible" }
                ]
            }),
        );
        let mut pair = Pair::new(&catalog, "vis.root", Context::desktop());
        pair.refresh(data(true, "text"), condition);
        assert_eq!(label(&pair).as_deref(), Some("seed"), "{condition}");
        assert!(pair.incremental.0.has_pending_visibility(), "{condition}");
        pair.refresh(data(true, "text"), condition);
        assert_eq!(label(&pair).as_deref(), Some("text"), "{condition}");
        assert!(!pair.incremental.0.has_pending_visibility(), "{condition}");
    }
}
