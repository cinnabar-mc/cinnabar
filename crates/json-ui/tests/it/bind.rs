//! Data-binding unit tests over hand-built control trees: global/collection/
//! collection_details/view resolution, `#collection_length`, and factory expansion.
//! These need no `.local` pack; a stub [`ControlLibrary`] supplies factory controls.

use std::collections::BTreeMap;

use json_ui::{
    BindState, CollectionItem, ControlLibrary, ControlRef, DataSource, EmptyLibrary, FactoryItem,
    ResolvedControl, Scalar, bind, bind_stateful, scoped_key,
};
use serde_json::{Value, json};

fn ctrl(name: &str, control_type: Option<&str>, props: Value) -> ResolvedControl {
    ctrl_children(name, control_type, props, Vec::new())
}

fn ctrl_children(
    name: &str,
    control_type: Option<&str>,
    props: Value,
    children: Vec<ResolvedControl>,
) -> ResolvedControl {
    let properties: BTreeMap<String, Value> = match props {
        Value::Object(map) => map.into_iter().collect(),
        _ => BTreeMap::new(),
    };
    ResolvedControl {
        name: name.to_owned(),
        control_type: control_type.map(str::to_owned),
        base: None,
        unresolved_base: None,
        properties: properties.into(),
        children,
        factory: None,
    }
}

fn factory_panel(
    name: &str,
    collection: &str,
    control_ids: &[(&str, ControlRef)],
) -> ResolvedControl {
    let mut control = ctrl(
        name,
        Some("stack_panel"),
        json!({ "collection_name": collection }),
    );
    control.factory = Some(json_ui::Factory {
        name: Some("buttons".to_owned()),
        control_ids: control_ids
            .iter()
            .map(|(role, reference)| ((*role).to_owned(), reference.clone()))
            .collect(),
        ..json_ui::Factory::default()
    });
    control
}

fn prop<'a>(control: &'a ResolvedControl, key: &str) -> &'a Value {
    control
        .properties
        .get(key)
        .unwrap_or_else(|| panic!("{} missing {key}", control.name))
}

/// A [`ControlLibrary`] backed by a fixed map of references to control trees.
struct StubLibrary(BTreeMap<String, ResolvedControl>);

impl ControlLibrary for StubLibrary {
    fn resolve(&self, reference: &ControlRef) -> Option<ResolvedControl> {
        self.0
            .get(&format!("{}.{}", reference.namespace, reference.name))
            .cloned()
    }
}

#[test]
fn global_binding_bakes_into_text() {
    let label = ctrl(
        "title",
        Some("label"),
        json!({
            "text": "#title_text",
            "bindings": [ { "binding_name": "#title_text" } ],
        }),
    );
    let mut data = DataSource::new();
    data.set_global("#title_text", Scalar::Text("Welcome".into()));

    let bound = bind(&label, &data, &EmptyLibrary);
    assert_eq!(prop(&bound, "text"), &json!("Welcome"));
}

/// Immutable collection items can follow changing controller values without being republished.
#[test]
fn collection_global_bindings_follow_live_values_on_rebind() {
    let label = ctrl(
        "title",
        Some("label"),
        json!({"text":"#title", "bindings":[{
            "binding_type":"collection", "binding_collection_name":"items",
            "binding_name":"#title"
        }]}),
    );
    let mut data = DataSource::new();
    data.set_collection(
        "items",
        vec![CollectionItem::default().with_global_binding("#title", "#live_title")],
    );
    data.set_global("#live_title", Scalar::Text("First".into()));
    let label = std::sync::Arc::new(label);
    let mut data = std::sync::Arc::new(data);
    let mut memory = json_ui::BindState::new();
    let mut bound = json_ui::bind_incremental(&label, &data, &EmptyLibrary, &mut memory);
    assert_eq!(prop(&bound, "text"), &json!("First"));
    std::sync::Arc::make_mut(&mut data).set_global("#live_title", Scalar::Text("Changed".into()));
    json_ui::rebind(
        &label,
        &data,
        &EmptyLibrary,
        &mut memory,
        &mut bound,
        &mut json_ui::MeasureCache::default(),
    );
    assert_eq!(prop(&bound, "text"), &json!("Changed"));
}

#[test]
fn global_binding_override_targets_a_different_name() {
    // `#submit_button_visible` drives `#visible`, exactly the submit-button binding.
    let button = ctrl(
        "submit",
        Some("button"),
        json!({
            "bindings": [
                { "binding_name": "#submit_button_visible", "binding_name_override": "#visible" }
            ],
        }),
    );
    let mut data = DataSource::new();
    data.set_global("#submit_button_visible", Scalar::Bool(false));

    let bound = bind(&button, &data, &EmptyLibrary);
    assert_eq!(prop(&bound, "visible"), &json!(false));
}

