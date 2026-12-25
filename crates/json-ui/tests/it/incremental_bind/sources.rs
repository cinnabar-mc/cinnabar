//! Settled controls follow the views and scoped lists they read when those change.

use super::*;

#[test]
fn views_follow_rebuilt_sources_into_reused_controls() {
    let catalog = synthetic();
    let mut pair = Pair::new(&catalog, "inc.root", Context::desktop());
    let mut screen = Synthetic {
        title: Some("a".into()),
        ..Synthetic::default()
    };
    for title in [
        Some("a"),
        Some("a"),
        Some("b"),
        None,
        None,
        Some("c"),
        Some("c"),
    ] {
        screen.title = title.map(str::to_owned);
        pair.refresh(screen.data(), "title");
    }
    let bound = &pair.laid.as_ref().unwrap().bound;
    let copy = find(bound, "mirror_text").properties.get("#copy").cloned();
    assert_eq!(copy, Some(Value::from("c!")));
}

/// Views beside the controls a change rebuilds: two read another control, one reads the screen
/// controller through its own control.
const STANDING_VIEWS: &str = r##"{
  "namespace": "sv",
  "root": {
    "type": "panel", "size": ["100%", "100%"],
    "controls": [
      { "title": {
          "type": "label", "text": "#title", "size": ["default", 10],
          "bindings": [ { "binding_name": "#title" } ]
      } },
      { "mirror": {
          "type": "label", "text": "#copy", "size": ["default", 10], "offset": [0, 12],
          "bindings": [
            { "binding_type": "view", "source_control_name": "title",
              "source_property_name": "(#title + '!')", "target_property_name": "#copy" }
          ]
      } },
      { "echo": {
          "type": "label", "text": "#echo", "size": ["default", 10], "offset": [0, 24],
          "bindings": [
            { "binding_type": "view", "source_control_name": "title",
              "source_property_name": "#title", "target_property_name": "#echo" }
          ]
      } },
      { "tally": {
          "type": "label", "text": "#tally", "size": ["default", 10], "offset": [0, 36],
          "bindings": [
            { "binding_type": "view", "source_property_name": "#count", "target_property_name": "#tally" }
          ]
      } },
      { "counter": {
          "type": "label", "text": "#count", "size": ["default", 10], "offset": [0, 48],
          "bindings": [ { "binding_name": "#count" } ]
      } }
    ]
  }
}"##;

// A settled screen runs only the views a change reaches: views whose control and source
// both stand unchanged, reading no changed controller value, would observe what they last did.
#[test]
fn unrelated_changes_leave_settled_views_standing() {
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/sv.json"]}"#.as_slice(),
        ),
        ("ui/sv.json", STANDING_VIEWS.as_bytes()),
    ])
    .unwrap();
    let data = |title: &str, count: i64| {
        let mut data = DataSource::new();
        data.set_global("#title", Scalar::Text(title.into()));
        data.set_global("#count", Scalar::Int(count));
        data
    };
    let property = |pair: &Pair, control: &str, name: &str| {
        let bound = &pair.laid.as_ref().unwrap().bound;
        find(bound, control).properties.get(name).cloned()
    };
    let mut pair = Pair::new(&catalog, "sv.root", Context::desktop());
    let first = pair.refresh(data("a", 0), "first").views;
    assert!(first >= 3, "the first bind runs every view, ran {first}");
    for _ in 0..2 {
        pair.refresh(data("a", 0), "settle");
    }
    let idle = pair.refresh(data("a", 0), "idle").views;
    assert_eq!(idle, 0, "a settled refresh ran {idle} views");
    for count in 1..4 {
        let views = pair.refresh(data("a", count), "count").views;
        assert!(
            (1..first).contains(&views),
            "a count change runs only the views of the controls it rebuilt, ran {views} of {first}"
        );
        assert_eq!(property(&pair, "tally", "#tally"), Some(Value::from(count)));
    }
    // Views reading another control follow it when it changes.
    pair.refresh(data("b", 3), "title");
    assert_eq!(property(&pair, "mirror", "#copy"), Some(Value::from("b!")));
    assert_eq!(property(&pair, "echo", "#echo"), Some(Value::from("b")));
}

fn find<'a>(control: &'a ResolvedControl, name: &str) -> &'a ResolvedControl {
    fn walk<'a>(control: &'a ResolvedControl, name: &str) -> Option<&'a ResolvedControl> {
        if control.name == name {
            return Some(control);
        }
        control.children.iter().find_map(|child| walk(child, name))
    }
    walk(control, name).unwrap_or_else(|| panic!("no control {name}"))
}

const SCOPED_PANEL: &str = r##"{
  "namespace": "sp",
  "cell": {
    "type": "label", "text": "#title", "size": ["default", 10],
    "bindings": [ { "binding_type": "collection", "binding_collection_name": "heroes", "binding_name": "#title" } ]
  },
  "sub": {
    "type": "label", "text": "#title", "size": ["default", 10],
    "bindings": [ { "binding_type": "collection", "binding_collection_name": "heroes", "binding_name": "#title" } ]
  },
  "row": {
    "type": "stack_panel", "size": ["100%c", 10], "collection_name": "heroes",
    "controls": [
      { "a@sp.cell": { "collection_index": 0 } },
      { "b@sp.cell": { "collection_index": 1 } },
      { "nested": {
          "type": "panel", "size": ["100%c", 10], "collection_index": 1,
          "controls": [ { "subs": {
            "type": "stack_panel", "size": ["100%c", "100%c"], "collection_name": "subs",
            "property_bag": { "#collection_length": 1 },
            "factory": { "name": "subs_factory", "control_name": "sp.sub" }
          } } ]
      } }
    ]
  },
  "root": {
    "type": "screen",
    "controls": [ { "rows": {
      "type": "stack_panel", "orientation": "vertical", "size": ["100%cm", "100%c"],
      "collection_name": "rows",
      "factory": { "name": "rows_factory", "control_name": "sp.row" },
      "bindings": [ { "binding_name": "#row_count", "binding_name_override": "#collection_length" } ]
    } } ]
  }
}"##;

// A settled collection panel kept reading the shared list after its item's own list appeared, and
// stale cells after that list shrank or went away, including cells reached through a nested factory.
#[test]
fn a_scoped_list_registered_later_reaches_settled_collection_panels() {
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/sp.json"]}"#.as_slice(),
        ),
        ("ui/sp.json", SCOPED_PANEL.as_bytes()),
    ])
    .unwrap();
    let title = |text: &str| CollectionItem::new("h").with("#title", Scalar::Text(text.into()));
    let data = |scoped: usize| {
        let mut data = DataSource::new();
        data.set_global("#row_count", Scalar::Num(2.0));
        data.set_collection(
            "rows",
            vec![CollectionItem::new("r"), CollectionItem::new("r")],
        );
        data.set_collection("heroes", vec![title("shared0"), title("shared1")]);
        data.set_collection("subs", vec![CollectionItem::new("s")]);
        let lists = [vec![title("A"), title("B")], vec![title("C"), title("D")]];
        for (row, list) in lists.into_iter().enumerate() {
            if scoped > 0 {
                data.set_scoped_collection("rows", row, "heroes", list[..scoped].to_vec());
            }
        }
        data
    };
    let mut pair = Pair::new(&catalog, "sp.root", Context::desktop());
    // Shared, then each item's own list, a short one, and back to shared.
    for (phase, scoped) in [0, 2, 1, 0].into_iter().enumerate() {
        for step in 0..3 {
            pair.refresh(
                data(scoped),
                &format!("phase {phase} ({scoped} scoped) step {step}"),
            );
        }
    }
}
