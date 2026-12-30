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
                "slide":{"anim_type":"offset","from":["-100%",0],"to":[0,0],"duration":1},
                "open":{"anim_type":"size","from":[40,0],"to":[40,20],"duration":1},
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
fn what_a_gated_button_state_shows_animates_only_at_paint() {
    let grow = json!({"from":[10,10],"to":[10,30],"duration":1,"play_event":"fixture.play"});
    let button = json!({"button":{"type":"button","size":[40,40],"default_control":"idle","controls":[
        {"idle":{"type":"panel","size":[10,10],"anims":["@fixture.widen"],"controls":[
            {"face":{"type":"label","text":"face","size":[10,8]}}]}}
    ]}});
    let mut fixture = Fixture::beside(grow, Some(button), true);
    fixture.frame(0.0);
    let (nodes, _) = fixture.frame(0.5);
    assert_eq!(fixture.screen.passes, 1);
    let face = nodes.iter().find(|node| node.name == "face").unwrap();
    let mut painter = Animator::new();
    let painted = [0.0, 0.5].map(|now| face.animate(&mut painter, now, None, None).dest);
    assert!(painted[1].h > painted[0].h, "paint moves it: {painted:?}");
}

/// A locked button shows the same control in every state, so layout can follow what that animates.
#[test]
fn a_locked_button_grows_what_it_always_shows() {
    let still = json!({"from":[10,10],"to":[10,10],"play_event":"fixture.play"});
    let button = json!({"button":{"type":"button","size":[40,40],"enabled":false,
        "locked_control":"locked","controls":[
        {"locked":{"type":"panel","size":[10,10],"anims":["@fixture.widen"],"controls":[
            {"face":{"type":"label","text":"face","size":[10,"100%"]}}]}}
    ]}});
    for gated in GATED {
        let mut fixture = Fixture::beside(still.clone(), Some(button.clone()), gated);
        let heights = [0.0, 0.5, 1.0].map(|now| {
            let (nodes, _) = fixture.frame(now);
            let face = nodes.iter().find(|node| node.name == "face").unwrap();
            face.dest.h
        });
        assert_eq!(heights, [10.0, 20.0, 30.0], "gated {gated}");
    }
}

/// Unlocking a button makes the one control it showed depend on hover, which hands the animation
/// layout ran back to paint, even while hover hides that control.
#[test]
fn unlocking_a_gated_button_hands_its_animation_back_to_paint() {
    let still = json!({"from":[10,10],"to":[10,10],"play_event":"fixture.play"});
    let button = json!({"button":{"type":"button","size":[40,40],"default_control":"idle",
        "bindings":[{"binding_name":"#shown","binding_name_override":"#enabled"}],"controls":[
        {"idle":{"type":"panel","size":[10,10],"anims":["@fixture.widen"],"controls":[
            {"face":{"type":"label","text":"face","size":[10,"100%"]}}]}}
    ]}});
    for hovered in [None, Some("/root/button".to_owned())] {
        let mut fixture = Fixture::beside(still.clone(), Some(button.clone()), true);
        let face = |fixture: &mut Fixture, now: f64| {
            let (nodes, _) = fixture.frame(now);
            nodes.iter().find(|node| node.name == "face").cloned()
        };
        fixture.shown = false;
        for (now, height) in [(0.0, 10.0), (0.5, 20.0)] {
            assert_eq!(face(&mut fixture, now).unwrap().dest.h, height, "at {now}");
        }
        fixture.shown = true;
        fixture.view.hovered = hovered.clone();
        let unlocked = face(&mut fixture, 0.6).unwrap();
        assert_eq!(unlocked.dest.h, 10.0, "hovered {hovered:?}");
        let mut painter = Animator::new();
        let painted = [0.0, 0.5].map(|now| unlocked.animate(&mut painter, now, None, None).dest.h);
        assert!(painted[1] > painted[0], "hovered {hovered:?}: {painted:?}");
        let passes = fixture.screen.passes;
        face(&mut fixture, 0.7);
        assert_eq!(fixture.screen.passes, passes, "paint needs no layout");
        // Locked again, it always shows and layout takes it over.
        fixture.shown = false;
        let start = face(&mut fixture, 1.0).unwrap().dest.h;
        let grown = face(&mut fixture, 1.5).unwrap().dest.h;
        assert_eq!((start, grown), (10.0, 20.0), "hovered {hovered:?}");
    }
}