#[test]
fn collection_length_binding_exposes_the_count() {
    let label = ctrl(
        "counter",
        Some("label"),
        json!({
            "text": "#collection_length",
            "bindings": [
                { "binding_name": "#form_button_contents", "binding_name_override": "#collection_length" }
            ],
        }),
    );
    let mut data = DataSource::new();
    data.set_global("#form_button_contents", Scalar::Num(3.0));

    let bound = bind(&label, &data, &EmptyLibrary);
    assert_eq!(prop(&bound, "text").as_f64(), Some(3.0));
}

#[test]
fn factory_instantiates_one_control_per_collection_index() {
    let row = ctrl(
        "row",
        Some("label"),
        json!({
            "text": "#cell",
            "bindings": [
                { "binding_type": "collection", "binding_collection_name": "items", "binding_name": "#cell" }
            ],
        }),
    );
    let lib = StubLibrary([("ns.row".to_owned(), row)].into_iter().collect());
    let panel = factory_panel("list", "items", &[("button", ControlRef::new("ns", "row"))]);

    let mut data = DataSource::new();
    data.set_collection(
        "items",
        vec![
            CollectionItem::new("button").with("#cell", Scalar::Text("A".into())),
            CollectionItem::new("button").with("#cell", Scalar::Text("B".into())),
            CollectionItem::new("button").with("#cell", Scalar::Text("C".into())),
        ],
    );

    let bound = bind(&panel, &data, &lib);
    assert_eq!(bound.children.len(), 3, "one instance per collection index");
    let cells: Vec<&Value> = bound.children.iter().map(|c| prop(c, "text")).collect();
    assert_eq!(cells, [&json!("A"), &json!("B"), &json!("C")]);
}

#[test]
fn empty_collection_defaults_keep_headers_without_creating_factory_rows() {
    // Vanilla resource_packs_screen.json:3195 binds section visibility to the pack collection.
    let section = ctrl_children(
        "section",
        Some("stack_panel"),
        json!({ "bindings": [{
            "binding_type": "collection", "binding_collection_name": "items",
            "binding_name": "#section_visible", "binding_name_override": "#visible"
        }] }),
        vec![
            ctrl("header", Some("label"), json!({ "text": "Available" })),
            factory_panel("list", "items", &[("button", ControlRef::new("ns", "row"))]),
        ],
    );
    let lib = StubLibrary(
        [("ns.row".to_owned(), ctrl("row", Some("label"), json!({})))]
            .into_iter()
            .collect(),
    );
    let mut data = DataSource::new();
    data.set_strict(true);
    data.set_collection("items", Vec::new());
    data.set_collection_defaults(
        "items",
        [("#section_visible".to_owned(), Scalar::Bool(true))].into(),
    );

    let bound = bind(&section, &data, &lib);
    assert_eq!(prop(&bound, "visible"), &json!(true));
    assert_eq!(bound.children[0].name, "header");
    assert!(bound.children[1].children.is_empty());

    data.set_collection(
        "items",
        vec![CollectionItem::new("button").with("#section_visible", Scalar::Bool(false))],
    );
    let bound = bind(&section, &data, &lib);
    assert_eq!(prop(&bound, "visible"), &json!(false));

    data.set_collection("items", vec![CollectionItem::new("button")]);
    let bound = bind(&section, &data, &lib);
    assert_eq!(prop(&bound, "visible"), &json!(false));
}

#[test]
fn factory_selects_the_control_for_each_item_role() {
    let label = ctrl(
        "label_ctrl",
        Some("label"),
        json!({ "text": "#custom_text",
        "bindings": [ { "binding_type": "collection", "binding_collection_name": "custom_form", "binding_name": "#custom_text" } ] }),
    );
    let toggle = ctrl("toggle_ctrl", Some("toggle"), json!({}));
    let lib = StubLibrary(
        [
            ("ns.label_ctrl".to_owned(), label),
            ("ns.toggle_ctrl".to_owned(), toggle),
        ]
        .into_iter()
        .collect(),
    );
    let panel = factory_panel(
        "generated",
        "custom_form",
        &[
            ("label", ControlRef::new("ns", "label_ctrl")),
            ("toggle", ControlRef::new("ns", "toggle_ctrl")),
        ],
    );

    let mut data = DataSource::new();
    data.set_collection(
        "custom_form",
        vec![
            CollectionItem::new("label").with("#custom_text", Scalar::Text("Heading".into())),
            CollectionItem::new("toggle"),
        ],
    );

    let bound = bind(&panel, &data, &lib);
    assert_eq!(bound.children.len(), 2);
    assert_eq!(bound.children[0].control_type.as_deref(), Some("label"));
    assert_eq!(prop(&bound.children[0], "text"), &json!("Heading"));
    assert_eq!(bound.children[1].control_type.as_deref(), Some("toggle"));
}

