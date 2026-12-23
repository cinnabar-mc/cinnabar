//! Cyclers turning on their page buttons, and the page indicators that follow them.

use json_ui::{
    ControlLibrary, ControlRef, DataSource, Draw, LaidOut, ResolvedControl, bind, emit, layout_with,
};
use serde_json::{Value, json};

use crate::interaction::harness::*;

const AWAY: [f64; 2] = [150.0, 150.0];

/// A cycler over `entries` turning on `button.right` and `button.left`.
fn cycler(name: &str, kind: &str, entries: &[&str], extra: Value) -> ResolvedControl {
    let mut props = json!({
        "size": [20, 20],
        "next_sub_page_button_name": "button.next_page",
        "prev_sub_page_button_name": "button.previous_page",
        "button_mappings": [
            { "from_button_id": "button.right", "to_button_id": "button.next_page", "mapping_type": "global", "scope": "view" },
            { "from_button_id": "button.left", "to_button_id": "button.previous_page", "mapping_type": "global", "scope": "view" },
            { "from_button_id": "button.next_page", "to_button_id": "button.next_page", "mapping_type": "global", "scope": "view" }
        ]
    });
    let (list, entries) = match kind {
        "image_cycler" => (
            "images",
            entries
                .iter()
                .map(|entry| json!({ "texture_path": entry }))
                .collect(),
        ),
        _ => ("text_labels", json!(entries)),
    };
    props[list] = entries;
    if let (Value::Object(props), Value::Object(extra)) = (&mut props, extra) {
        props.extend(extra);
    }
    ctrl(name, kind, props, vec![])
}

/// The texture or text the control named `name` draws.
fn drawn(screen: &Screen, name: &str) -> Option<String> {
    let bound = screen.bound();
    let (laid, _) = layout_with(&bound, [200.0, 200.0], &env(), &screen.view);
    emit(&laid, &env())
        .into_iter()
        .find(|node| node.name == name)
        .and_then(|node| match node.draw {
            Draw::Sprite { texture, .. } => Some(texture),
            Draw::Text { text, .. } => Some(text),
            _ => None,
        })
}

fn tap(screen: &mut Screen, id: &str) {
    screen.press(id, true, AWAY, 0.0);
    screen.press(id, false, AWAY, 0.05);
}

// Next and previous step one page and wrap at both ends.
#[test]
fn cyclers_step_and_wrap() {
    for kind in ["image_cycler", "label_cycler"] {
        let mut screen = Screen::new(page(vec![cycler("c", kind, &["a", "b", "c"], json!({}))]));
        assert_eq!(drawn(&screen, "c").as_deref(), Some("a"));
        for (button, shown) in [
            ("button.right", "b"),
            ("button.right", "c"),
            ("button.right", "a"),
            ("button.left", "c"),
            ("button.left", "b"),
        ] {
            tap(&mut screen, button);
            assert_eq!(
                drawn(&screen, "c").as_deref(),
                Some(shown),
                "{kind} {button}"
            );
        }
    }
}

// A held button turns one page, however often its press repeats.
#[test]
fn a_held_button_turns_once() {
    let mut screen = Screen::new(page(vec![cycler(
        "c",
        "label_cycler",
        &["a", "b", "c"],
        json!({}),
    )]));
    screen.press("button.right", true, AWAY, 0.0);
    screen.press("button.right", true, AWAY, 0.1);
    assert_eq!(drawn(&screen, "c").as_deref(), Some("b"));
}

// Neither end of a one-page or empty list leads anywhere.
#[test]
fn short_lists_stay_on_their_first_page() {
    let lists: [(&[&str], Option<&str>); 2] = [(&["only"], Some("only")), (&[], None)];
    for kind in ["image_cycler", "label_cycler"] {
        for (entries, shown) in lists {
            let mut screen = Screen::new(page(vec![cycler("c", kind, entries, json!({}))]));
            for button in ["button.right", "button.left", "button.left"] {
                tap(&mut screen, button);
                assert_eq!(drawn(&screen, "c").as_deref(), shown, "{kind} {button}");
            }
        }
    }
}

// A page left past the end by a longer list steps from the last entry shown.
#[test]
fn a_shrunk_list_steps_back_from_its_last_page() {
    for kind in ["image_cycler", "label_cycler"] {
        let list = |entries: &[&str]| page(vec![cycler("c", kind, entries, json!({}))]);
        let mut screen = Screen::new(list(&["a", "b", "c", "d", "e", "f"]));
        tap(&mut screen, "button.left");
        assert_eq!(drawn(&screen, "c").as_deref(), Some("f"), "{kind}");
        screen.root = list(&["a", "b", "c"]);
        assert_eq!(drawn(&screen, "c").as_deref(), Some("c"), "{kind}");
        tap(&mut screen, "button.left");
        assert_eq!(drawn(&screen, "c").as_deref(), Some("b"), "{kind}");
    }
}

fn linked() -> Vec<ResolvedControl> {
    vec![
        cycler("picture", "image_cycler", &["a", "b", "c"], json!({})),
        cycler(
            "caption",
            "label_cycler",
            &["A", "B", "C"],
            json!({ "target_cycler_to_compare": "picture" }),
        ),
    ]
}

