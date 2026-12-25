//! A change rebuilds the controls that read it where they sit, and leaves what a full bind would.

use super::*;
use crate::{CachedLibrary, Catalog, CatalogLibrary, CollectionItem, Context, FactoryItem};

/// A HUD-like screen: a feed hoisted beside fixed controls, a collection, a gated panel, and views
/// reading siblings and fed controls by name.
const SCREEN: &str = r##"{"namespace":"carry",
    "line":{"type":"panel","controls":[
        {"line_text":{"type":"label","text":"#text","bindings":[{"binding_name":"#unit"}]}}]},
    "row":{"type":"label","text":"#row","bindings":[
        {"binding_type":"collection","binding_collection_name":"rows","binding_name":"#row"}]},
    "root":{"type":"panel","controls":[
        {"status":{"type":"panel","controls":[
            {"level":{"type":"label","text":"#level","bindings":[{"binding_name":"#level"}]}},
            {"mirror":{"type":"label","text":"#copy","bindings":[{
                "binding_type":"view","source_control_name":"level","resolve_sibling_scope":true,
                "source_property_name":"(#level + '!')","target_property_name":"#copy"}]}}]}},
        {"feed":{"type":"panel","controls":[
            {"before":{"type":"label","text":"kept"}},
            {"lines":{"type":"factory","name":"lines","control_ids":{"line":"carry.line"}}},
            {"after":{"type":"label","text":"kept"}}]}},
        {"rows":{"type":"stack_panel","collection_name":"rows",
            "factory":{"name":"row_factory","control_name":"carry.row"},
            "bindings":[{"binding_name":"#row_count","binding_name_override":"#collection_length"}]}},
        {"gate":{"type":"panel",
            "bindings":[{"binding_name":"#open","binding_name_override":"#visible"}],
            "controls":[{"gated":{"type":"label","text":"#level","bindings":[{
                "binding_name":"#level","binding_condition":"visible"}]}}]}},
        {"echo":{"type":"label","text":"#heard","bindings":[{
            "binding_type":"view","source_control_name":"line_text",
            "source_property_name":"#text","target_property_name":"#heard"}]}}
    ]}}"##;

