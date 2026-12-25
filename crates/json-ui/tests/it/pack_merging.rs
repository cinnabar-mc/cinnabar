//! How a resource pack's UI documents merge over the lower files at the same path.

use std::collections::BTreeSet;

use json_ui::{Catalog, Context, ControlRef, RawControl, ResolvedControl};
use serde_json::{Value, json};

const PATH: &str = "ui/screen.json";

/// A stack whose lowest layer is `document`, authored in the `screen` namespace.
fn catalog(mut document: Value) -> Catalog {
    document["namespace"] = json!("screen");
    let document = document.to_string();
    Catalog::from_files([
        (json_ui::GLOBAL_VARIABLES_PATH, b"{}".as_slice()),
        (
            json_ui::UI_DEFS_PATH,
            br#"{"ui_defs":["ui/screen.json"]}"#.as_slice(),
        ),
        (PATH, document.as_bytes()),
    ])
    .unwrap()
}

/// Layers one pack holding `document` over `catalog`.
fn overlay(catalog: &mut Catalog, document: &Value) {
    let document = document.to_string();
    catalog.apply_pack([(PATH, document.as_bytes())]);
}

fn root(catalog: &Catalog) -> &RawControl {
    catalog.lookup("screen", "root").unwrap()
}

fn names(control: &RawControl) -> Vec<&str> {
    let children = control.children.iter();
    children.map(|child| child.name.as_str()).collect()
}

fn resolved(catalog: &Catalog, reference: &str) -> ResolvedControl {
    json_ui::resolve(catalog, reference, &Context::empty())
        .control
        .unwrap()
}

// An overlay's own namespace must not strand its edits outside the patched file.
#[test]
fn overlay_namespace_does_not_replace_the_first_files() {
    let mut catalog = catalog(json!({"root": {"type": "panel", "alpha": 1}}));
    let patch = json!({"namespace": "other", "root": {"alpha": 0.5}, "added": {"type": "panel"}});
    let bytes = patch.to_string();
    let files = [(PATH, bytes.as_bytes())];
    assert_eq!(
        catalog.overlay_namespaces(files),
        BTreeSet::from(["screen".to_owned()])
    );
    assert_eq!(
        catalog.overlay_controls(files),
        BTreeSet::from([
            ControlRef::new("screen", "added"),
            ControlRef::new("screen", "root")
        ])
    );
    overlay(&mut catalog, &patch);
    // A third layer that omits the namespace still inherits the first file's.
    overlay(&mut catalog, &json!({"root": {"layer": 2}}));
    assert_eq!(root(&catalog).props["alpha"], json!(0.5));
    assert_eq!(root(&catalog).props["layer"], json!(2));
    assert!(catalog.lookup("screen", "added").is_some());
    assert!(catalog.lookup("other", "root").is_none());
}

