//! Tooltip triggers choosing between the popup above them and the one below.

use std::sync::Arc;

use json_ui::{
    BindState, BoundTree, DataSource, Draw, EmptyLibrary, InputMode, PointerInput, ResolvedControl,
    Scalar, TooltipPopup, ViewState, bind_incremental, bind_stateful, emit, layout_with,
};
use serde_json::{Value, json};

use crate::interaction::harness::*;

const AREA_TOP: f64 = 40.0;
const POPUP_HEIGHT: f64 = 20.0;
const AWAY: [f64; 2] = [150.0, 150.0];

fn trigger(name: &str, extra: Value) -> ResolvedControl {
    let mut props = json!({
        "size": [10, 10],
        "tooltip_top_content_control": "above",
        "tooltip_bottom_content_control": "below",
        "tooltip_area": "area"
    });
    if let (Value::Object(props), Value::Object(extra)) = (&mut props, extra) {
        props.extend(extra);
    }
    ctrl(name, "tooltip_trigger", props, vec![])
}

/// A hidden popup sized by the text panel it holds.
fn popup(name: &str, from: &str, to: &str, offset: f64) -> ResolvedControl {
    let text = json!({ "text": name, "size": [40, POPUP_HEIGHT] });
    ctrl(
        name,
        "panel",
        json!({
            "size": [40, "100%cm"], "visible": false,
            "anchor_from": from, "anchor_to": to, "offset": [0, offset]
        }),
        vec![ctrl(&format!("{name}_text"), "label", text, vec![])],
    )
}

/// `triggers` at height `y` with their popups, beside an area starting at [`AREA_TOP`].
fn screen_at(y: f64, triggers: Vec<ResolvedControl>) -> Screen {
    let area = ctrl(
        "area",
        "panel",
        json!({ "size": [200, 160], "offset": [0, AREA_TOP] }),
        vec![],
    );
    let mut children = triggers;
    children.push(popup("above", "top_left", "bottom_left", 0.0));
    children.push(popup("below", "bottom_left", "top_left", 20.0));
    let option = ctrl(
        "option",
        "panel",
        json!({ "size": [100, 0], "offset": [0, y] }),
        children,
    );
    Screen::new(page(vec![area, option]))
}

/// The popup texts drawn.
fn texts(screen: &Screen) -> Vec<String> {
    texts_of(&screen.bound(), &screen.view)
}

