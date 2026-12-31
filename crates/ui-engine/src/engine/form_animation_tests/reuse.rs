//! A form reuses its paint until something it draws from changes.

use super::static_scroll::{assert_same_frame, long_form, scrolled};
use super::*;

/// Two buttons, red at rest, green while hovered and blue while pressed.
fn buttons() -> Catalog {
    let fill = |color: [i32; 3]| json!({"type":"image","color":color});
    let button = json!({
        "type":"button","size":[40,10],
        "default_control":"idle","hover_control":"over","pressed_control":"down",
        "controls":[{"idle":fill([1,0,0])},{"over":fill([0,1,0])},{"down":fill([0,0,1])}]
    });
    catalog(
        json!({"type":"stack_panel","size":[40,20],"controls":[{"first":button},{"second":button}]}),
        json!({}),
    )
}

/// Draws the form at `now`, reusing its last paint when it can.
fn draw(form: &mut FormEngine, view: &ViewState, now: f64) -> (EngineFrame, Vec<UiNode>) {
    paint(form, now, |form, frame| {
        form.render_retained(true, &model(), view, frame)
    })
}

#[test]
fn an_idle_form_paints_once_and_every_control_state_paints_again() {
    let mut form = engine(buttons());
    let idle = ViewState::default();
    let (frame, nodes) = draw(&mut form, &idle, 0.0);
    assert_eq!(frame.hits.len(), 2);
    for now in [1.0, 2.0, 30.0] {
        let (reused, reused_nodes) = draw(&mut form, &idle, now);
        assert_eq!(reused.hits, frame.hits);
        assert_eq!(reused_nodes, nodes);
    }
    assert_eq!(form.form_paints(), 1);
    assert_eq!(form.form_holds_until(), Some(f64::INFINITY));
    assert!(form.repeat_form(31.0));

    let key = Some(frame.hits[1].key.clone());
    let hovered = ViewState {
        hovered: key.clone(),
        ..ViewState::default()
    };
    assert_ne!(draw(&mut form, &hovered, 32.0).1, nodes, "hover restyles");
    let pressed = ViewState {
        pressed: key.clone(),
        ..hovered.clone()
    };
    let focused = ViewState {
        focused: key,
        ..ViewState::default()
    };
    for (paints, view) in (3..).zip([&pressed, &focused, &idle]) {
        let drawn = draw(&mut form, view, 33.0).1;
        assert_eq!(form.form_paints(), paints);
        assert_eq!(drawn, draw(&mut engine(buttons()), view, 0.0).1);
        assert_eq!(draw(&mut form, view, 34.0).1, drawn);
        assert_eq!(form.form_paints(), paints, "an unchanged state is reused");
    }
}

#[test]
fn scrolling_paints_again_as_a_fresh_form_would() {
    let mut form = engine(long_form());
    draw(&mut form, &scrolled(0.0), 0.0);
    for (paints, offset) in (2..).zip([35.0, 300.0, 0.0]) {
        let moved = draw(&mut form, &scrolled(offset), 1.0);
        assert_eq!(form.form_paints(), paints, "offset {offset}");
        assert_same_frame(
            &moved,
            &draw(&mut engine(long_form()), &scrolled(offset), 0.0),
        );
        draw(&mut form, &scrolled(offset), 2.0);
        assert_eq!(form.form_paints(), paints, "a resting scroll is reused");
    }
}

/// Text the binding resolves to is part of the model, so an edit rebinds and paints.
#[test]
fn a_changed_model_paints_again() {
    let mut form = engine(buttons());
    let view = ViewState::default();
    draw(&mut form, &view, 0.0);
    let renamed = FormModel::Action(json_ui::ActionForm {
        title: "Renamed".to_owned(),
        ..Default::default()
    });
    paint(&mut form, 1.0, |form, frame| {
        form.render_retained(true, &renamed, &view, frame)
    });
    assert_eq!(form.form_paints(), 2);
}