// A lowest file without a namespace keeps its later layers in the root namespace.
#[test]
fn overlay_namespace_does_not_name_an_unnamed_first_file() {
    let mut catalog = Catalog::default();
    catalog.overlay_text(PATH, r#"{"root":{"type":"panel"}}"#);
    catalog.overlay_text(PATH, r#"{"namespace":"other","root":{"alpha":0.5}}"#);
    assert_eq!(
        catalog.lookup("_root", "root").unwrap().props["alpha"],
        json!(0.5)
    );
    assert!(catalog.lookup("other", "root").is_none());
}

// `null` erases nothing: not a definition, a property, a child list or a nested member.
#[test]
fn overlay_null_keeps_the_lower_value_at_every_depth() {
    let mut catalog = catalog(json!({
        "root": {"type": "panel", "size": [10, 10], "map": {"kept": 1, "deep": {"kept": 2}},
            "bindings": [{"binding_name": "#a"}],
            "controls": [{"first": {"type": "label", "text": "Kept"}}]},
        "whole": {"type": "panel"},
    }));
    let before = root(&catalog).clone();
    overlay(
        &mut catalog,
        &json!({
            "root": {"size": null, "bindings": null, "controls": null, "modifications": null,
                "map": {"kept": null, "deep": {"kept": null}}},
            "root/first": {"text": null},
            "whole": null,
            "absent": null,
        }),
    );
    assert_eq!(*root(&catalog), before);
    assert_eq!(
        catalog.lookup("screen", "whole").unwrap().props["type"],
        json!("panel")
    );
    assert!(catalog.lookup("screen", "absent").is_none());
    assert!(
        catalog.diagnostics().is_empty(),
        "{:?}",
        catalog.diagnostics()
    );
}

// Global variables merge by the plain JSON rule, where `null` does replace.
#[test]
fn global_null_replaces_the_lower_value() {
    let mut catalog = catalog(json!({}));
    catalog.overlay_globals_text(r#"{"$scalar": 1, "$map": {"a": 1, "b": 2}}"#);
    catalog.overlay_globals_text(r#"{"$scalar": null, "$map": {"a": null}}"#);
    assert_eq!(catalog.global("scalar"), Some(&Value::Null));
    assert_eq!(catalog.global("map"), Some(&json!({"a": null, "b": 2})));
}

/// `root` holding `first`, which itself holds `leaf`.
fn nested() -> Catalog {
    catalog(json!({"root": {"type": "panel", "controls": [
        {"first": {"type": "panel", "controls": [{"leaf": {"type": "label"}}]}},
        {"second": {"type": "panel"}}]}}))
}

/// One `controls` modification list.
fn edit(operation: &str, name: &str, value: Value) -> Value {
    json!([{"array_name": "controls", "operation": operation, "control_name": name,
        "value": value}])
}

// The parent moves its child after the child's own edits, so both land.
#[test]
fn nested_modifications_run_before_their_parents() {
    let mut catalog = nested();
    overlay(
        &mut catalog,
        &json!({
            "root": {"modifications": [
                {"array_name": "controls", "operation": "insert_back",
                    "value": [{"outer": {"type": "panel"}}]},
                {"array_name": "controls", "operation": "move_back", "control_name": "first"}]},
            "root/first": {"alpha": 0.5, "modifications":
                edit("insert_after", "leaf", json!([{"inner": {"type": "panel"}}]))},
            "root/first/leaf": {"modifications": [
                {"array_name": "bindings", "operation": "insert_back",
                    "value": [{"binding_name": "#leaf"}]}]},
        }),
    );
    let root = root(&catalog);
    assert_eq!(names(root), ["second", "outer", "first"]);
    let first = &root.children[2];
    assert_eq!(first.props["alpha"], json!(0.5));
    assert_eq!(names(first), ["leaf", "inner"]);
    assert_eq!(
        first.children[0].props["bindings"],
        json!([{"binding_name": "#leaf"}])
    );
    assert!(
        catalog.diagnostics().is_empty(),
        "{:?}",
        catalog.diagnostics()
    );
}

// A parent that replaces a child discards that child's edits rather than taking them.
#[test]
fn nested_edits_do_not_reach_a_control_the_parent_replaces() {
    let mut catalog = nested();
    overlay(
        &mut catalog,
        &json!({
            "root": {"modifications":
                edit("replace", "first", json!([{"first": {"type": "image"}}]))},
            "root/first": {"alpha": 0.5, "modifications":
                edit("insert_back", "", json!([{"inner": {"type": "panel"}}]))},
        }),
    );
    let first = &root(&catalog).children[0];
    assert_eq!(first.props["type"], json!("image"));
    assert!(!first.props.contains_key("alpha"));
    assert!(first.children.is_empty());
    assert!(
        catalog.diagnostics().is_empty(),
        "{:?}",
        catalog.diagnostics()
    );
}

// A path finds only controls that exist before the layer's modifications insert any.
#[test]
fn nested_paths_miss_controls_the_same_layer_inserts() {
    let mut catalog = nested();
    let insert = edit("insert_back", "", json!([{"added": {"type": "panel"}}]));
    let patch = json!({"root/added": {"alpha": 0.5}});
    overlay(
        &mut catalog,
        &json!({"root": {"modifications": insert}, "root/added": {"alpha": 0.5}}),
    );
    assert_eq!(names(root(&catalog)), ["first", "second", "added"]);
    assert!(!root(&catalog).children[2].props.contains_key("alpha"));
    let notes = catalog.diagnostics().join("\n");
    assert!(
        notes.contains("root/added: nested control not found"),
        "{notes}"
    );
    // The next layer sees the inserted control.
    overlay(&mut catalog, &patch);
    assert_eq!(root(&catalog).children[2].props["alpha"], json!(0.5));
}

/// The resolved root of a vanilla image under `packs`.
fn image(vanilla: Value, packs: &[Value]) -> ResolvedControl {
    let mut catalog = catalog(json!({"root": vanilla}));
    for pack in packs {
        overlay(&mut catalog, &json!({"root": pack}));
    }
    resolved(&catalog, "screen.root")
}

// UVs keep the texture of the layer that paired them, whatever a plain override names.
#[test]
fn uv_mapped_textures_rank_by_pack_layer() {
    let vanilla = json!({"type": "image", "texture": "vanilla"});
    for paired in [
        json!({"texture": "atlas", "uv": [16, 0]}),
        json!({"texture": "atlas", "uv_size": [16, 16]}),
        json!({"texture": "atlas", "uv": [16, 0], "uv_size": [16, 16]}),
    ] {
        let plain = json!({"texture": "plain"});
        for packs in [
            [paired.clone(), plain.clone()],
            [plain.clone(), paired.clone()],
        ] {
            let root = image(vanilla.clone(), &packs);
            assert_eq!(root.properties["texture"], json!("atlas"), "{packs:?}");
            for key in ["uv", "uv_size"] {
                assert_eq!(root.properties.get(key), paired.get(key), "{packs:?}");
            }
            assert!(
                root.properties.keys().all(|key| !key.contains(':')),
                "layer keys leak into {:?}",
                root.properties
            );
        }
    }
    let newer = image(
        vanilla.clone(),
        &[
            json!({"texture": "atlas", "uv": [16, 0]}),
            json!({"texture": "newer", "uv": [32, 0]}),
        ],
    );
    assert_eq!(newer.properties["texture"], json!("newer"));
    assert_eq!(newer.properties["uv"], json!([32, 0]));
    let plain = image(vanilla, &[json!({"texture": "a"}), json!({"texture": "b"})]);
    assert_eq!(plain.properties["texture"], json!("b"));
}

// Layers compare as numbers: the tenth outranks the ninth.
#[test]
fn texture_layers_rank_numerically() {
    let packs: Vec<Value> = (1..=10)
        .map(|layer| json!({"texture": format!("layer_{layer}"), "uv": [layer, 0]}))
        .collect();
    let root = image(json!({"type": "image", "texture": "vanilla"}), &packs);
    assert_eq!(root.properties["texture"], json!("layer_10"));
}

// A pack that adds the texture and its UVs to an untextured control still draws it.
#[test]
fn a_ranked_texture_needs_no_plain_one() {
    let root = image(
        json!({"type": "image"}),
        &[json!({"$art": "atlas", "texture": "$art", "uv": [16, 0]})],
    );
    assert_eq!(root.properties["texture"], json!("atlas"));
}

// A derived control inherits the ranked texture along with the UVs it belongs to.
#[test]
fn derived_controls_inherit_the_ranked_texture() {
    let mut catalog = catalog(json!({
        "root": {"type": "image", "texture": "vanilla"},
        "derived@screen.root": {},
    }));
    overlay(
        &mut catalog,
        &json!({"root": {"texture": "atlas", "uv": [16, 0]}}),
    );
    overlay(&mut catalog, &json!({"root": {"texture": "plain"}}));
    let derived = resolved(&catalog, "screen.derived");
    assert_eq!(derived.properties["texture"], json!("atlas"));
    assert_eq!(derived.properties["uv"], json!([16, 0]));
}

// A new document that redraws a ranked control replaces its texture and UVs together.
#[test]
fn a_new_documents_uv_mapped_texture_replaces_ranked_ones() {
    let mut catalog = catalog(json!({"root": {"type": "image", "texture": "vanilla"}}));
    overlay(
        &mut catalog,
        &json!({"root": {"texture": "atlas", "uv": [16, 0]}}),
    );
    catalog.overlay_text(
        "ui/second.json",
        r#"{"namespace":"screen","root":{"texture":"second","uv":[32,0]}}"#,
    );
    let root = resolved(&catalog, "screen.root");
    assert_eq!(root.properties["texture"], json!("second"));
    assert_eq!(root.properties["uv"], json!([32, 0]));
}