#[test]
fn collection_details_carries_the_index_into_a_nested_binding() {
    // A wrapper with a collection_details binding, whose deeper child reads the
    // collection at the factory-established index.
    let leaf = ctrl(
        "cell",
        Some("label"),
        json!({
            "text": "#cell_text",
            "bindings": [
                { "binding_type": "collection", "binding_collection_name": "rows", "binding_name": "#cell_text" }
            ],
        }),
    );
    let wrapper = ctrl_children(
        "wrapper",
        Some("panel"),
        json!({
            "bindings": [
                { "binding_type": "collection_details", "binding_collection_name": "rows" }
            ],
        }),
        vec![leaf],
    );
    let lib = StubLibrary([("ns.wrapper".to_owned(), wrapper)].into_iter().collect());
    let panel = factory_panel(
        "rows_panel",
        "rows",
        &[("button", ControlRef::new("ns", "wrapper"))],
    );

    let mut data = DataSource::new();
    data.set_collection(
        "rows",
        vec![
            CollectionItem::new("button").with("#cell_text", Scalar::Text("first".into())),
            CollectionItem::new("button").with("#cell_text", Scalar::Text("second".into())),
        ],
    );

    let bound = bind(&panel, &data, &lib);
    let nested: Vec<&Value> = bound
        .children
        .iter()
        .map(|w| prop(&w.children[0], "text"))
        .collect();
    assert_eq!(nested, [&json!("first"), &json!("second")]);
}

#[test]
fn view_binding_over_a_sibling_drives_visibility() {
    // The vanilla dynamic_button rule: the image shows only for a real, non-loading
    // texture, while its gate panel stays visible for any non-empty texture (so the
    // loading spinner can show).
    let cases = [
        (Scalar::Text("textures/x".into()), true, true),
        (Scalar::Text(String::new()), false, false),
        (Scalar::Text("loading".into()), false, true),
    ];
    for (texture, image_visible, gate_visible) in cases {
        let image = ctrl(
            "image",
            Some("image"),
            json!({
                "bindings": [
                    { "binding_name": "#tex", "binding_name_override": "#texture" },
                    { "binding_type": "view",
                      "source_property_name": "(not ((#texture = '') or (#texture = 'loading')))",
                      "target_property_name": "#visible" }
                ],
            }),
        );
        let gate = ctrl(
            "gate",
            Some("panel"),
            json!({
                "bindings": [
                    { "binding_type": "view", "source_control_name": "image", "resolve_sibling_scope": true,
                      "source_property_name": "(not (#texture = ''))", "target_property_name": "#visible" }
                ],
            }),
        );
        let parent = ctrl_children("row", Some("stack_panel"), json!({}), vec![image, gate]);

        let mut data = DataSource::new();
        data.set_global("#tex", texture);

        let bound = bind(&parent, &data, &EmptyLibrary);
        let img = bound.child("image").unwrap();
        let gt = bound.child("gate").unwrap();
        assert_eq!(img.properties.get("visible"), Some(&json!(image_visible)));
        assert_eq!(gt.properties.get("visible"), Some(&json!(gate_visible)));
    }
}

#[test]
fn empty_texture_binding_applies_the_empty_filename() {
    let image = ctrl(
        "image",
        Some("image"),
        json!({
            "bindings": [ { "binding_name": "#tex", "binding_name_override": "#texture" } ],
        }),
    );
    let mut data = DataSource::new();
    data.set_global("#tex", Scalar::Text(String::new()));

    // The empty filename reaches the sprite, which then draws nothing.
    let bound = bind(&image, &data, &EmptyLibrary);
    assert_eq!(prop(&bound, "texture"), &json!(""));

    let mut present = DataSource::new();
    present.set_global("#tex", Scalar::Text("textures/items/apple".into()));
    let shown = bind(&image, &present, &EmptyLibrary);
    assert_eq!(prop(&shown, "texture"), &json!("textures/items/apple"));
}

#[test]
fn strict_screens_hide_unbound_visibility_flags_but_keep_text() {
    let control = ctrl(
        "panel",
        Some("panel"),
        json!({
            "text": "#playername",
            "bindings": [
                { "binding_name": "#store_button_visible", "binding_name_override": "#visible" },
                { "binding_name": "#playername" }
            ],
        }),
    );
    let mut data = DataSource::new();
    // Unanswered, the bag holds nothing and the visible reader's default shows it.
    let lenient = bind(&control, &data, &EmptyLibrary);
    assert_eq!(prop(&lenient, "visible"), &json!(true));
    data.set_strict(true);
    let strict = bind(&control, &data, &EmptyLibrary);
    assert_eq!(prop(&strict, "visible"), &json!(false));
    assert_eq!(
        prop(&strict, "text"),
        &json!(""),
        "unbound text is not \"false\""
    );
}