fn texts_of(bound: &ResolvedControl, view: &ViewState) -> Vec<String> {
    let (laid, _) = layout_with(bound, [200.0, 200.0], &env(), view);
    emit(&laid, &env())
        .into_iter()
        .filter_map(|node| match node.draw {
            Draw::Text { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

// A popup authored hidden draws with its contents while its trigger is hovered.
#[test]
fn hover_shows_the_top_popup_and_leaving_hides_it() {
    let y = 100.0;
    let mut screen = screen_at(y, vec![trigger("t", json!({}))]);
    assert!(texts(&screen).is_empty());
    screen.hover([5.0, y + 5.0]);
    assert_eq!(texts(&screen), ["above"]);
    screen.hover([6.0, y + 6.0]);
    assert_eq!(texts(&screen), ["above"]);
    screen.hover(AWAY);
    assert!(texts(&screen).is_empty());
}

// Bindings keep a trigger's bag between refreshes, which must not keep its popup.
#[test]
fn leaving_hides_the_popup_over_a_kept_bind_state() {
    let bindings = json!([{ "binding_name": "#option_text" }]);
    for incremental in [false, true] {
        let mut screen = screen_at(100.0, vec![trigger("t", json!({ "bindings": bindings }))]);
        let root = Arc::new(screen.root.clone());
        let mut state = BindState::new();
        let mut refresh = |view: &ViewState| {
            let mut data = DataSource::new();
            data.set_global("#option_text", Scalar::Text("option".into()));
            data.set_components(view.components.clone());
            let bound = if incremental {
                bind_incremental(&root, &Arc::new(data), &EmptyLibrary, &mut state)
            } else {
                bind_stateful(&root, &data, &EmptyLibrary, &mut state).0
            };
            texts_of(&bound, view)
        };
        assert!(refresh(&screen.view).is_empty());
        for _ in 0..2 {
            screen.hover([5.0, 105.0]);
            assert_eq!(refresh(&screen.view), ["above"], "{incremental}");
            screen.hover(AWAY);
            assert!(refresh(&screen.view).is_empty(), "{incremental}");
        }
    }
}

// A trigger shows a popup authored hidden, so bindings inside that wait for visibility must run.
#[test]
fn a_hidden_popup_binds_contents_scheduled_on_visibility() {
    for condition in ["visible", "always_when_visible", "visibility_changed"] {
        let mut screen = screen_at(100.0, vec![trigger("t", json!({}))]);
        let text = &mut screen.root.children[1].children[1].children[0];
        text.properties.insert("text".into(), json!("#tip"));
        text.properties.insert(
            "bindings".into(),
            json!([{ "binding_name": "#tip", "binding_condition": condition }]),
        );
        let root = Arc::new(screen.root.clone());
        let mut state = BindState::new();
        for (point, shown) in [(AWAY, None), ([5.0, 105.0], Some("tip")), (AWAY, None)] {
            screen.hover(point);
            for _ in 0..2 {
                let mut data = DataSource::new();
                data.set_global("#tip", Scalar::Text("tip".into()));
                data.set_components(screen.view.components.clone());
                let bound = bind_incremental(&root, &Arc::new(data), &EmptyLibrary, &mut state);
                let drawn = texts_of(&bound, &screen.view);
                assert_eq!(drawn.first().map(String::as_str), shown, "{condition}");
                assert!(!state.has_pending_visibility(), "{condition}");
            }
        }
    }
}

// The top popup may touch the area's top edge; only crossing it flips to the bottom one.
#[test]
fn crossing_the_area_top_flips_to_the_bottom_popup() {
    let touching = AREA_TOP + POPUP_HEIGHT;
    for (y, shown) in [
        (touching, "above"),
        (touching - 0.5, "below"),
        (0.0, "below"),
    ] {
        let mut screen = screen_at(y, vec![trigger("t", json!({}))]);
        screen.hover([5.0, y + 5.0]);
        assert_eq!(texts(&screen), [shown], "{y}");
        screen.hover(AWAY);
        assert!(texts(&screen).is_empty());
    }
}

// Popups start hidden even when authored visible.
#[test]
fn an_untouched_trigger_hides_visible_popups() {
    let mut screen = screen_at(100.0, vec![trigger("t", json!({}))]);
    for popup in &mut screen.root.children[1].children[1..] {
        popup.properties.insert("visible".into(), json!(true));
    }
    assert!(texts(&screen).is_empty());
}

// Moving between triggers that share popups keeps one shown until both are left.
#[test]
fn triggers_share_their_popups() {
    let y = 100.0;
    let mut screen = screen_at(
        y,
        vec![
            trigger("a", json!({})),
            trigger("b", json!({ "offset": [20, 0] })),
        ],
    );
    for x in [5.0, 25.0, 5.0] {
        screen.hover([x, y + 5.0]);
        assert_eq!(texts(&screen), ["above"], "{x}");
    }
    screen.hover(AWAY);
    assert!(texts(&screen).is_empty());
}

// The client compares against a named area, and shows neither popup without one.
#[test]
fn a_trigger_without_its_area_shows_nothing() {
    for area in ["", "missing"] {
        let mut screen = screen_at(100.0, vec![trigger("t", json!({ "tooltip_area": area }))]);
        screen.hover([5.0, 105.0]);
        assert!(texts(&screen).is_empty(), "{area:?}");
    }
}

// A pointer that changes no control says so, so its caller can keep the drawn screen.
#[test]
fn a_pointer_reports_only_the_moves_that_change_a_control() {
    let mut screen = screen_at(100.0, vec![trigger("t", json!({}))]);
    assert!(screen.hover([5.0, 105.0]).pointer_changed, "reaching it");
    assert!(!screen.hover([5.0, 105.0]).pointer_changed, "resting on it");
    assert!(
        !screen.hover([6.0, 105.0]).pointer_changed,
        "moving over it"
    );
    assert!(screen.hover(AWAY).pointer_changed, "leaving it");
    assert!(!screen.hover(AWAY).pointer_changed, "staying away");
}

// A trigger's own `enabled: false` turns its tooltip off.
#[test]
fn a_disabled_trigger_shows_nothing() {
    let mut screen = screen_at(100.0, vec![trigger("t", json!({ "enabled": false }))]);
    screen.hover([5.0, 105.0]);
    assert!(texts(&screen).is_empty());
}

// A disabled option still explains itself through an enabled trigger.
#[test]
fn a_trigger_under_a_disabled_parent_still_shows_its_popup() {
    let mut screen = screen_at(100.0, vec![trigger("t", json!({}))]);
    let option = &mut screen.root.children[1];
    option.properties.insert("enabled".into(), json!(false));
    screen.hover([5.0, 105.0]);
    assert_eq!(texts(&screen), ["above"]);
}

// Focus shows the popup when no pointer hovers, and a pointer elsewhere hides it again.
#[test]
fn focus_shows_the_popup() {
    let mut screen = screen_at(100.0, vec![trigger("t", json!({ "focus_enabled": true }))]);
    screen.view.focused = Some("/root/option/t".into());
    let regions = screen.regions();
    let input = PointerInput {
        point: None,
        held: false,
        mode: InputMode::Mouse,
        now: 0.0,
    };
    screen.dispatcher.pointer(&regions, &mut screen.view, input);
    assert_eq!(texts(&screen), ["above"]);
    screen.hover(AWAY);
    assert!(texts(&screen).is_empty());
}

// A layout that splices the last one's output still places the popups.
#[test]
fn a_reused_layout_keeps_the_popup_choice() {
    for (y, popup) in [(100.0, TooltipPopup::Top), (0.0, TooltipPopup::Bottom)] {
        let screen = screen_at(y, vec![trigger("t", json!({}))]);
        let mut tree = BoundTree::new(screen.bound());
        for _ in 0..3 {
            let laid = tree.lay_out_gated([200.0, 200.0], &env(), &ViewState::default());
            let placed: Vec<_> = laid
                .render()
                .hits
                .iter()
                .filter_map(|hit| hit.widget.tooltip.as_ref())
                .map(|tooltip| tooltip.popup)
                .collect();
            assert_eq!(placed, [Some(popup)]);
            tree = laid.into_bound();
        }
    }
}