#[derive(Clone)]
struct Model {
    level: i64,
    unit: i64,
    open: bool,
    lines: Vec<(&'static str, f64)>,
    rows: Vec<&'static str>,
}

impl Model {
    fn data(&self) -> DataSource {
        let text = |text: &str| Scalar::Text(text.into());
        let mut data = DataSource::new();
        data.set_global("#level", Scalar::Int(self.level));
        data.set_global("#unit", Scalar::Int(self.unit));
        data.set_global("#open", Scalar::Bool(self.open));
        data.set_global("#row_count", Scalar::Int(self.rows.len() as i64));
        data.set_factory(
            "lines",
            self.lines
                .iter()
                .map(|(line, born)| FactoryItem::new("line", *born).value("#text", text(line)))
                .collect(),
        );
        data.set_collection(
            "rows",
            self.rows
                .iter()
                .map(|row| CollectionItem::default().with("#row", text(row)))
                .collect(),
        );
        data
    }
}

/// A named edit and the only controls it may rebuild once the screen has settled.
type Edit = (&'static str, &'static [&'static str], fn(&mut Model));

#[test]
fn incremental_refreshes_match_full_binds_and_rebuild_only_their_readers() {
    let mut catalog = Catalog::default();
    catalog.overlay_text("ui/carry.json", SCREEN);
    let context = Context::empty();
    let library = || CatalogLibrary {
        catalog: &catalog,
        context: &context,
    };
    let root = Arc::new(
        crate::resolve(&catalog, "carry.root", &context)
            .control
            .unwrap(),
    );
    let cache = crate::ResolveCache::default();
    let cached = CachedLibrary {
        library: library(),
        cache: &cache,
    };
    let mut model = Model {
        level: 1,
        unit: 1,
        open: true,
        lines: vec![("a", 0.0), ("b", 1.0)],
        rows: vec!["x", "y", "z"],
    };
    let (mut full, mut state) = (BindState::new(), BindState::new());
    let mut measures = crate::MeasureCache::default();
    crate::bind_stateful(&root, &model.data(), &library(), &mut full);
    let mut bound = crate::bind_incremental(&root, &Arc::new(model.data()), &cached, &mut state);
    let mut refresh = |model: &Model, step: &str| {
        let data = Arc::new(model.data());
        let (expected, _) = crate::bind_stateful(&root, &data, &library(), &mut full);
        crate::rebind(&root, &data, &cached, &mut state, &mut bound, &mut measures);
        assert!(bound == expected, "{step}: bound trees differ");
        state.rebuilt_paths()
    };
    let edits: [Edit; 10] = [
        ("label", &["/level", "/gated"], |model| model.level = 2),
        ("fed controls", &["/line_text"], |model| model.unit = 2),
        ("row item", &["/row"], |model| model.rows[1] = "edited"),
        ("feed update", &["/feed", "/line"], |model| {
            model.lines[0].0 = "c";
        }),
        ("feed insertion", &["/feed", "/line"], |model| {
            model.lines.push(("d", 2.0));
        }),
        ("feed removal", &["/feed", "/line"], |model| {
            model.lines.remove(0);
        }),
        ("rows added", &["/rows"], |model| model.rows.push("w")),
        ("hidden", &["/gate"], |model| model.open = false),
        ("changed while hidden", &["/level"], |model| model.level = 3),
        ("shown", &["/gate"], |model| model.open = true),
    ];
    for (name, readers, edit) in edits {
        for _ in 0..3 {
            refresh(&model, name);
        }
        assert!(refresh(&model, name).is_empty(), "{name}: never settled");
        edit(&mut model);
        let rebuilt = refresh(&model, name);
        assert!(!rebuilt.is_empty(), "{name}: nothing rebuilt");
        assert!(
            rebuilt
                .iter()
                .all(|path| readers.iter().any(|reader| path.contains(reader))),
            "{name} rebuilt more than {readers:?}: {rebuilt:?}"
        );
    }
}

#[test]
fn a_changed_binding_rebuilds_neither_its_ancestors_nor_their_other_children() {
    let mut tree = reader("caption", "#caption");
    for depth in 0..8 {
        let mut children: Vec<_> = (0..32)
            .map(|index| reader(&format!("fixed{index}"), "#fixed"))
            .collect();
        children.push(tree);
        tree = control(&format!("layer{depth}"), "panel", json!({}), children);
    }
    let root = Arc::new(tree);
    let data = |caption: &str| {
        let mut data = DataSource::new();
        data.set_global("#fixed", Scalar::Text("kept".into()));
        data.set_global("#caption", Scalar::Text(caption.into()));
        Arc::new(data)
    };
    let mut state = BindState::new();
    for _ in 0..2 {
        crate::bind_incremental(&root, &data("first"), &EmptyLibrary, &mut state);
    }
    let bound = crate::bind_incremental(&root, &data("second"), &EmptyLibrary, &mut state);
    assert_eq!(state.rebuilt(), 1, "{:?}", state.rebuilt_paths());
    let cold = crate::bind(&root, &data("second"), &EmptyLibrary);
    assert!(bound == cold);
}

#[test]
fn views_run_once_for_each_write_to_the_bag_they_read() {
    const READERS: usize = 64;
    let mut children = vec![reader("source", "#value")];
    children.extend((0..READERS).map(|index| {
        control(
            &format!("reader{index}"),
            "label",
            json!({"text":"#text", "bindings":[{
                "binding_type":"view", "source_control_name":"source",
                "source_property_name":"(#value + '!')", "target_property_name":"#text"
            }]}),
            vec![],
        )
    }));
    let root = Arc::new(control("root", "panel", json!({}), children));
    let data = |value: &str| {
        let mut data = DataSource::new();
        data.set_global("#value", Scalar::Text(value.into()));
        Arc::new(data)
    };
    let mut state = BindState::new();
    for _ in 0..3 {
        crate::bind_incremental(&root, &data("a"), &EmptyLibrary, &mut state);
    }
    assert_eq!(state.views_run(), 0);
    let bound = crate::bind_incremental(&root, &data("b"), &EmptyLibrary, &mut state);
    assert_eq!(captions(&bound)[1..], ["b!"; READERS]);
    assert_eq!(state.views_run(), READERS);
}