/// A caller whose renderers draw something else must not get the last paint.
#[test]
fn a_caller_that_forbids_reuse_paints_every_time() {
    let mut form = engine(buttons());
    for (paints, now) in (1..).zip([0.0, 1.0]) {
        paint(&mut form, now, |form, frame| {
            form.render(&model(), &ViewState::default(), frame)
        });
        assert_eq!(form.form_paints(), paints);
    }
}

#[test]
fn a_form_is_reused_through_a_wait_and_painted_through_its_fade() {
    let mut form = engine(catalog(
        json!({"type":"panel","size":[100,50],"propagate_alpha":true,"anims":["@fixture.stay"],
            "controls":[{"fill":{"type":"image","size":[10,10],"color":[1,0,0]}}]}),
        json!({
            "stay":{"anim_type":"wait","duration":2,"next":"@fixture.fade"},
            "fade":{"anim_type":"alpha","from":1,"to":0,"duration":1}
        }),
    ));
    let view = ViewState::default();
    let shown = draw(&mut form, &view, 0.0).1;
    assert!(!shown.is_empty());
    for now in [0.5, 1.0] {
        assert!(form.repeat_form(now));
        form.animator().end_frame();
        assert_eq!(draw(&mut form, &view, now + 0.25).1, shown);
    }
    assert_eq!(form.form_paints(), 1);
    let until = form.form_holds_until().expect("a waiting form holds");
    assert!((until - 2.0).abs() < 1e-3, "holds until {until}");
    assert!(!form.repeat_form(2.0), "the wait's end must paint");
    let mut last = Vec::new();
    for (paints, now) in (2..).zip([2.0, 2.25, 2.5, 2.75, 3.0]) {
        let drawn = draw(&mut form, &view, now).1;
        assert_eq!(form.form_paints(), paints, "at {now}");
        assert_ne!(drawn, last, "the fade froze at {now}");
        last = drawn;
    }
    assert_eq!(form.form_holds_until(), Some(f64::INFINITY));
    assert_eq!(draw(&mut form, &view, 9.0).1, last);
    assert_eq!(form.form_paints(), 6);
}

/// Repeats the last paint for two frames that are not built.
fn repeat_twice(form: &FormEngine) {
    for now in [2.0, 3.0] {
        assert!(form.repeat_form(now), "a settled form repeats at {now}");
        form.animator().end_frame();
    }
}

/// The view with `frame`'s first input target hovered.
fn hovering(frame: &EngineFrame) -> ViewState {
    ViewState {
        hovered: Some(frame.hits[0].key.clone()),
        ..ViewState::default()
    }
}

/// No paint samples a panel that draws nothing, so only its layout says the form still moves.
#[test]
fn a_form_paints_while_an_empty_panel_moves_and_a_hover_does_not_replay_it() {
    for (property, animation) in [
        (
            "offset",
            json!({"anim_type":"offset","from":[0,40],"to":[0,10],"duration":1}),
        ),
        (
            "size",
            json!({"anim_type":"size","from":[40,10],"to":[40,30],"duration":1}),
        ),
    ] {
        let fill = |color: [i32; 3]| json!({"type":"image","color":color});
        let mut page = json!({
            "type":"panel","size":[40,20],"anchor_from":"top_left","anchor_to":"top_left",
            "controls":[{"press":{
                "type":"button","default_control":"idle","hover_control":"over",
                "controls":[{"idle":fill([1,0,0])},{"over":fill([0,1,0])}]
            }}]
        });
        page[property] = json!("@fixture.enter");
        let mut form = engine(catalog(
            json!({"type":"panel","size":[200,100],"controls":[{"page":page}]}),
            json!({"enter":animation}),
        ));
        let idle = ViewState::default();
        let mut last = Vec::new();
        for (paints, now) in (1..).zip([0.0, 0.25, 0.5, 0.75]) {
            let nodes = draw(&mut form, &idle, now).1;
            assert_ne!(nodes, last, "the {property} froze at {now}");
            assert_eq!(form.form_paints(), paints);
            assert_eq!(form.form_holds_until(), None, "{property} at {now}");
            assert!(!form.repeat_form(now), "{property} at {now}");
            last = nodes;
        }
        let (settled, nodes) = draw(&mut form, &idle, 1.0);
        assert_ne!(nodes, last, "the {property} reaches its end");
        assert_eq!(form.form_holds_until(), Some(f64::INFINITY));
        repeat_twice(&form);
        assert_eq!(form.form_paints(), 5);

        let (hovered, hovered_nodes) = draw(&mut form, &hovering(&settled), 4.0);
        assert_ne!(hovered_nodes, nodes, "hover restyles");
        assert_eq!(
            hovered.hits[0].rect, settled.hits[0].rect,
            "hover replayed the {property}"
        );
        assert_eq!(form.form_holds_until(), Some(f64::INFINITY));
        assert_eq!(draw(&mut form, &idle, 5.0).1, nodes);
        assert_eq!(form.form_paints(), 7);
    }
}

