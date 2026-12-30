//! Size animations of a retained screen drive its layout across data updates.

use json_ui::Animator;
use serde_json::{Value, json};

use super::*;

/// A screen stacking a wrapped, growing box over a label, whose box text and visibility are bound.
struct Fixture {
    catalog: Arc<Catalog>,
    screen: CachedScreen,
    animator: Animator,
    text: &'static str,
    shown: bool,
    view: ViewState,
}

/// Whether the screen gates its visual states at paint, as container screens do.
const GATED: [bool; 2] = [false, true];

impl Fixture {
    /// The box, 10 px square as authored, animates as `grow` says. With `fitting`, a scroll view
    /// whose content fits hides its bar beside it, so no layout can reuse the last one's.
    fn new(grow: Value, fitting: bool, gated: bool) -> Self {
        let view = || {
            json!({"view":{"type":"scroll_view","size":[40,40],
            "scroll_view_port":"port","scroll_content":"content","scrollbar_track":"track",
            "scrollbar_box":"thumb","scroll_box_and_track_panel":"bars","controls":[
                {"port":{"type":"panel","size":[30,40],"controls":[
                    {"content":{"type":"label","text":"fits","size":[10,8]}}]}},
                {"bars":{"type":"panel","size":[4,40],"controls":[
                    {"track":{"type":"scroll_track","size":[4,40],"controls":[
                        {"thumb":{"type":"scrollbar_box","size":[4,10],"draggable":"vertical"}}
                    ]}}]}}
            ]}})
        };
        Self::beside(grow, fitting.then(view), gated)
    }

    /// The box animating as `grow` says, with `beside` as another child of the root.
    fn beside(mut grow: Value, beside: Option<Value>, gated: bool) -> Self {
        grow["anim_type"] = json!("size");
        let bound = |name: &str, target: &str| json!([{"binding_name":name,"binding_name_override":target}]);
        let boxed = json!({"type":"panel","size":[10,10],"anims":["@fixture.grow"],"controls":[
            {"text":{"type":"label","text":"#label","size":[10,8],"bindings":bound("#text", "#label")}}
        ]});
        let mut controls = vec![json!({"stack":{"type":"stack_panel","size":[100,"100%c"],
        "anchor_from":"top_left","anchor_to":"top_left","controls":[
            {"wrapper":{"type":"panel","size":[100,"100%c"],"bindings":bound("#shown", "#visible"),
                "controls":[{"boxed":boxed}]}},
            {"after":{"type":"label","text":"after","size":[10,8]}}
        ]}})];
        controls.extend(beside);
        let mut catalog = Catalog::default();
        catalog.overlay_text(
            "ui/fixture.json",
            &json!({"namespace":"fixture","grow":grow,
                "delay":{"anim_type":"wait","duration":1,"next":"@fixture.widen"},
                "widen":{"anim_type":"size","from":[10,10],"to":[10,30],"duration":1},
                "root":{"type":"panel","size":[100,100],"controls":controls}})
            .to_string(),
        );
        let mut screen = CachedScreen::default();
        if gated {
            screen.gate_interaction();
        }
        Self {
            catalog: Arc::new(catalog),
            screen,
            animator: Animator::new(),
            text: "first",
            shown: true,
            view: ViewState::default(),
        }
    }

    /// Renders one frame at `now`, returning its draws and where the label under the box sits.
    fn frame(&mut self, now: f64) -> (Arc<[json_ui::DrawNode]>, f64) {
        let measure = DisplayMeasure {
            metrics: TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), None),
            px: 2.0,
        };
        let env = LayoutEnv {
            text: &measure,
            textures: &measure,
        };
        let mut data = DataSource::new();
        data.set_global("#text", Scalar::Text(self.text.into()));
        data.set_global("#shown", Scalar::Bool(self.shown));
        let at = ([100.0; 2], 2.0, [0; 3]);
        self.screen
            .render_with(
                "fixture.root",
                &self.catalog,
                &Context::default(),
                data,
                at,
                &env,
                &self.view,
            )
            .unwrap();
        let render = self
            .screen
            .animate(&env, &mut self.animator, now, None)
            .unwrap();
        self.animator.end_frame();
        let after = render.nodes.iter().find(|node| node.name == "after");
        (Arc::clone(&render.nodes), after.unwrap().dest.y)
    }
}