#[test]
fn radio_selection_and_distant_view_sources_drive_tab_content() {
    let tab = |name: &str, index: u64| {
        ctrl(
            name,
            Some("toggle"),
            json!({
                "radio_toggle_group": true, "toggle_name": "navigation_tab",
                "toggle_group_forced_index": index
            }),
        )
    };
    let tabs = ctrl_children(
        "tabs",
        Some("stack_panel"),
        json!({}),
        vec![tab("worlds_toggle", 0), tab("servers_toggle", 2)],
    );
    let content = ctrl(
        "servers_content",
        Some("panel"),
        json!({ "bindings": [ { "binding_type": "view", "source_control_name": "servers_toggle",
            "source_property_name": "#toggle_state", "target_property_name": "#visible" } ] }),
    );
    let body = ctrl_children("body", Some("panel"), json!({}), vec![content]);
    let screen = ctrl_children("screen", Some("panel"), json!({}), vec![tabs, body]);
    let mut data = DataSource::new();
    data.select_radio("navigation_tab", 2);
    let bound = bind(&screen, &data, &EmptyLibrary);
    let tabs = bound.child("tabs").unwrap();
    assert_eq!(
        prop(tabs.child("servers_toggle").unwrap(), "#toggle_state"),
        &json!(true)
    );
    assert_eq!(
        prop(tabs.child("worlds_toggle").unwrap(), "#toggle_state"),
        &json!(false)
    );
    let content = bound
        .child("body")
        .unwrap()
        .child("servers_content")
        .unwrap();
    assert_eq!(prop(content, "visible"), &json!(true));
}

#[test]
fn a_bound_forced_index_selects_one_collection_row() {
    let row = ctrl(
        "server",
        Some("toggle"),
        json!({
            "radio_toggle_group": true, "toggle_name": "server_navigation_toggle",
            "toggle_group_forced_index": "#row_index",
            "bindings": [ { "binding_type": "global", "binding_name": "#row_index" } ]
        }),
    );
    let mut data = DataSource::new();
    data.set_global("#row_index", Scalar::Num(1.0));
    data.select_radio("server_navigation_toggle", 1);
    let bound = bind(&row, &data, &EmptyLibrary);
    assert_eq!(prop(&bound, "#toggle_state"), &json!(true));
    data.select_radio("server_navigation_toggle", 0);
    let bound = bind(&row, &data, &EmptyLibrary);
    assert_eq!(prop(&bound, "#toggle_state"), &json!(false));
}

#[test]
fn a_scoped_collection_gives_each_enclosing_item_its_own_list() {
    let offer = ctrl(
        "offer",
        Some("label"),
        json!({
            "text": "#title",
            "bindings": [
                { "binding_type": "collection", "binding_collection_name": "offers", "binding_name": "#title" }
            ],
        }),
    );
    let inner = factory_panel(
        "offer_list",
        "offers",
        &[("o", ControlRef::new("ns", "offer"))],
    );
    let row = ctrl_children("row", Some("panel"), json!({}), vec![inner]);
    let lib = StubLibrary(
        [("ns.offer".to_owned(), offer), ("ns.row".to_owned(), row)]
            .into_iter()
            .collect(),
    );
    let panel = factory_panel("rows", "rows", &[("r", ControlRef::new("ns", "row"))]);

    let title = |text: &str| CollectionItem::new("o").with("#title", Scalar::Text(text.into()));
    let mut data = DataSource::new();
    data.set_collection(
        "rows",
        vec![CollectionItem::new("r"), CollectionItem::new("r")],
    );
    data.set_scoped_collection("rows", 0, "offers", vec![title("A"), title("B")]);
    data.set_scoped_collection("rows", 1, "offers", vec![title("C")]);
    assert_eq!(scoped_key("rows", 1, "offers"), "rows[1].offers");

    let bound = bind(&panel, &data, &lib);
    let texts: Vec<Vec<&Value>> = bound
        .children
        .iter()
        .map(|row| {
            row.children[0]
                .children
                .iter()
                .map(|o| prop(o, "text"))
                .collect()
        })
        .collect();
    assert_eq!(texts, [vec![&json!("A"), &json!("B")], vec![&json!("C")]]);
}

// A collection panel (children indexed by `collection_index`) inside a factory item read the shared
// list, so every item showed the same entries; it reads the item's own list, as vanilla's hero row does.
#[test]
fn a_collection_panel_reads_its_enclosing_items_list() {
    let cell = |index: i64| {
        ctrl(
            "cell",
            Some("label"),
            json!({
                "text": "#title",
                "collection_index": index,
                "bindings": [
                    { "binding_type": "collection", "binding_collection_name": "heroes", "binding_name": "#title" }
                ],
            }),
        )
    };
    let stack = ctrl_children(
        "stack",
        Some("stack_panel"),
        json!({ "collection_name": "heroes" }),
        vec![cell(0), cell(1)],
    );
    let row = ctrl_children("row", Some("panel"), json!({}), vec![stack]);
    let lib = StubLibrary([("ns.row".to_owned(), row)].into_iter().collect());
    let panel = factory_panel("rows", "rows", &[("r", ControlRef::new("ns", "row"))]);
    let title = |text: &str| CollectionItem::new("h").with("#title", Scalar::Text(text.into()));
    let mut data = DataSource::new();
    data.set_collection(
        "rows",
        vec![CollectionItem::new("r"), CollectionItem::new("r")],
    );
    data.set_scoped_collection("rows", 0, "heroes", vec![title("A"), title("B")]);
    data.set_scoped_collection("rows", 1, "heroes", vec![title("C"), title("D")]);
    let bound = bind(&panel, &data, &lib);
    let texts: Vec<Vec<&Value>> = bound
        .children
        .iter()
        .map(|row| {
            row.children[0]
                .children
                .iter()
                .map(|c| prop(c, "text"))
                .collect()
        })
        .collect();
    assert_eq!(
        texts,
        [
            vec![&json!("A"), &json!("B")],
            vec![&json!("C"), &json!("D")]
        ]
    );
}

