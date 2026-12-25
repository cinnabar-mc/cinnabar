use super::*;
use crate::engine::server_form::FormTree;

const TABS: usize = 20;

/// A column of tabs beside a scroll view of 60 buttons, each as wide as its label.
pub(super) fn long_form() -> Catalog {
    long_form_with(json!({}), json!({}))
}

/// [`long_form`] whose root also has `properties`, naming `animations`.
fn long_form_with(properties: Value, animations: Value) -> Catalog {
    let at = |mut control: Value| {
        control["anchor_from"] = json!("top_left");
        control["anchor_to"] = json!("top_left");
        control
    };
    let tabs: Vec<_> = (0..TABS)
        .map(|index| json!({format!("tab{index}"):{"type":"image","size":[4,1],"color":[0,0,1]}}))
        .collect();
    let rows: Vec<_> = (0..60)
        .map(|index| {
            json!({format!("row{index}"):{"type":"button","size":["100%cm",10],"controls":[
                {"fill":{"type":"image","size":[4,4],"color":[1,0,0]}},
                {"text":{"type":"label","text":"row"}}
            ]}})
        })
        .collect();
    let content = at(json!({
        "type":"stack_panel","orientation":"vertical","size":[90,"100%c"],"controls":rows
    }));
    let port = at(json!({
        "type":"panel","size":[90,"100%"],"clips_children":true,"controls":[{"content":content}]
    }));
    let thumb = at(json!({"type":"panel","size":[8,10],"draggable":"vertical"}));
    let track = at(json!({
        "type":"panel","size":[8,"100%"],"offset":[90,0],"controls":[{"box":thumb}]
    }));
    let view = at(json!({
        "type":"scroll_view","size":[100,"100%"],"offset":[50,0],
        "scroll_view_port":"port","scroll_content":"content",
        "scrollbar_track":"track","scrollbar_box":"box",
        "controls":[{"port":port},{"track":track}]
    }));
    let column = at(json!({
        "type":"stack_panel","orientation":"vertical","size":[4,"100%c"],"controls":tabs
    }));
    let mut root =
        json!({"type":"panel","size":["100%","100%"],"controls":[{"tabs":column},{"view":view}]});
    root.as_object_mut()
        .unwrap()
        .extend(properties.as_object().unwrap().clone());
    catalog(root, animations)
}

fn root_key() -> String {
    let (_, name) = json_ui::form_template(&model()).split_once('.').unwrap();
    format!("/{name}")
}

pub(super) fn scrolled(offset: f64) -> ViewState {
    ViewState {
        scroll: [(format!("{}/view", root_key()), offset)]
            .into_iter()
            .collect(),
        ..ViewState::default()
    }
}