/// Endpoints reading the control's own size compound every tick unless they stay frozen at the
/// authored one, and a data update must neither restart the timeline nor move them.
#[test]
fn own_size_endpoints_and_the_timeline_survive_ticks_and_data_updates() {
    for (fitting, gated) in [(false, false), (true, false), (false, true), (true, true)] {
        let grow = json!({"from":["100%x","100%y"],"to":["100%x","300%y"],"duration":1});
        let mut fixture = Fixture::new(grow, fitting, gated);
        for (now, text, y) in [
            (0.0, "first", 10.0),
            (0.25, "first", 15.0),
            (0.5, "second", 20.0),
            (0.625, "third", 22.5),
            (0.75, "third", 25.0),
            (1.0, "third", 30.0),
            (2.0, "fourth", 30.0),
        ] {
            fixture.text = text;
            let passes = fixture.screen.passes;
            let (nodes, after) = fixture.frame(now);
            assert_eq!(after, y, "at {now}, fitting {fitting}, gated {gated}");
            assert!(
                fixture.screen.passes - passes <= 2,
                "at {now}: {} passes",
                fixture.screen.passes - passes
            );
            assert!(
                nodes.iter().any(
                    |node| matches!(&node.draw, Draw::Text { text: drawn, .. } if drawn == text)
                ),
                "{text} at {now}"
            );
        }
        let (settled, passes) = (fixture.frame(3.0).0, fixture.screen.passes);
        assert!(Arc::ptr_eq(&settled, &fixture.frame(4.0).0));
        assert_eq!(fixture.screen.passes, passes);
    }
}

#[test]
fn a_waiting_size_animation_costs_no_layout_until_its_event_plays_it() {
    for gated in GATED {
        let grow = json!({"from":[10,10],"to":[10,30],"duration":1,"play_event":"fixture.play"});
        let mut fixture = Fixture::new(grow, false, gated);
        let (waiting, y) = fixture.frame(0.0);
        assert_eq!((y, fixture.screen.passes), (10.0, 1));
        assert!(Arc::ptr_eq(&waiting, &fixture.frame(5.0).0));
        assert_eq!(fixture.screen.passes, 1);
        fixture.animator.fire("fixture.play");
        assert_eq!(fixture.frame(5.5).1, 20.0);
        assert_eq!(fixture.frame(6.0).1, 30.0);
        assert_eq!(fixture.screen.passes, 3);
    }
}

#[test]
fn a_hidden_size_animation_starts_over_when_its_parent_shows_again() {
    for gated in GATED {
        let grow = json!({"from":[10,10],"to":[10,30],"duration":1});
        let mut fixture = Fixture::new(grow, false, gated);
        assert_eq!(fixture.frame(0.0).1, 10.0);
        assert_eq!(fixture.frame(0.5).1, 20.0);
        fixture.shown = false;
        fixture.frame(0.75);
        fixture.frame(1.0);
        fixture.shown = true;
        assert_eq!(fixture.frame(2.0).1, 10.0);
        assert_eq!(fixture.frame(2.5).1, 20.0);
    }
}