/// A panel whose content shows only on hover is removed without any paint meeting it.
#[test]
fn a_removed_form_panel_stays_removed_through_repeats_and_a_hover() {
    let shows = |nodes: &[UiNode]| {
        nodes.iter().any(|node| {
            matches!(
                node.visual(),
                UiVisual::Solid {
                    color: [0, 0, 255, 255],
                    ..
                }
            )
        })
    };
    for hover_only in [false, true] {
        let mut root = json!({"type":"button","size":[200,100],"controls":[
            {"notice":{"type":"panel","size":[40,20],"offset":"@fixture.leave","controls":[
                {"content":{"type":"image","color":[0,0,1]}}
            ]}}
        ]});
        if hover_only {
            root["hover_control"] = json!("content");
        }
        let mut form = engine(catalog(
            root,
            json!({"leave":{"anim_type":"offset","from":[0,0],"to":[20,0],"duration":1,
                "destroy_at_end":"notice"}}),
        ));
        let idle = ViewState::default();
        let hovered = hovering(&draw(&mut form, &idle, 0.0).0);
        for (view, now, shown) in [(&hovered, 0.25, true), (&idle, 0.5, !hover_only)] {
            assert_eq!(shows(&draw(&mut form, view, now).1), shown, "at {now}");
            assert_eq!(form.form_holds_until(), None, "still leaving at {now}");
        }
        assert!(!shows(&draw(&mut form, &idle, 1.0).1), "removed at its end");
        assert_eq!(form.form_holds_until(), Some(f64::INFINITY));
        repeat_twice(&form);
        for (view, now) in [(&hovered, 4.0), (&idle, 5.0)] {
            let nodes = draw(&mut form, view, now).1;
            assert!(!shows(&nodes), "revived at {now}, hover only {hover_only}");
            assert_eq!(form.form_holds_until(), Some(f64::INFINITY));
        }
        assert_eq!(form.animator().take_events().len(), 1, "removed once");
    }
}

