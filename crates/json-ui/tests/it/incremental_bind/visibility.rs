//! Visibility-scheduled bindings follow the visibility ancestors leave a control, whether its
//! subtree was dropped, kept or built while hidden.

use super::*;

/// A screen whose `label` sits in a static panel under `panel`, given the fields that show it.
fn screen(condition: &str, panel: Value) -> Catalog {
    catalog(controls(condition, panel))
}

/// [`screen`] with a `reader` outside the panel copying the label's text.
fn screen_read_outside(condition: &str, panel: Value) -> Catalog {
    let mut controls = controls(condition, panel);
    controls.push(reader());
    catalog(controls)
}

/// [`screen_read_outside`] whose `inner` panel follows `#inner_shown` through a view of its own.
fn nested_screen(condition: &str, panel: Value) -> Catalog {
    let mut controls = controls(condition, panel);
    controls[1]["panel"]["controls"][0]["inner"]["bindings"] = serde_json::json!([
        { "binding_type": "view", "source_control_name": "inner_switch",
          "source_property_name": "#on", "target_property_name": "#visible" }
    ]);
    controls.push(serde_json::json!({ "inner_switch": {
        "type": "panel", "size": [0, 0],
        "bindings": [ { "binding_name": "#inner_shown", "binding_name_override": "#on" } ]
    } }));
    controls.push(reader());
    catalog(controls)
}

fn reader() -> Value {
    serde_json::json!({ "reader": {
        "type": "label", "text": "#copy", "size": ["default", 10],
        "bindings": [
            { "binding_type": "view", "source_control_name": "label",
              "source_property_name": "#text", "target_property_name": "#copy" }
        ]
    } })
}

/// The `switch` holding `#shown` and the `panel` around the label.
fn controls(condition: &str, mut panel: Value) -> Vec<Value> {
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
    vec![
        serde_json::json!({ "switch": {
            "type": "panel", "size": [0, 0],
            "bindings": [ { "binding_name": "#shown", "binding_name_override": "#on" } ]
        } }),
        serde_json::json!({ "panel": panel }),
    ]
}

fn catalog(controls: Vec<Value>) -> Catalog {
    let ui = serde_json::json!({
        "namespace": "vis",
        "root": { "type": "panel", "size": ["100%", "100%"], "controls": controls }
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

/// The text `name` shows after the last refresh; `None` while its subtree is not built.
fn text_of(pair: &Pair, name: &str) -> Option<String> {
    fn walk(control: &ResolvedControl, name: &str) -> Option<String> {
        if control.name == name {
            return control.properties["text"].as_str().map(str::to_owned);
        }
        control.children.iter().find_map(|child| walk(child, name))
    }
    walk(&pair.laid.as_ref().unwrap().bound, name)
}

fn label(pair: &Pair) -> Option<String> {
    text_of(pair, "label")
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

/// A panel shown once a view reads `#ready` from the label inside it.
fn shown_by_its_label() -> Value {
    serde_json::json!({
        "visible": false, "property_bag": { "#visible": false },
        "bindings": [
            { "binding_type": "view", "source_control_name": "label",
              "source_property_name": "#ready", "target_property_name": "#visible" }
        ]
    })
}

const CONDITIONS: [&str; 3] = ["visible", "always_when_visible", "visibility_changed"];

// A view naming a control inside a hidden panel builds it hidden. Once that view shows the panel,
// the bindings that waited run in the same refresh.
#[test]
fn bindings_built_hidden_run_once_a_view_shows_their_ancestor() {
    for condition in CONDITIONS {
        let catalog = screen(condition, shown_by_its_label());
        let mut pair = Pair::new(&catalog, "vis.root", Context::desktop());
        for _ in 0..3 {
            pair.refresh(data(true, "text"), condition);
            assert_eq!(label(&pair).as_deref(), Some("text"), "{condition}");
            assert!(!pair.incremental.0.has_pending_visibility(), "{condition}");
        }
        let idle = pair.refresh(data(true, "text"), condition).rebuilt;
        assert!(
            idle.is_empty(),
            "{condition}: idle refresh rebuilt {idle:?}"
        );
    }
}

// A label built while hidden, because a control outside names it, kept its old text when a view
// showed its reused panel.
#[test]
fn a_reused_panel_rebuilds_what_it_built_hidden_once_shown() {
    let [_, by_view] = ways_to_hide();
    for condition in CONDITIONS {
        // Hiding itself runs `visibility_changed`, so only a later change leaves its text stale.
        for hidden in [&["second"][..], &["second", "third"]] {
            let step = format!("{condition}, {hidden:?}");
            let catalog = screen_read_outside(condition, by_view.clone());
            let mut pair = Pair::new(&catalog, "vis.root", Context::desktop());
            pair.refresh(data(false, "first"), &step);
            assert_eq!(label(&pair).as_deref(), Some("first"), "{step}");
            for text in hidden {
                pair.refresh(data(false, text), &step);
            }
            let latest = hidden.last().copied();
            pair.refresh(data(true, hidden[hidden.len() - 1]), &step);
            assert_eq!(label(&pair).as_deref(), latest, "{step}");
            assert_eq!(text_of(&pair, "reader").as_deref(), latest, "{step}");
            assert!(!pair.incremental.0.has_pending_visibility(), "{step}");
        }
    }
}

// Showing a panel whose label is still hidden by an inner panel must not lose track of the label.
#[test]
fn an_inner_panel_shown_later_still_runs_waiting_bindings() {
    let [_, by_view] = ways_to_hide();
    for condition in CONDITIONS {
        let catalog = nested_screen(condition, by_view.clone());
        let mut pair = Pair::new(&catalog, "vis.root", Context::desktop());
        for (outer, inner, text) in [
            (false, false, "first"),
            (false, false, "second"),
            (false, false, "third"),
            (true, false, "third"),
            (true, true, "third"),
        ] {
            let mut data = data(outer, text);
            data.set_global("#inner_shown", Scalar::Bool(inner));
            pair.refresh(data, condition);
        }
        assert_eq!(label(&pair).as_deref(), Some("third"), "{condition}");
        assert_eq!(
            text_of(&pair, "reader").as_deref(),
            Some("third"),
            "{condition}"
        );
    }
}