/// A data update returning one running animation to its authored size must keep another's, whose
/// untouched control the next layout splices rather than places.
#[test]
fn a_data_update_to_one_animation_keeps_another_waiting_to_start() {
    for gated in GATED {
        let grow = json!({"from":[10,10],"to":[10,30],"duration":2});
        let delayed = json!({"delayed":{"type":"stack_panel","size":[40,"100%c"],
        "anchor_from":"top_right","anchor_to":"top_right","controls":[
            {"spacer":{"type":"panel","size":[10,10],"anims":["@fixture.delay"]}},
            {"later":{"type":"label","text":"later","size":[10,8]}}
        ]}});
        let mut fixture = Fixture::beside(grow, Some(delayed), gated);
        for (now, text, after, later) in [
            (0.0, "first", 10.0, 10.0),
            (0.25, "first", 12.5, 10.0),
            (0.5, "second", 15.0, 10.0),
            (1.0, "second", 20.0, 10.0),
            (1.5, "second", 25.0, 20.0),
            (2.0, "second", 30.0, 30.0),
        ] {
            fixture.text = text;
            let (nodes, y) = fixture.frame(now);
            let sibling = nodes.iter().find(|node| node.name == "later").unwrap();
            assert_eq!((y, sibling.dest.y), (after, later), "at {now}");
        }
    }
}

/// A gated layout outlives hover, press and focus, so it cannot follow what only some of them show.
#[test]
fn what_a_gated_button_state_shows_costs_no_layout() {
    let grow = json!({"from":[10,10],"to":[10,30],"duration":1,"play_event":"fixture.play"});
    let button = json!({"button":{"type":"button","size":[40,40],"default_control":"idle","controls":[
        {"idle":{"type":"panel","size":[10,10],"anims":["@fixture.widen"],"controls":[
            {"face":{"type":"label","text":"face","size":[10,8]}}]}}
    ]}});
    let mut fixture = Fixture::beside(grow, Some(button), true);
    fixture.frame(0.0);
    fixture.frame(0.5);
    assert_eq!(fixture.screen.passes, 1);
}

/// A gated layout leaves out content scrolled out of view, whose animation must not keep the screen
/// laying out.
#[test]
fn a_size_animation_scrolled_out_of_view_stops_and_starts_over() {
    let grow = json!({"from":[10,10],"to":[10,30],"duration":1,"play_event":"fixture.play"});
    let list = json!({"view":{"type":"scroll_view","size":[40,40],"anchor_from":"top_right",
        "anchor_to":"top_right","scroll_view_port":"port","scroll_content":"content",
        "scrollbar_track":"track","scrollbar_box":"thumb","controls":[
        {"port":{"type":"panel","size":[40,40],"clips_children":true,"controls":[
            {"content":{"type":"stack_panel","anchor_from":"top_left","anchor_to":"top_left","size":[40,"100%c"],"controls":[
                {"row":{"type":"panel","size":[10,10],"clips_children":true,
                    "anims":["@fixture.widen"]}},
                {"below":{"type":"label","text":"below","size":[10,8]}},
                {"rest":{"type":"panel","size":[10,200]}}
            ]}}]}},
        {"track":{"type":"scroll_track","size":[4,40],"controls":[
            {"thumb":{"type":"scrollbar_box","size":[4,10],"draggable":"vertical"}}]}}
    ]}});
    let mut fixture = Fixture::beside(grow, Some(list), true);
    let below = |nodes: &[json_ui::DrawNode]| {
        let label = nodes.iter().find(|node| node.name == "below");
        label.map(|node| node.dest.y)
    };
    assert_eq!(below(&fixture.frame(0.0).0), Some(10.0));
    assert_eq!(below(&fixture.frame(0.5).0), Some(20.0));
    let view = "/root/view".to_owned();
    fixture.view.scroll.insert(view.clone(), 100.0);
    assert_eq!(below(&fixture.frame(0.6).0), None);
    let passes = fixture.screen.passes;
    fixture.frame(0.8);
    assert_eq!(fixture.screen.passes, passes, "nothing in view moves");
    fixture.view.scroll.insert(view, 0.0);
    assert_eq!(below(&fixture.frame(2.0).0), Some(10.0));
    assert_eq!(below(&fixture.frame(2.5).0), Some(20.0));
}