/// Paint moves an anchored control, so it stays out of the layout until it is scrolled into view.
#[test]
fn an_anchored_slide_out_of_view_waits_for_the_scroll() {
    let row = json!({"type":"label","text":"row","size":[30,10],"use_anchored_offset":true,
        "property_bag":{"#anchored_offset_value_y":0.75}});
    let content = listing(
        "panel",
        json!(200),
        json!([{"row":animated(row, &["slide"], false)}]),
    );
    let mut fixture = scrolling(content, true);
    let drawn = |fixture: &mut Fixture, now: f64| {
        let (nodes, _) = fixture.frame(now);
        nodes.iter().any(|node| node.key.ends_with("/row"))
    };
    assert!(!drawn(&mut fixture, 0.0));
    fixture.view.scroll.insert("/root/view".into(), 150.0);
    assert!(drawn(&mut fixture, 0.5));
}

/// A scroll view 40 px square over `content`, whose clock-free sibling box never moves.
fn scrolling(content: Value, gated: bool) -> Fixture {
    let still = json!({"from":[10,10],"to":[10,10],"play_event":"fixture.play"});
    let list = json!({"view":{"type":"scroll_view","size":[40,40],"anchor_from":"top_right",
        "anchor_to":"top_right","scroll_view_port":"port","scroll_content":"content",
        "scrollbar_track":"track","scrollbar_box":"thumb","controls":[
        {"port":{"type":"panel","size":[40,40],"clips_children":true,"controls":[
            {"content":content}]}},
        {"track":{"type":"scroll_track","size":[4,40],"controls":[
            {"thumb":{"type":"scrollbar_box","size":[4,10],"draggable":"vertical"}}]}}
    ]}});
    Fixture::beside(still, Some(list), gated)
}

/// The labels at least partly inside their clip, and where they sit.
fn in_view(nodes: &[json_ui::DrawNode]) -> Vec<(String, [f64; 4])> {
    let overlaps =
        |at: f64, size: f64, from: f64, extent: f64| at < from + extent && at + size > from;
    nodes
        .iter()
        .filter(|node| matches!(node.draw, Draw::Text { .. }))
        .filter(|node| {
            let (dest, clip) = (node.dest, node.clip);
            overlaps(dest.x, dest.w, clip.x, clip.w) && overlaps(dest.y, dest.h, clip.y, clip.h)
        })
        .map(|node| {
            let dest = node.dest;
            (node.key.clone(), [dest.x, dest.y, dest.w, dest.h])
        })
        .collect()
}

/// Scroll content filled with `controls`.
fn listing(kind: &str, height: Value, controls: Value) -> Value {
    json!({"type":kind,"size":[40, height],"anchor_from":"top_left","anchor_to":"top_left",
        "controls":controls})
}

/// `control` anchored to the top left, animated through `anims` from the lengths it has, or with
/// `named` by the properties the animations write, which then hold their first value.
fn animated(mut control: Value, animations: &[&str], named: bool) -> Value {
    control["anchor_from"] = json!("top_left");
    control["anchor_to"] = json!("top_left");
    for animation in animations {
        let reference = format!("@fixture.{animation}");
        if named {
            let written = if *animation == "slide" {
                "offset"
            } else {
                "size"
            };
            control[written] = json!(reference);
        } else {
            let anims = control.as_object_mut().unwrap().entry("anims");
            let anims = anims.or_insert_with(|| json!([]));
            anims.as_array_mut().unwrap().push(json!(reference));
        }
    }
    control
}