/// Slider changes and keystrokes rebind their rows while a static branch stays placed.
#[test]
fn custom_edits_match_fresh_forms_and_leave_unrelated_controls_alone() {
    use crate::engine::server_form::FormTree;
    use json_ui::{CustomElement, CustomForm, FormRender};

    fn laid(form: &FormEngine) -> &FormRender {
        let Some(FormTree::Static(laid)) = &form.cache.as_ref().unwrap().tree else {
            panic!("expected a static form");
        };
        laid.render()
    }

    let custom = |fraction, text: &str| {
        FormModel::Custom(CustomForm {
            elements: vec![
                CustomElement::Slider {
                    text: format!("Value {fraction}"),
                    enabled: true,
                    fraction,
                    timeout: 0.0,
                    tooltip: String::new(),
                },
                CustomElement::Input {
                    text: "Name".into(),
                    enabled: true,
                    value: text.into(),
                    placeholder: String::new(),
                    tooltip: String::new(),
                },
            ],
            ..CustomForm::default()
        })
    };
    let (namespace, root) = json_ui::form_template(&custom(0.0, ""))
        .split_once('.')
        .unwrap();
    let label = |index, binding| {
        json!({
            "type":"label", "size":[100,10], "collection_index":index, "text":"#text",
            "bindings":[{"binding_type":"collection", "binding_collection_name":"custom_form",
                "binding_name":binding, "binding_name_override":"#text"}]
        })
    };
    let mut controls = vec![
        json!({"value": label(0, "#custom_slider_text")}),
        json!({"name": label(1, "#custom_input_text")}),
    ];
    controls.extend((0..32).map(|i| json!({format!("fixed{i}"):{"type":"button","size":[8,8]}})));
    let mut catalog = Catalog::default();
    catalog.overlay_text("ui/custom.json", &json!({
        "namespace":namespace,
        (root):{"type":"panel","size":[200,100],"collection_name":"custom_form","controls":controls}
    }).to_string());
    let mut form = engine(catalog.clone());
    let mut view = ViewState::default();
    for (step, (fraction, text)) in [(0.0, "A"), (0.5, "A"), (0.5, "Ab"), (0.5, "Abc")]
        .into_iter()
        .enumerate()
    {
        let model = custom(fraction, text);
        view.components
            .set_slider_value(&format!("/{root}/value[0]"), fraction);
        let mut cold = engine(catalog.clone());
        let draw = |form: &mut FormEngine| {
            paint(form, 0.0, |form, frame| {
                form.render_retained(true, &model, &view, frame)
            })
        };
        let actual = draw(&mut form);
        let fresh = draw(&mut cold);
        assert_same_frame(&actual, &fresh);
        let (live, expected) = (laid(&form), laid(&cold));
        assert_eq!(live.bound, expected.bound);
        assert_eq!(live.nodes, expected.nodes);
        for value in [text.to_owned(), format!("Value {fraction}")] {
            assert!(live.nodes.iter().any(|node| matches!(&node.draw,
                json_ui::Draw::Text { text, .. } if text == &value)));
        }
        if step > 0 {
            let cache = form.cache.as_ref().unwrap();
            let Some(FormTree::Static(rendered)) = &cache.tree else {
                unreachable!()
            };
            assert!((1..=3).contains(&cache.binding.rebuilt()));
            assert!((1..=3).contains(&rendered.placed()));
        }
        draw(&mut form);
        assert_eq!(form.passes, [step + 1; 2]);
    }
}

/// Preparing an action menu publishes no provisional hits. The live view is applied
/// after collection and must agree with a direct render at the same scroll offset.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn action_layout_is_collected_before_paint_and_rechecks_the_view() {
    let mut form = engine(long_form());
    let live = scrolled(35.0);
    let prepared = paint(&mut form, 0.0, |form, frame| {
        let start = ViewState::default();
        assert!(form.preparing_action_menu(&model(), &start, frame, || {
            super::super::layout_task::LayoutResources {
                font: fixture_font(),
                layouts: TextLayoutCache::new(16, 1024 * 1024),
                translate: Arc::new(|_| None),
            }
        }));
        assert!(form.cache.is_none());
        assert!(frame.nodes.is_empty());
        assert_eq!(form.passes, [0, 0]);
        assert!(form.preparing_action_menu(&model(), &start, frame, || panic!("duplicate job")));
        test_time::eventually("action layout", || form.poll_form_layout());
        assert_eq!(form.passes, [1, 1]);
        assert!(!form.preparing_action_menu(&model(), &live, frame, || panic!("already bound")));
        form.render(&model(), &live, frame)
    });
    let direct = draw(&mut engine(long_form()), &live, 0.0);
    assert_same_frame(&prepared, &direct);
    assert_eq!(prepared.1.len(), direct.1.len());
    for (left, right) in prepared.1.iter().zip(&direct.1) {
        assert_eq!(left.id(), right.id());
        assert_eq!(left.parent(), right.parent());
        assert_eq!(left.bounds(), right.bounds());
        match (left.visual(), right.visual()) {
            (
                ui::UiVisual::Text {
                    layout: l,
                    color: lc,
                    shadow: ls,
                },
                ui::UiVisual::Text {
                    layout: r,
                    color: rc,
                    shadow: rs,
                },
            ) => {
                assert_eq!(l.key(), r.key());
                assert_eq!(l.glyphs(), r.glyphs());
                assert_eq!(lc, rc);
                assert_eq!(ls, rs);
            }
            (l, r) => assert_eq!(l, r),
        }
    }
}