/// Paints the form scrolled to `offset` after `adjust` changes the frame's other inputs.
fn paint_scrolled(
    engine: &mut FormEngine,
    offset: f64,
    adjust: fn(&mut PaintFrame<'_>),
) -> (EngineFrame, Vec<UiNode>) {
    paint(engine, 0.0, |engine, frame| {
        adjust(frame);
        engine.render(&model(), &scrolled(offset), frame)
    })
}

/// Translates every label to a wider one.
fn longer(_: &str) -> Option<Arc<str>> {
    Some("a longer row".into())
}

fn placed(engine: &FormEngine) -> usize {
    match engine.cache.as_ref().unwrap().tree.as_ref().unwrap() {
        FormTree::Static(laid) => laid.placed(),
        _ => panic!("the form has no layout animation"),
    }
}

/// Text layouts carry ids in measuring order, so nodes compare by where they draw.
pub(super) fn assert_same_frame(
    (reused, reused_nodes): &(EngineFrame, Vec<UiNode>),
    (fresh, fresh_nodes): &(EngineFrame, Vec<UiNode>),
) {
    let bounds = |nodes: &[UiNode]| nodes.iter().map(UiNode::bounds).collect::<Vec<_>>();
    assert_eq!(reused.hits, fresh.hits);
    assert_eq!(reused.report, fresh.report);
    assert_eq!(bounds(reused_nodes), bounds(fresh_nodes));
}

// Scrolling keeps the bound tree and what it measured, and draws as a fresh form would.
#[test]
fn scrolling_a_static_form_reuses_its_layout() {
    let catalog = long_form();
    let mut form = engine(catalog.clone());
    paint_scrolled(&mut form, 0.0, |_| {});
    for (step, offset) in [35.0, 300.0, 0.0].into_iter().enumerate() {
        let reused = paint_scrolled(&mut form, offset, |_| {});
        let mut cold = engine(catalog.clone());
        let fresh = paint_scrolled(&mut cold, offset, |_| {});
        assert!(!fresh.0.hits.is_empty());
        let metrics = &fresh.0.report.scrolls[&format!("{}/view", root_key())];
        assert_eq!(metrics.offset, offset);
        assert_same_frame(&reused, &fresh);
        assert!(placed(&form) + TABS <= placed(&cold), "offset {offset}");
        assert_eq!(form.passes, [1, step + 2]);
    }
}

// Measurements outlive a scroll, never the language or viewport they were taken under.
#[test]
fn a_scrolled_static_form_measures_again_when_its_inputs_change() {
    let changes: [fn(&mut PaintFrame<'_>); 3] = [
        |_| {},
        |frame| {
            frame.language = [1; 3];
            frame.translate = &longer;
        },
        |frame| frame.content = frame.content.map(|side| side / 2.0),
    ];
    let catalog = long_form();
    let mut form = engine(catalog.clone());
    let mut previous = paint_scrolled(&mut form, 0.0, |_| {});
    for (change, offset) in [(1, 0.0), (0, 35.0), (2, 35.0), (1, 70.0), (0, 0.0)] {
        let next = paint_scrolled(&mut form, offset, changes[change]);
        let fresh = paint_scrolled(&mut engine(catalog.clone()), offset, changes[change]);
        assert_same_frame(&next, &fresh);
        assert_ne!(
            next.0.hits, previous.0.hits,
            "change {change} moves the rows"
        );
        previous = next;
    }
}

// A form with a layout animation keeps its bound tree, so a view change resumes its entrance.
#[test]
fn an_animated_form_continues_across_view_changes() {
    let mut form = engine(catalog(
        json!({"type":"panel","size":[200,100],"controls":[{"moving":{
            "type":"panel","size":[40,20],"offset":"@fixture.move","draggable":"horizontal",
            "anchor_from":"top_left","anchor_to":"top_left",
            "controls":[{"press":{"type":"button"}}]
        }}]}),
        json!({"move":{"anim_type":"offset","from":[0,0],"to":[20,0],"duration":1}}),
    ));
    for (now, drag) in [(0.0, 5.0), (0.5, 30.0), (1.0, 50.0)] {
        let mut view = ViewState::default();
        view.drags
            .insert(format!("{}/moving", root_key()), [drag, 0.0]);
        let (frame, _) = paint(&mut form, now, |engine, frame| {
            engine.render(&model(), &view, frame)
        });
        let hit = frame.hits.iter().find(|hit| hit.name == "press").unwrap();
        assert_eq!(hit.rect.x, drag + 20.0 * now);
        let tree = form.cache.as_ref().unwrap().tree.as_ref().unwrap();
        assert!(matches!(tree, FormTree::Geometry(_)));
    }
    assert_eq!(form.passes, [1, 3]);
}

// Once an entrance ends, scrolling reuses the form's layout and draws as a fresh form would.
#[test]
fn scrolling_a_settled_animated_form_reuses_its_layout() {
    fn controls(control: &json_ui::ResolvedControl) -> usize {
        1 + control.children.iter().map(controls).sum::<usize>()
    }
    let catalog = long_form_with(
        json!({"offset":"@fixture.enter"}),
        json!({"enter":{"anim_type":"offset","from":[0,10],"to":[0,0],"duration":1}}),
    );
    let paint_at = |form: &mut FormEngine, now, offset| {
        paint(form, now, |engine, frame| {
            engine.render(&model(), &scrolled(offset), frame)
        })
    };
    let mut form = engine(catalog.clone());
    paint_at(&mut form, 0.0, 0.0);
    paint_at(&mut form, 2.0, 0.0);
    for (step, offset) in [35.0, 300.0, 0.0].into_iter().enumerate() {
        let reused = paint_at(&mut form, 2.0, offset);
        let mut cold = engine(catalog.clone());
        paint_at(&mut cold, 0.0, offset);
        assert_same_frame(&reused, &paint_at(&mut cold, 2.0, offset));
        let Some(FormTree::Geometry(animated)) = &form.cache.as_ref().unwrap().tree else {
            panic!("the form animates its layout");
        };
        let all = controls(&animated.layout.current().bound);
        assert!(animated.layout.placed() + TABS <= all, "offset {offset}");
        assert_eq!(form.passes, [1, step + 2]);
    }
}
