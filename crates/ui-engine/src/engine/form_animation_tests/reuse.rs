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
