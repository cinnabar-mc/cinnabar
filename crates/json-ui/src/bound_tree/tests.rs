use std::{cell::Cell, sync::Arc};

use serde_json::{Value, json};

use super::{BoundTree, LaidTree};
use crate::{LayoutEnv, ResolvedControl, TextMeasure, TextureMeta, TextureSource, ViewState};

const ROOT: [f64; 2] = [200.0, 200.0];
const TABS: usize = 20;

/// Counts text measurements.
#[derive(Default)]
struct Metrics(Cell<usize>);

impl TextMeasure for Metrics {
    fn extent(&self, text: &str) -> [f64; 2] {
        self.0.set(self.0.get() + 1);
        [text.len() as f64 * 6.0, 9.0]
    }
}

impl TextureSource for Metrics {
    fn texture(&self, _: &str) -> Option<TextureMeta> {
        None
    }
}

fn node(
    name: &str,
    kind: &str,
    mut properties: Value,
    children: Vec<ResolvedControl>,
) -> ResolvedControl {
    properties["anchor_from"] = json!("top_left");
    properties["anchor_to"] = json!("top_left");
    ResolvedControl {
        name: name.into(),
        control_type: Some(kind.into()),
        properties: properties
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        children,
        base: None,
        unresolved_base: None,
        factory: None,
    }
}

/// A column of labels beside a scroll view of 60 labelled buttons.
fn screen() -> ResolvedControl {
    let label = |name: String| node(&name, "label", json!({"text": name}), vec![]);
    let column = |name: &str, children| {
        let size = json!({"size": [90, "100%c"], "orientation": "vertical"});
        node(name, "stack_panel", size, children)
    };
    let rows = (0..60)
        .map(|index| {
            let text = vec![label(format!("text{index}"))];
            node(
                &format!("row{index}"),
                "button",
                json!({"size": [90, 20]}),
                text,
            )
        })
        .collect();
    let viewport = json!({"size": [90, 100], "clips_children": true});
    let view = node(
        "view",
        "scroll_view",
        json!({
            "size": [100, 100], "offset": [100, 0],
            "scroll_content": "content", "scroll_view_port": "viewport",
            "scrollbar_track": "track", "scrollbar_box": "box",
        }),
        vec![
            node("viewport", "panel", viewport, vec![column("content", rows)]),
            node(
                "track",
                "scroll_track",
                json!({"size": [8, 100], "offset": [90, 0]}),
                vec![node(
                    "box",
                    "scrollbar_box",
                    json!({"size": [8, 10], "draggable": "vertical"}),
                    vec![],
                )],
            ),
        ],
    );
    let tabs = (0..TABS).map(|index| label(format!("tab{index}")));
    node(
        "root",
        "panel",
        json!({"size": [200, 200]}),
        vec![column("tabs", tabs.collect()), view],
    )
}

fn lay_out(tree: BoundTree, metrics: &Metrics, offset: f64) -> LaidTree {
    let env = LayoutEnv {
        text: metrics,
        textures: metrics,
    };
    let state = ViewState {
        scroll: [("/root/view".to_owned(), offset)].into_iter().collect(),
        ..ViewState::default()
    };
    tree.lay_out_gated(ROOT, &env, &state)
}

fn assert_same_output(reused: &LaidTree, fresh: &LaidTree) {
    let (reused, fresh) = (reused.render(), fresh.render());
    assert_eq!(reused.nodes, fresh.nodes);
    assert_eq!(reused.hits, fresh.hits);
    assert_eq!(reused.report, fresh.report);
}

// Each scroll step reuses the tree's work and still matches a layout from nothing.
#[test]
fn scrolling_reuses_the_layout_and_matches_a_fresh_one() {
    let metrics = Metrics::default();
    let mut laid = lay_out(BoundTree::new(screen()), &metrics, 0.0);
    for offset in [35.0, 400.0, 1100.0, 0.0] {
        metrics.0.set(0);
        laid = lay_out(laid.into_bound(), &metrics, offset);
        let reused_text = metrics.0.replace(0);
        let fresh = lay_out(BoundTree::new(screen()), &metrics, offset);
        assert_eq!(laid.render().report.scrolls["/root/view"].offset, offset);
        assert!(!laid.render().hits.is_empty());
        assert_same_output(&laid, &fresh);
        assert!(laid.placed() + TABS <= fresh.placed(), "offset {offset}");
        assert!(reused_text < metrics.0.get(), "offset {offset}");
    }
}

// The copy lives at new addresses, and the old ones may be freed and reused.
#[test]
fn a_shared_layout_gives_its_tree_back_without_measurements() {
    let metrics = Metrics::default();
    let laid = lay_out(BoundTree::new(screen()), &metrics, 0.0);
    let held = Arc::clone(laid.render());
    assert!(laid.measures.retained_entries() > 0);
    let bound = laid.into_bound();
    assert_eq!(bound.measures.retained_entries(), 0);
    assert!(!std::ptr::eq(
        bound.control().children.as_ptr(),
        held.bound.children.as_ptr()
    ));
    drop(held);
    let laid = lay_out(bound, &metrics, 400.0);
    assert_same_output(&laid, &lay_out(BoundTree::new(screen()), &metrics, 400.0));
}

#[test]
fn an_unshared_layout_gives_its_tree_back_in_place() {
    let laid = lay_out(BoundTree::new(screen()), &Metrics::default(), 0.0);
    let children = laid.render().bound.children.as_ptr();
    let measured = laid.measures.retained_entries();
    let bound = laid.into_bound();
    assert!(std::ptr::eq(bound.control().children.as_ptr(), children));
    assert_eq!(bound.measures.retained_entries(), measured);
    assert_eq!(bound.remeasured().measures.retained_entries(), 0);
}