/// A culling layout leaves out what is outside the viewport, but must show the same frames as a
/// layout that places everything while animations bring content in from there, whatever else
/// changes the screen meanwhile.
#[test]
fn content_animating_into_view_moves_as_it_does_unculled() {
    for named in [false, true] {
        let label = |animations: &[&str]| {
            let label = json!({"type":"label","text":"row","size":[30,10]});
            animated(label, animations, named)
        };
        let row = |animations: &[&str], height: Value, inner: Value| {
            let row = json!({"type":"panel","size":[40, height],"clips_children":true,
                "controls":[{"inner":inner}]});
            animated(row, animations, named)
        };
        let opening = || row(&["open"], json!(20), label(&[]));
        let filler = || json!({"filler":{"type":"panel","size":[40,100]}});
        let panel = |row: Value| listing("panel", json!(100), json!([{"row":row}]));
        let stack = |rows: Value| listing("stack_panel", json!("100%c"), rows);
        let mut unclipped = row(&["slide"], json!(20), label(&["slide"]));
        unclipped["clips_children"] = json!(false);
        let mut cases = vec![
            (
                "a sliding panel",
                0.0,
                panel(row(&["slide"], json!(20), label(&[]))),
            ),
            ("a sliding label", 0.0, panel(label(&["slide"]))),
            (
                "a label sliding in a sliding panel",
                0.0,
                panel(row(&["slide"], json!(20), label(&["slide"]))),
            ),
            (
                "a label sliding in a sliding panel that does not clip",
                0.0,
                panel(unclipped),
            ),
            (
                "a label sliding in an opening panel",
                0.0,
                panel(row(&["open"], json!(20), label(&["slide"]))),
            ),
            (
                "a panel that slides in as it opens",
                0.0,
                panel(row(&["slide", "open"], json!(20), label(&[]))),
            ),
            (
                "rows opening at the top",
                0.0,
                stack(json!([{"one":opening()}, {"two":opening()}, filler()])),
            ),
            (
                "a row whose child opens it",
                0.0,
                stack(json!([{"wrap":row(&[], json!("100%c"), opening())}, filler()])),
            ),
            (
                "a row opening at the end",
                1000.0,
                stack(json!([filler(), {"last":opening()}])),
            ),
        ];
        let rows = json!([{"one":opening()}, {"two":opening()}, {"three":opening()}]);
        cases.push(("more rows opening than fit", 0.0, stack(rows.clone())));
        let mut last = rows.as_array().unwrap().clone();
        last.insert(0, filler());
        cases.push(("more rows opening at the end", 1000.0, stack(json!(last))));
        // The content is no taller than where it is scrolled until they open.
        cases.push(("rows opening past the end", 60.0, stack(json!(last))));
        for (name, scroll, content) in cases {
            let mut screens = GATED.map(|gated| scrolling(content.clone(), gated));
            let mut seen = 0;
            for step in 0..=12 {
                let frames = screens.each_mut().map(|fixture| {
                    fixture.text = ["first", "second", "third"][step / 2 % 3];
                    let nudge = f64::from(u8::from(step % 4 == 3));
                    let at = scroll + nudge;
                    fixture.view.scroll.insert("/root/view".into(), at);
                    let passes = fixture.screen.passes;
                    let frame = in_view(&fixture.frame(step as f64 / 10.0).0);
                    let passes = fixture.screen.passes - passes;
                    assert!(passes <= 2, "{name} at step {step}, named {named}");
                    frame
                });
                assert_eq!(frames[1], frames[0], "{name} at step {step}, named {named}");
                seen += usize::from(frames[1].iter().any(|(key, _)| key.contains("/content/")));
            }
            assert!(
                seen > 5 || scroll == 60.0,
                "{name} came into view, named {named}"
            );
            // Both can scroll on to everything the animations opened.
            let ends = screens.each_mut().map(|fixture| {
                fixture.view.scroll.insert("/root/view".into(), 1000.0);
                in_view(&fixture.frame(2.0).0)
            });
            assert_eq!(ends[1], ends[0], "the end of {name}, named {named}");
            for fixture in &mut screens {
                let passes = fixture.screen.passes;
                fixture.frame(3.0);
                fixture.frame(4.0);
                assert_eq!(
                    fixture.screen.passes, passes,
                    "{name} settled, named {named}"
                );
            }
        }
    }
}

/// Content scrolled out of view keeps its animation's clock, and costs no layout once that ends.
#[test]
fn a_size_animation_scrolled_out_of_view_runs_on() {
    for gated in GATED {
        let row = |name: &str| {
            let label = json!({"type":"label","text":name,"size":[30,10]});
            json!({"type":"panel","size":[40,20],"clips_children":true,
                "anims":["@fixture.open"],"controls":[{name:label}]})
        };
        let rows = json!([{"first":row("one")}, {"second":row("two")},
            {"rest":{"type":"panel","size":[40,200]}}]);
        let mut fixture = scrolling(listing("stack_panel", json!("100%c"), rows), gated);
        let second = |fixture: &mut Fixture, now: f64| {
            let frame = in_view(&fixture.frame(now).0);
            let label = frame.iter().find(|(key, _)| key.ends_with("/two"));
            label.map(|(_, [_, y, ..])| *y)
        };
        second(&mut fixture, 0.0);
        let halfway = second(&mut fixture, 0.5);
        assert!(halfway.is_some(), "gated {gated}");
        fixture.view.scroll.insert("/root/view".into(), 100.0);
        assert_eq!(second(&mut fixture, 0.6), None);
        assert_eq!(second(&mut fixture, 1.0), None);
        let passes = fixture.screen.passes;
        assert_eq!(second(&mut fixture, 1.5), None);
        assert_eq!(fixture.screen.passes, passes, "it has ended");
        fixture.view.scroll.insert("/root/view".into(), 0.0);
        let opened = second(&mut fixture, 2.0);
        assert!(
            opened > halfway,
            "gated {gated}: {opened:?} after {halfway:?}"
        );
    }
}