// A collection panel nested under another item, with no list of its own there, read the outer item's
// list it inherited instead of the shared one.
#[test]
fn a_nested_collection_panel_without_its_own_list_reads_the_shared_one() {
    let cell = |index: i64| {
        ctrl(
            "cell",
            Some("label"),
            json!({
                "text": "#title",
                "collection_index": index,
                "bindings": [
                    { "binding_type": "collection", "binding_collection_name": "heroes", "binding_name": "#title" }
                ],
            }),
        )
    };
    let heroes = || {
        ctrl_children(
            "heroes",
            Some("stack_panel"),
            json!({ "collection_name": "heroes" }),
            vec![cell(0)],
        )
    };
    let sub = ctrl_children("sub", Some("panel"), json!({}), vec![heroes()]);
    let subs = factory_panel("subs", "subs", &[("s", ControlRef::new("ns", "sub"))]);
    // The outer panel's item 0 holds the nested factory.
    let nest = ctrl_children(
        "nest",
        Some("panel"),
        json!({ "collection_index": 0 }),
        vec![subs],
    );
    let outer = ctrl_children(
        "heroes",
        Some("stack_panel"),
        json!({ "collection_name": "heroes" }),
        vec![cell(0), nest],
    );
    let row = ctrl_children("row", Some("panel"), json!({}), vec![outer]);
    let lib = StubLibrary(
        [("ns.row".to_owned(), row), ("ns.sub".to_owned(), sub)]
            .into_iter()
            .collect(),
    );
    let panel = factory_panel("rows", "rows", &[("r", ControlRef::new("ns", "row"))]);
    let title = |text: &str| CollectionItem::new("h").with("#title", Scalar::Text(text.into()));
    let mut data = DataSource::new();
    data.set_collection("rows", vec![CollectionItem::new("r")]);
    data.set_collection("subs", vec![CollectionItem::new("s")]);
    data.set_collection("heroes", vec![title("shared")]);
    data.set_scoped_collection("rows", 0, "heroes", vec![title("outer")]);
    let bound = bind(&panel, &data, &lib);
    let texts = |node: &json_ui::ResolvedControl| {
        let mut out = Vec::new();
        fn walk<'a>(node: &'a json_ui::ResolvedControl, out: &mut Vec<&'a Value>) {
            if node.name == "cell" {
                out.push(prop(node, "text"));
            }
            node.children.iter().for_each(|child| walk(child, out));
        }
        walk(node, &mut out);
        out.into_iter().cloned().collect::<Vec<Value>>()
    };
    assert_eq!(texts(&bound), [json!("outer"), json!("shared")]);
}

// A factory item's own collection bindings keep the list its factory entered, even when the item
// holds a nested list of the same name.
#[test]
fn a_factory_item_keeps_its_entered_list_beside_a_same_named_nested_list() {
    let row = ctrl(
        "row",
        Some("label"),
        json!({
            "text": "#title",
            "bindings": [
                { "binding_type": "collection", "binding_collection_name": "rows", "binding_name": "#title" }
            ],
        }),
    );
    let lib = StubLibrary([("ns.row".to_owned(), row)].into_iter().collect());
    let panel = factory_panel("rows", "rows", &[("r", ControlRef::new("ns", "row"))]);
    let title = |text: &str| CollectionItem::new("r").with("#title", Scalar::Text(text.into()));
    let mut data = DataSource::new();
    data.set_collection("rows", vec![title("outer")]);
    data.set_scoped_collection("rows", 0, "rows", vec![title("inner")]);
    let bound = bind(&panel, &data, &lib);
    assert_eq!(prop(&bound.children[0], "text"), &json!("outer"));
}