// A cycler does not consume its buttons, so a linked pair stays on one page.
#[test]
fn linked_cyclers_turn_together() {
    let mut screen = Screen::new(page(linked()));
    for (button, picture, caption) in [
        ("button.left", "c", "C"),
        ("button.right", "a", "A"),
        ("button.right", "b", "B"),
    ] {
        tap(&mut screen, button);
        assert_eq!(drawn(&screen, "picture").as_deref(), Some(picture));
        assert_eq!(drawn(&screen, "caption").as_deref(), Some(caption));
    }
}

// An on-screen arrow reaches the cyclers through its global-scope mapping, even under one.
#[test]
fn a_global_scope_button_turns_the_page() {
    let arrow = |scope: &str| {
        ctrl(
            "arrow",
            "button",
            json!({ "size": [20, 20], "button_mappings": [
                { "from_button_id": "button.menu_select", "to_button_id": "button.next_page", "mapping_type": "pressed", "scope": scope }
            ] }),
            vec![],
        )
    };
    for (scope, shown) in [("global", "B"), ("controller", "A")] {
        let mut children = vec![arrow(scope)];
        children.extend(linked());
        let mut screen = Screen::new(page(children));
        let events = screen.click([5.0, 5.0]);
        assert!(button_ids(&events).contains(&"button.next_page".to_owned()));
        assert_eq!(drawn(&screen, "caption").as_deref(), Some(shown), "{scope}");
        assert_eq!(screen.view.hovered.as_deref(), Some("/root/arrow"));
    }
}

/// Resolves every reference to an indicator cell.
struct Cells;
impl ControlLibrary for Cells {
    fn resolve(&self, _reference: &ControlRef) -> Option<ResolvedControl> {
        let marker = |name| ctrl(name, "panel", json!({ "size": ["100%", "100%"] }), vec![]);
        Some(ctrl(
            "cell",
            "panel",
            json!({ "size": ["fill", "100%"] }),
            vec![ctrl(
                "inner",
                "panel",
                json!({ "size": ["100%", "100%"] }),
                vec![marker("on"), marker("off")],
            )],
        ))
    }
}

fn indicator() -> ResolvedControl {
    ctrl(
        "pages",
        "grid_page_indicator",
        json!({
            "size": [100, 10], "grid_item_template": "test.cell",
            "grid_item_when_current": "on", "grid_item_when_not_current": "off",
            "collection_name": "pages", "cycler_manager_size_control_target": "c"
        }),
        vec![],
    )
}

/// Each indicator cell's `[x, y, w]` and whether it marks the current page.
fn cells(screen: &Screen) -> Vec<([f64; 3], bool)> {
    let mut data = DataSource::new();
    data.set_components(screen.view.components.clone());
    let bound = bind(&screen.root, &data, &Cells);
    let (laid, _) = layout_with(&bound, [200.0, 200.0], &env(), &screen.view);
    let shown = |cell: &LaidOut<'_>, name: &str| {
        let inner = &cell.children[0];
        let marker = inner
            .children
            .iter()
            .find(|child| child.control.name == name);
        marker.expect("marker").visible
    };
    find(&laid, "pages")
        .children
        .iter()
        .map(|cell| {
            assert_ne!(shown(cell, "on"), shown(cell, "off"));
            let rect = cell.rect;
            ([rect.x, rect.y, rect.w], shown(cell, "on"))
        })
        .collect()
}

// One equal cell per page in a single row, whatever the division rounds to.
#[test]
fn an_indicator_holds_an_equal_cell_per_page() {
    for pages in 1..=60 {
        let entries = vec!["entry"; pages];
        let screen = Screen::new(page(vec![
            indicator(),
            cycler("c", "label_cycler", &entries, json!({})),
        ]));
        let cells = cells(&screen);
        assert_eq!(cells.len(), pages);
        let width = 100.0 / pages as f64;
        for (index, ([x, y, w], current)) in cells.into_iter().enumerate() {
            assert_eq!([x, y, w], [width * index as f64, 0.0, width], "{pages}");
            assert_eq!(current, index == 0);
        }
    }
}

// The marked cell follows the cycler, wrapping with it.
#[test]
fn an_indicator_marks_the_current_page() {
    let mut screen = Screen::new(page(vec![
        indicator(),
        cycler("c", "image_cycler", &["a", "b", "c"], json!({})),
    ]));
    for (button, current) in [
        ("button.right", 1),
        ("button.right", 2),
        ("button.right", 0),
        ("button.left", 2),
    ] {
        tap(&mut screen, button);
        let marked: Vec<_> = cells(&screen).iter().map(|(_, marked)| *marked).collect();
        let expected: Vec<_> = (0..3).map(|index| index == current).collect();
        assert_eq!(marked, expected);
    }
}

// A cycler in a hidden subtree, which binding leaves unbuilt, still sizes its indicator.
#[test]
fn an_indicator_finds_a_hidden_cycler() {
    let hidden = ctrl(
        "hidden",
        "panel",
        json!({ "size": [20, 20], "visible": false }),
        vec![cycler("c", "label_cycler", &["a", "b"], json!({}))],
    );
    let screen = Screen::new(page(vec![indicator(), hidden]));
    assert_eq!(cells(&screen).len(), 2);
}

// Without its cycler an indicator is an ordinary grid, and an empty cycler gives it no cells.
#[test]
fn an_indicator_without_pages_holds_no_cells() {
    let screen = Screen::new(page(vec![indicator()]));
    assert!(cells(&screen).is_empty());
    let screen = Screen::new(page(vec![
        indicator(),
        cycler("c", "label_cycler", &[], json!({})),
    ]));
    assert!(cells(&screen).is_empty());
}
