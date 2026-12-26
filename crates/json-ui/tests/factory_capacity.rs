//! Work and memory bounds for factories and step sliders with hostile counts.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use json_ui::{
    BindState, CollectionItem, ControlLibrary, ControlRef, DataSource, Factory, ResolvedControl,
    bind, bind_stateful,
};
use serde_json::{Value, json};

#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

/// Fixed controls by reference, recording every lookup.
struct Library {
    controls: BTreeMap<String, ResolvedControl>,
    lookups: RefCell<Vec<String>>,
}

impl Library {
    fn new(controls: impl IntoIterator<Item = (String, ResolvedControl)>) -> Self {
        Self {
            controls: controls.into_iter().collect(),
            lookups: RefCell::default(),
        }
    }
}

impl ControlLibrary for Library {
    fn resolve(&self, reference: &ControlRef) -> Option<ResolvedControl> {
        let reference = reference.to_string();
        let control = self.controls.get(&reference).cloned();
        self.lookups.borrow_mut().push(reference);
        control
    }
}

fn control(kind: &str, properties: Value, factory: Option<Factory>) -> ResolvedControl {
    let Value::Object(properties) = properties else {
        panic!("properties must be an object");
    };
    ResolvedControl {
        name: kind.to_owned(),
        control_type: Some(kind.to_owned()),
        base: None,
        unresolved_base: None,
        properties: properties.into_iter().collect(),
        children: Vec::new(),
        factory,
    }
}

fn panel() -> ResolvedControl {
    control("panel", json!({}), None)
}

/// A list of `i32::MAX` instances of `template`, capped far above any node budget.
fn capped_list(template: &str) -> ResolvedControl {
    control(
        "stack_panel",
        json!({ "property_bag": { "#collection_length": i32::MAX } }),
        Some(Factory {
            control_name: Some(ControlRef::parse(template, "a")),
            max_children_size: Some(usize::MAX),
            ..Default::default()
        }),
    )
}

/// A slider at step `value` whose marks before and after it create `marks`.
fn step_slider(steps: i64, value: i64, marks: [&str; 2]) -> ResolvedControl {
    let ids = ["slider_step", "slider_step_progress"];
    control(
        "slider",
        json!({ "slider_steps": steps, "#slider_value": value }),
        Some(Factory {
            control_ids: ids
                .into_iter()
                .zip(marks)
                .map(|(id, mark)| (id.to_owned(), ControlRef::parse(mark, "a")))
                .collect(),
            ..Default::default()
        }),
    )
}

fn total(control: &ResolvedControl) -> usize {
    1 + control.children.iter().map(total).sum::<usize>()
}

// Queueing survivors at every nesting level would multiply the node budget by the depth.
#[test]
fn nested_capped_factories_share_one_node_budget_without_queueing() {
    const LEVELS: usize = 60;
    const NODES: usize = 4_000;
    let work = || {
        let bind_list = |root: ResolvedControl, library: &Library| {
            let root = Arc::new(root);
            let mut state = BindState::new().with_node_limit(NODES);
            let data = DataSource::default();
            let ((bound, notes), allocations) =
                test_alloc::count(|| bind_stateful(&root, &data, library, &mut state));
            assert_eq!(total(&bound), NODES);
            assert!(
                notes.iter().any(|note| note.contains("node limit")),
                "{notes:?}"
            );
            allocations
        };
        let lists = (1..LEVELS).map(|level| {
            (
                format!("a.list{level}"),
                capped_list(&format!("a.list{}", level + 1)),
            )
        });
        let library = Library::new(lists.chain([(format!("a.list{LEVELS}"), panel())]));
        let flat = bind_list(capped_list(&format!("a.list{LEVELS}")), &library);
        let nested = bind_list(capped_list("a.list1"), &library);
        assert!(nested < flat * 2, "nested {nested}, flat {flat}");
    };
    // Unoptimized binds of this depth need more than a test thread's default stack.
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(work)
        .unwrap()
        .join()
        .unwrap();
}

/// `leaf` under `levels` nested panels.
fn nested(levels: usize, leaf: ResolvedControl) -> ResolvedControl {
    (0..levels).fold(leaf, |child, _| ResolvedControl {
        children: vec![child],
        ..panel()
    })
}

fn depth(control: &ResolvedControl) -> usize {
    1 + control.children.iter().map(depth).max().unwrap_or(0)
}

// A server pack's nested dropdown form once overflowed the main thread's 1 MiB stack on Windows.
#[test]
fn a_deeply_nested_dropdown_form_binds_on_a_1_mib_stack() {
    const LEVELS: usize = 20;
    let list = |collection: &str, factory| {
        control(
            "stack_panel",
            json!({ "collection_name": collection }),
            Some(factory),
        )
    };
    let form = list(
        "custom_form",
        Factory {
            control_ids: [("dropdown".to_owned(), ControlRef::new("a", "dropdown"))].into(),
            ..Default::default()
        },
    );
    let options = list(
        "custom_dropdown",
        Factory {
            control_name: Some(ControlRef::new("a", "option")),
            ..Default::default()
        },
    );
    let library = Library::new([
        ("a.dropdown".to_owned(), nested(LEVELS, options)),
        ("a.option".to_owned(), nested(LEVELS, panel())),
    ]);
    let mut data = DataSource::default();
    data.set_collection("custom_form", vec![CollectionItem::new("dropdown")]);
    data.set_collection("custom_dropdown", vec![CollectionItem::default(); 2]);
    let bound = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || bind(&form, &data, &library))
        .unwrap()
        .join()
        .unwrap();
    // The form, the dropdown's panels and option list, then an option's panels and leaf.
    assert_eq!(depth(&bound), 1 + 2 * (LEVELS + 1));
}

#[test]
fn a_missing_step_mark_is_looked_up_once() {
    let library = Library::new([("a.mark".to_owned(), panel())]);
    let slider = step_slider(100_002, 50_000, ["a.missing", "a.missing_progress"]);
    let bound = bind(&slider, &DataSource::default(), &library);
    assert!(bound.children.is_empty());
    assert_eq!(
        *library.lookups.borrow(),
        ["a.missing", "a.missing_progress"]
    );

    // Only the marks of the missing id are skipped.
    let slider = step_slider(5, 1, ["a.missing", "a.mark"]);
    let bound = bind(&slider, &DataSource::default(), &library);
    assert_eq!(bound.children.len(), 2);
}

// Each mark is the slider itself; its own marks must stop at once, not repeat per step.
#[test]
fn cyclic_step_marks_stop_after_one_try_each() {
    let marks = |mark: ResolvedControl| {
        let library = Library::new([("a.mark".to_owned(), mark)]);
        let slider = step_slider(1_002, 500, ["a.mark", "a.mark"]);
        let data = DataSource::default();
        let (bound, allocations) = test_alloc::count(|| bind(&slider, &data, &library));
        assert_eq!(bound.children.len(), 1_000);
        assert_eq!(total(&bound), 1_001);
        allocations
    };
    let plain = marks(panel());
    let cyclic = marks(step_slider(1_002, 500, ["a.mark", "a.mark"]));
    assert!(cyclic < plain * 5, "cyclic {cyclic}, plain {plain}");
}