// A container cell outside any grid reads its collection's first item, as the
// furnace's fuel and ingredient slots do.
#[test]
fn collection_bindings_outside_a_grid_read_the_first_item() {
    let label = ctrl(
        "fuel",
        Some("label"),
        json!({
            "text": "#count",
            "bindings": [
                { "binding_type": "collection", "binding_collection_name": "fuel_items", "binding_name": "#count" },
                { "binding_type": "collection_details", "binding_collection_name": "fuel_items" }
            ],
        }),
    );
    let mut data = DataSource::new();
    data.set_collection(
        "fuel_items",
        vec![CollectionItem::new("item").with("#count", Scalar::Text("12".into()))],
    );
    let bound = bind(&label, &data, &EmptyLibrary);
    assert_eq!(prop(&bound, "text"), &json!("12"));
    assert_eq!(prop(&bound, "#collection_index"), &json!(0));
    assert_eq!(prop(&bound, "#collection_name"), &json!("fuel_items"));
}

// A grid listing its cells indexes each by `grid_position`, row-major.
#[test]
fn listed_grid_cells_index_their_collection_by_position() {
    let cell = |name: &str, position: [u64; 2]| {
        ctrl(
            name,
            Some("label"),
            json!({
                "grid_position": position,
                "text": "#name",
                "bindings": [
                    { "binding_type": "collection", "binding_collection_name": "grid_items", "binding_name": "#name" }
                ],
            }),
        )
    };
    let grid = ctrl_children(
        "grid",
        Some("grid"),
        json!({ "grid_dimensions": [2, 2], "collection_name": "grid_items" }),
        vec![cell("bottom_right", [1, 1]), cell("top_right", [1, 0])],
    );
    let mut data = DataSource::new();
    data.set_collection(
        "grid_items",
        ["a", "b", "c", "d"]
            .into_iter()
            .map(|name| CollectionItem::new("item").with("#name", Scalar::Text(name.into())))
            .collect(),
    );
    let bound = bind(&grid, &data, &EmptyLibrary);
    assert_eq!(prop(&bound.children[0], "text"), &json!("d"));
    assert_eq!(prop(&bound.children[1], "text"), &json!("b"));
}

// `property_bag_for_children` values bind in descendants, not the parent.
#[test]
fn child_property_bag_reaches_descendants() {
    let label = ctrl("child", Some("label"), json!({ "text": "#title" }));
    let panel = ctrl_children(
        "panel",
        Some("panel"),
        json!({ "property_bag_for_children": { "#title": "Child title" } }),
        vec![label],
    );
    let bound = bind(&panel, &DataSource::new(), &EmptyLibrary);
    assert_eq!(prop(&bound.children[0], "text"), &json!("Child title"));
    assert!(!bound.properties.contains_key("#title"));
}

// A `#texture_file_system` names the texture's domain, never a texture path.
#[test]
fn texture_file_system_is_not_a_texture() {
    let image = ctrl(
        "image",
        Some("image"),
        json!({ "bindings": [
            { "binding_name": "#fs", "binding_name_override": "#texture_file_system" }
        ] }),
    );
    let mut data = DataSource::new();
    data.set_global("#fs", Scalar::Text("InUserPackage".into()));
    let bound = bind(&image, &data, &EmptyLibrary);
    assert!(!bound.properties.contains_key("texture"));
}

#[test]
fn hash_prefixed_toggle_names_remain_identifiers() {
    let toggle = ctrl(
        "choice",
        Some("toggle"),
        json!({
            "toggle_name": "#coordinate_type_position",
            "property_bag": { "#coordinate_type_position": true },
            "bindings": [{"binding_name": "#coordinate_type_position",
                "binding_name_override": "#toggle_state"}]
        }),
    );
    let mut data = DataSource::new();
    data.set_global("#coordinate_type_position", Scalar::Bool(false));
    let bound = bind(&toggle, &data, &EmptyLibrary);
    assert_eq!(
        prop(&bound, "toggle_name"),
        &json!("#coordinate_type_position")
    );
    assert_eq!(prop(&bound, "#toggle_state"), &json!(false));
}

