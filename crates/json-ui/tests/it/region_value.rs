//! A hit region reads its collection item from the list its own bindings read.

use json_ui::{
    BindState, Catalog, CollectionItem, Context, DataSource, LayoutEnv, Scalar, ViewState,
    bind_screen, render_bound, resolve,
};
use serde_json::{Value, json};

struct Plain;
impl json_ui::TextMeasure for Plain {
    fn extent(&self, text: &str) -> [f64; 2] {
        [text.len() as f64, 10.0]
    }
}
impl json_ui::TextureSource for Plain {
    fn texture(&self, _: &str) -> Option<json_ui::TextureMeta> {
        None
    }
}

/// A grid of `collection` with one `template` per item.
fn grid(collection: &str, template: &str, count: usize) -> Value {
    json!({"type": "grid", "size": [count * 10, 10], "collection_name": collection,
        "grid_dimensions": [count, 1], "grid_item_template": template})
}

/// Trade screens nest an offer's items in its own list, while a slot reads the shared one.
#[test]
fn nested_and_shared_regions_read_the_value_their_bindings_show() {
    let document = json!({
        "namespace": "regions",
        "slot": {"type": "button", "size": [10, 10], "controls": [{"name": {
            "type": "custom", "renderer": "probe", "size": [10, 10],
            "bindings": [{"binding_type": "collection", "binding_collection_name": "$list",
                "binding_name": "#hover_text"}]
        }}]},
        "offer@regions.slot": {"$list": "offers"},
        "shared@regions.slot": {"$list": "slots"},
        "row": {"type": "panel", "size": [20, 10], "controls": [
            {"offers": grid("offers", "regions.offer", 2)}
        ]},
        "root": {"type": "screen", "controls": [
            {"rows": grid("rows", "regions.row", 2)},
            {"slots": grid("slots", "regions.shared", 2)}
        ]}
    })
    .to_string();
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", &b"{}"[..]),
        (
            "ui/_ui_defs.json",
            &br#"{"ui_defs":["ui/regions.json"]}"#[..],
        ),
        ("ui/regions.json", document.as_bytes()),
    ])
    .unwrap();
    let context = Context::default();
    let root = resolve(&catalog, "regions.root", &context).control.unwrap();
    let items = |texts: [&str; 2]| {
        texts
            .map(|text| {
                CollectionItem::default().with("#hover_text", Scalar::Text(text.to_owned()))
            })
            .to_vec()
    };
    let mut data = DataSource::new();
    data.set_collection("rows", vec![CollectionItem::default(); 2]);
    data.set_scoped_collection("rows", 0, "offers", items(["A", "B"]));
    data.set_scoped_collection("rows", 1, "offers", items(["C", "D"]));
    data.set_collection("slots", items(["E", "F"]));
    let bound = bind_screen(&root, &catalog, &context, &data, &mut BindState::new());
    let env = LayoutEnv {
        text: &Plain,
        textures: &Plain,
    };
    let frame = render_bound(bound, [100.0, 100.0], &env, &ViewState::default());
    let shown: Vec<_> = frame
        .nodes
        .iter()
        .filter_map(|node| match &node.draw {
            json_ui::Draw::Custom { data, .. } => data.get("#hover_text")?.as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(shown, ["A", "B", "C", "D", "E", "F"]);
    let read: Vec<_> = frame
        .hits
        .iter()
        .map(|region| data.region_value(region, "#hover_text"))
        .collect();
    assert_eq!(
        read,
        shown
            .iter()
            .map(|text| Some(Scalar::Text((*text).to_owned())))
            .collect::<Vec<_>>()
            .iter()
            .map(Option::as_ref)
            .collect::<Vec<_>>()
    );
    assert_eq!(data.region_value(&frame.hits[0], "#absent"), None);
}