/// A pack replacement must retire its pending layout before accepting new hit regions.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn replacing_a_pack_cancels_its_pending_action_menu() {
    let mut form = engine(long_form());
    let view = ViewState::default();
    let (frame, _) = paint(&mut form, 0.0, |form, frame| {
        assert!(form.preparing_action_menu(&model(), &view, frame, || {
            super::super::layout_task::LayoutResources {
                font: fixture_font(),
                layouts: TextLayoutCache::new(16, 1024 * 1024),
                translate: Arc::new(|_| None),
            }
        }));
        form.install_pack_catalog(Arc::new(buttons()), None);
        assert!(!form.poll_form_layout());
        form.render(&model(), &view, frame)
    });
    assert_eq!(frame.hits.len(), 2);
    assert_eq!(form.passes, [1, 1]);
}

/// Cold pack templates share the worker path. First paint takes pre-shaped labels
/// while keeping focus geometry under the live view.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cold_pack_forms_prepare_labels_without_publishing_early_hits() {
    for model in [
        model(),
        FormModel::Custom(Default::default()),
        FormModel::Modal(Default::default()),
    ] {
        let (namespace, root) = json_ui::form_template(&model).split_once('.').unwrap();
        let mut catalog = Catalog::default();
        catalog.overlay_text("ui/pack_form.json", &json!({
            "namespace":namespace,
            (root):{"type":"panel","size":[120,80],"controls":[
                {"option":{"type":"button","size":[80,20],"controls":[
                    {"label":{"type":"label","size":[70,15],"text":"Select a kit","localize":false}}
                ]}}
            ]}
        }).to_string());
        let view = ViewState::default();
        let mut form = engine(catalog.clone());
        let prepared = paint(&mut form, 0., |form, frame| {
            assert!(form.preparing_server_form(&model, &view, frame, || {
                super::super::layout_task::LayoutResources {
                    font: fixture_font(),
                    layouts: TextLayoutCache::new(16, 1 << 20),
                    translate: Arc::new(|_| None),
                }
            }));
            assert!(frame.nodes.is_empty() && form.cache.is_none());
            test_time::eventually("pack form first layout", || form.poll_form_layout());
            assert_eq!(form.passes, [1, 1]);
            let result = form.render(&model, &view, frame)?;
            assert_eq!(form.passes, [1, 1]);
            assert_eq!(frame.layouts.built_layout_count(), 0);
            Ok(result)
        });
        let direct = paint(&mut engine(catalog), 0., |form, frame| {
            form.render(&model, &view, frame)
        });
        assert_same_frame(&prepared, &direct);
        assert_eq!(prepared.0.hits.len(), 1);
        let glyphs = |nodes: &[UiNode]| {
            nodes
                .iter()
                .find_map(|node| match node.visual() {
                    UiVisual::Text { layout, .. } => {
                        Some((layout.key().clone(), layout.glyphs().to_vec()))
                    }
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(glyphs(&prepared.1), glyphs(&direct.1));
    }
}