#[test]
fn excessive_screen_factory_depth_is_bounded_and_reported() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut controls = BTreeMap::new();
            for i in 0..128 {
                let mut control = ctrl(&format!("node{i}"), Some("panel"), json!({}));
                control.factory = Some(json_ui::Factory {
                    control_ids: [(
                        "next".into(),
                        ControlRef::parse(&format!("a.node{}", i + 1), "a"),
                    )]
                    .into(),
                    ..Default::default()
                });
                controls.insert(format!("a.node{i}"), control);
            }
            controls.insert("a.node128".into(), ctrl("leaf", Some("panel"), json!({})));
            let root = controls["a.node0"].clone();
            let mut data = DataSource::default();
            data.set_factory_id("next");
            let (_, notes) =
                json_ui::bind_reporting(&std::sync::Arc::new(root), &data, &StubLibrary(controls));
            assert!(
                notes.iter().any(|note| note.contains("factory expansion")),
                "{notes:?}"
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn cyclic_factory_references_skip_only_the_recursive_creation() {
    for collection in [false, true] {
        let mut loop_control = ctrl("loop", Some("panel"), json!({}));
        loop_control.factory = Some(json_ui::Factory {
            control_ids: [("loop".into(), ControlRef::parse("a.loop", "a"))].into(),
            ..Default::default()
        });
        if collection {
            loop_control
                .properties
                .insert("collection_name".into(), json!("items"));
        }
        let lib = StubLibrary([("a.loop".into(), loop_control.clone())].into());
        let mut data = DataSource::default();
        data.set_factory_id("loop");
        data.set_collection("items", vec![CollectionItem::new("loop")]);
        let (_, notes) = json_ui::bind_reporting(&std::sync::Arc::new(loop_control), &data, &lib);
        assert!(
            notes.iter().any(|note| note.contains("factory expansion")),
            "{notes:?}"
        );
    }
}

#[test]
fn review_templated_grid_creation_checks_the_node_budget() {
    let template = ctrl("cell", Some("panel"), json!({}));
    let library = StubLibrary(BTreeMap::from([("a.cell".to_owned(), template)]));
    // The full grid also keeps its template; the oversized one stops at the budget.
    for (dims, children) in [(json!([4_200, 1]), 4_201), (json!([i64::MAX, 3]), 4_999)] {
        let grid = ctrl(
            "grid",
            Some("grid"),
            json!({"grid_dimensions":dims, "grid_item_template":"a.cell"}),
        );
        let mut state = BindState::new().with_node_limit(5_000);
        let (bound, _) = bind_stateful(
            &std::sync::Arc::new(grid),
            &DataSource::default(),
            &library,
            &mut state,
        );
        assert_eq!(bound.children.len(), children);
    }
}

/// A list creating `count` instances of `template`.
fn counted_factory(count: i32, template: &str) -> ResolvedControl {
    let mut control = ctrl(
        "list",
        Some("stack_panel"),
        json!({ "property_bag": { "#collection_length": count } }),
    );
    control.factory = Some(json_ui::Factory {
        control_name: Some(ControlRef::parse(template, "a")),
        ..Default::default()
    });
    control
}

// Every way of sizing a factory creates all its items, past the old 4,096 truncation.
#[test]
fn factories_create_every_item_past_4096() {
    const ITEMS: usize = 4_200;
    let row = ControlRef::parse("a.row", "a");
    let library = StubLibrary([("a.row".to_owned(), ctrl("row", Some("panel"), json!({})))].into());
    let collection = factory_panel("list", "items", &[("row", row.clone())]);
    let mut listed = factory_panel("list", "unsupplied", &[("row", row.clone())]);
    listed.properties.insert(
        "property_bag".into(),
        json!({ "#collection_length": vec!["row"; ITEMS] }),
    );
    let mut data = DataSource::default();
    data.set_collection("items", vec![CollectionItem::new("row"); ITEMS]);
    for list in [collection, listed, counted_factory(ITEMS as i32, "a.row")] {
        let bound = bind(&list, &data, &library);
        assert_eq!(bound.children.len(), ITEMS);
        assert_eq!(
            prop(&bound.children[ITEMS - 1], "collection_index"),
            &json!(ITEMS - 1)
        );
    }

    let mut feed = ctrl("feed", Some("panel"), json!({}));
    feed.factory = Some(json_ui::Factory {
        name: Some("feed".to_owned()),
        control_ids: [("row".to_owned(), row)].into(),
        ..Default::default()
    });
    data.set_factory("feed", vec![FactoryItem::new("row", 0.0); ITEMS]);
    assert_eq!(bind(&feed, &data, &library).children.len(), ITEMS);
}

// A capped factory keeps the newest cursors of a count too large to materialize.
#[test]
fn a_capped_factory_keeps_the_newest_items_of_a_huge_count() {
    let library = StubLibrary([("a.row".to_owned(), ctrl("row", Some("panel"), json!({})))].into());
    let mut list = counted_factory(i32::MAX, "a.row");
    list.factory.as_mut().unwrap().max_children_size = Some(2);
    let bound = bind(&list, &DataSource::default(), &library);
    let indices: Vec<_> = bound
        .children
        .iter()
        .map(|child| prop(child, "collection_index").clone())
        .collect();
    assert_eq!(indices, [json!(i32::MAX - 2), json!(i32::MAX - 1)]);
}

// A huge count neither recurses, retries a failing control per item, nor passes the node budget.
#[test]
fn huge_counts_of_cyclic_or_missing_controls_stop() {
    let root = std::sync::Arc::new(counted_factory(i32::MAX, "a.loop"));
    let library = StubLibrary([("a.loop".to_owned(), (*root).clone())].into());
    let mut state = BindState::new().with_node_limit(1_000);
    let (bound, notes) = bind_stateful(&root, &DataSource::default(), &library, &mut state);
    assert_eq!(bound.children.len(), 999);
    assert!(bound.children.iter().all(|child| child.children.is_empty()));
    for expected in ["factory expansion", "node limit"] {
        assert!(
            notes.iter().any(|note| note.contains(expected)),
            "{notes:?}"
        );
    }

    let missing = bind(&root, &DataSource::default(), &EmptyLibrary);
    assert!(missing.children.is_empty());
}

// A rescaling grid whose item cap a view computes from another control's value
// creates its cells once views settle, also inside a layout a view reveals.
#[test]
fn grid_cap_from_a_view_on_another_control_creates_its_cells() {
    let template = ctrl("cell", Some("panel"), json!({}));
    let library = StubLibrary(BTreeMap::from([("a.cell".to_owned(), template)]));
    let title_view = |target: &str| {
        json!({
            "binding_type": "view",
            "source_control_name": "form_title",
            "source_property_name": "#ft",
            "target_property_name": target
        })
    };
    for revealed in [false, true] {
        let title = ctrl(
            "form_title",
            Some("label"),
            json!({ "property_bag": { "#ft": "Free For All§zfp0;" } }),
        );
        let grid = ctrl(
            "main_grid",
            Some("grid"),
            json!({
                "grid_item_template": "a.cell",
                "grid_rescaling_type": "horizontal",
                "collection_name": "form_buttons",
                "bindings": [
                    title_view("#t"),
                    {
                        "binding_type": "view",
                        "source_property_name": "(1 * (5 - (not ((#t - 'fp0;') = #t))))",
                        "target_property_name": "#maximum_grid_items"
                    }
                ]
            }),
        );
        let grid = if revealed {
            ctrl_children(
                "layout",
                Some("panel"),
                json!({
                    "visible": false,
                    "bindings": [
                        title_view("#t"),
                        {
                            "binding_type": "view",
                            "source_property_name": "(not ((#t - 'fp0;') = #t))",
                            "target_property_name": "#visible"
                        }
                    ]
                }),
                vec![grid],
            )
        } else {
            grid
        };
        let root = ctrl_children("root", Some("panel"), json!({}), vec![title, grid]);
        let mut data = DataSource::default();
        data.set_collection(
            "form_buttons",
            (0..5)
                .map(|index| CollectionItem::new(index.to_string()))
                .collect(),
        );
        let bound = bind(&root, &data, &library);
        let grid = if revealed {
            &bound.children[1].children[0]
        } else {
            &bound.children[1]
        };
        let cells = grid
            .children
            .iter()
            .filter(|cell| cell.properties.get("collection_index").is_some())
            .count();
        assert_eq!(cells, 4, "revealed {revealed}");
    }
}

/// Selecting a radio overrides the state a global `#toggle_state` binding left on the toggle's
/// native properties, so its look follows the selection.
#[test]
fn a_selected_radio_replaces_its_bound_toggle_state() {
    let tab = |name: &str, index: u64, default_state: bool| {
        ctrl(
            name,
            Some("toggle"),
            json!({
                "radio_toggle_group": true, "toggle_name": "navigation_tab",
                "toggle_group_forced_index": index, "toggle_default_state": default_state,
                "bindings": [ { "binding_type": "global", "binding_name": "#toggle_state",
                    "binding_name_override": "#toggle_state" } ]
            }),
        )
    };
    let screen = ctrl_children(
        "tabs",
        Some("stack_panel"),
        json!({}),
        vec![tab("first", 0, true), tab("second", 1, false)],
    );
    let mut data = DataSource::new();
    data.set_strict(true);
    data.select_radio("navigation_tab", 1);
    let bound = bind(&screen, &data, &EmptyLibrary);
    assert_eq!(
        prop(bound.child("first").unwrap(), "#toggle_state"),
        &json!(false)
    );
    assert_eq!(
        prop(bound.child("second").unwrap(), "#toggle_state"),
        &json!(true)
    );
}

/// A `view` binding writes after the toggle's other bindings, and the selection still wins.
#[test]
fn a_selected_radio_replaces_its_view_bound_toggle_state() {
    let tab = |name: &str, index: u64, authored: bool| {
        ctrl(
            name,
            Some("toggle"),
            json!({
                "radio_toggle_group": true, "toggle_name": "navigation_tab",
                "toggle_group_forced_index": index,
                "property_bag": { "#authored": authored },
                "bindings": [ { "binding_type": "view", "source_property_name": "#authored",
                    "target_property_name": "#toggle_state" } ]
            }),
        )
    };
    let screen = ctrl_children(
        "tabs",
        Some("stack_panel"),
        json!({}),
        vec![tab("first", 0, true), tab("second", 1, false)],
    );
    let mut data = DataSource::new();
    data.select_radio("navigation_tab", 1);
    let bound = bind(&screen, &data, &EmptyLibrary);
    assert_eq!(
        prop(bound.child("first").unwrap(), "#toggle_state"),
        &json!(false)
    );
    assert_eq!(
        prop(bound.child("second").unwrap(), "#toggle_state"),
        &json!(true)
    );
}
