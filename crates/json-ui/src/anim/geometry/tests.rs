use std::cell::Cell;

use serde_json::{Value, json};

use super::*;

struct Metrics;
impl crate::TextMeasure for Metrics {
    /// The geometry cache fixture has no text.
    fn extent(&self, _: &str) -> [f64; 2] {
        [0.0; 2]
    }
}
impl crate::TextureSource for Metrics {
    /// The geometry cache fixture contains only panels.
    fn texture(&self, _: &str) -> Option<crate::TextureMeta> {
        None
    }
}

#[test]
fn fractional_parent_sizes_retain_only_current_descendant_measurements() {
    let mut catalog = crate::Catalog::default();
    catalog.overlay_text(
        "ui/fixture.json",
        r#"{
        "namespace":"fixture",
        "grow":{"anim_type":"size","from":[100,50],"to":[200,100],"duration":1},
        "root":{"type":"panel","size":[100,50],"anims":["@fixture.grow"],"controls":[
            {"fixed":{"type":"panel","size":["100%","100%"],"controls":[
                {"inner":{"type":"panel","size":[10,10]}}
            ]}}
        ]}
    }"#,
    );
    let bound = crate::resolve(&catalog, "fixture.root", &crate::Context::desktop())
        .control
        .unwrap();
    let env = LayoutEnv {
        text: &Metrics,
        textures: &Metrics,
    };
    let view = ViewState::default();
    let mut layout = GeometryLayout::new(&bound, [200.0, 100.0], &env, &view).unwrap();
    let mut animator = Animator::starting_at(0.0);
    for step in 0..128 {
        drop(layout.sample(&mut animator, f64::from(step) / 256.0, None, &env, &view));
        animator.end_frame();
    }
    let retained = layout.measures.retained_entries();
    let mut fresh = GeometryLayout::new(&bound, [200.0, 100.0], &env, &view).unwrap();
    drop(fresh.sample(
        &mut Animator::starting_at(0.0),
        127.0 / 256.0,
        None,
        &env,
        &view,
    ));
    let current = fresh.measures.retained_entries();
    assert!(current > 0);
    assert!(
        retained <= current,
        "retained {retained} memo entries for a {current}-entry current layout"
    );
}

#[test]
fn mixed_components_start_with_their_layout() {
    for kind in [
        "alpha",
        "color",
        "uv",
        "clip",
        "flip_book",
        "aseprite_flip_book",
        "wait",
    ] {
        let bound = bound(json!({
            "still":{"anim_type":"offset","from":[0,0],"to":[0,0],"duration":10},
            "move":{"anim_type":"offset","from":[0,0],"to":[20,0],"duration":1,"end_event":"fixture.done"},
            "other":{"anim_type":kind,"from":0,"to":1,"duration":1},
            "root":{"type":"panel","size":[200,100],"anchor_from":"top_left","anchor_to":"top_left","offset":"@fixture.still","controls":[
                {"mixed":{"type":"image","size":[10,10],"color":[1,0,0],"anchor_from":"top_left","anchor_to":"top_left","anims":["@fixture.move","@fixture.other"]}}
            ]}
        }));
        let env = LayoutEnv {
            text: &Metrics,
            textures: &Metrics,
        };
        let view = ViewState::default();
        let mut layout = GeometryLayout::new(&bound, SIZE, &env, &view).unwrap();
        let mut animator = Animator::new();
        drop(layout.sample(&mut animator, 0.0, None, &env, &view));
        animator.end_frame();
        let frame = layout.sample(&mut animator, 2.0, None, &env, &view);
        assert_eq!(
            animator.take_events(),
            [crate::AnimEvent::End("fixture.done".into())],
            "{kind}"
        );
        let mixed = frame
            .nodes
            .iter()
            .find(|node| node.name == "mixed")
            .unwrap();
        assert_eq!(mixed.dest.x, 20.0, "{kind}");
        let drawn = mixed.animate(&mut animator, 2.0, None, None);
        assert_eq!(drawn.dest.x, 20.0, "{kind}: paint moved it again");
        assert!(animator.take_events().is_empty(), "{kind} ended twice");
    }
}

fn enters_layout(document: Value) -> bool {
    let env = LayoutEnv {
        text: &Metrics,
        textures: &Metrics,
    };
    GeometryLayout::new(&bound(document), SIZE, &env, &ViewState::default()).is_some()
}

#[test]
fn every_program_on_an_ordinarily_placed_channel_enters_layout() {
    let base = json!({"anim_type":"offset","from":[0,0],"to":[20,10],"duration":1});
    let chain = |key: &str, value: Value| {
        let mut second = base.clone();
        second[key] = value;
        json!({
            "first":{"anim_type":"offset","from":[0,0],"to":[0,0],"duration":0.25,"next":"@fixture.second"},
            "second":second,"root":{"type":"panel","offset":"@fixture.first"}
        })
    };
    for (key, value) in [
        ("wait_until_rendered_to_play", json!(true)),
        ("play_event", json!("fixture.play")),
        ("reset_event", json!("fixture.reset")),
        ("end_event", json!("fixture.done")),
        ("destroy_at_end", json!("root")),
        ("duration", json!(0)),
        ("duration", json!(-1)),
        ("anim_type", json!("size")),
        ("next", json!("@fixture.first")),
    ] {
        assert!(enters_layout(chain(key, value)), "{key}");
    }
    // A duration no `f32` holds drops the control's whole program.
    assert!(!enters_layout(chain("duration", json!(1e100))));
    for (properties, enters) in [
        (json!({"animation_reset_name":"fixture.reset"}), true),
        (json!({"disable_anim_fast_forward":true}), true),
        (json!({"anims":["@fixture.move","@fixture.move"]}), true),
        (
            json!({"use_anchored_offset":true,"anchor_from":"top_left",
                "property_bag":{"#anchored_offset_value_x":0.5}}),
            false,
        ),
        (json!({"follows_cursor":true}), false),
    ] {
        let mut moving = json!({"type":"panel","offset":"@fixture.move"});
        let context = properties.to_string();
        moving
            .as_object_mut()
            .unwrap()
            .extend(properties.as_object().unwrap().clone());
        let document = |kind: &str| json!({"move":base,"root":{"type":kind,"size":[100,50],"controls":[{"moving":moving}]}});
        assert_eq!(enters_layout(document("panel")), enters, "{context}");
        assert!(!enters_layout(document("stack_panel")), "{context} packed");
    }
}

/// Artwork whose size is known while its pixels may still load.
struct Artwork(Cell<bool>);
impl crate::TextureSource for Artwork {
    fn texture(&self, _: &str) -> Option<crate::TextureMeta> {
        Some(crate::TextureMeta::plain([16.0; 2]))
    }
    fn loading(&self, _: &str) -> bool {
        self.0.get()
    }
}

// An image can finish before a layout or between it and its paint; neither shows the authored
// size, which the draw keeps only while its pixels are missing.
#[test]
fn a_render_waiting_image_never_shows_at_its_authored_size() {
    for (authored, finishes_before_layout) in [(50, true), (50, false), (10, false)] {
        let bound = bound(json!({
            "grow":{"anim_type":"size","from":[10,10],"to":[20,20],"duration":1,
                "wait_until_rendered_to_play":true,"end_event":"fixture.done"},
            "root":{"type":"image","texture":"textures/fixture","size":[authored,authored],
                "anims":["@fixture.grow"]}
        }));
        let art = Artwork(Cell::new(true));
        let env = LayoutEnv {
            text: &Metrics,
            textures: &art,
        };
        let view = ViewState::default();
        let mut layout = GeometryLayout::new(&bound, SIZE, &env, &view).unwrap();
        let mut animator = Animator::new();
        for (now, width) in [
            (0.0, None),
            (5.0, None),
            (6.0, Some(10.0)),
            (6.5, Some(15.0)),
        ] {
            if now == 6.0 {
                art.0.set(!finishes_before_layout);
            }
            let frame = layout.sample(&mut animator, now, None, &env, &view);
            if now == 6.0 {
                art.0.set(false);
            }
            let drawn = frame.nodes[0].animate(&mut animator, now, None, Some(&art));
            animator.end_frame();
            assert!(animator.take_events().is_empty(), "held until 6.0");
            let Some(width) = width else {
                assert_eq!(drawn.dest.w, f64::from(authored), "no write while waiting");
                continue;
            };
            let late = now == 6.0 && !finishes_before_layout && authored != 10;
            assert_eq!(drawn.hidden, late, "authored {authored} at {now}");
            assert!(drawn.hidden || drawn.dest.w == width, "{authored} at {now}");
        }
        drop(layout.sample(&mut animator, 7.0, None, &env, &view));
        assert_eq!(animator.take_events().len(), 1);
    }
}

// The draw list is what asks for a texture, so a clipped image must stay on it to ever start.
#[test]
fn a_render_waiting_image_outside_its_clip_still_requests_its_texture() {
    let bound = bound(json!({
        "enter":{"anim_type":"offset","from":[300,0],"to":[0,0],"duration":1,
            "wait_until_rendered_to_play":true},
        "root":{"type":"panel","size":[200,100],"clips_children":true,"controls":[
            {"art":{"type":"image","texture":"textures/fixture","size":[10,10],
                "anchor_from":"top_left","anchor_to":"top_left","offset":"@fixture.enter"}}
        ]}
    }));
    let art = Artwork(Cell::new(true));
    let env = LayoutEnv {
        text: &Metrics,
        textures: &art,
    };
    let view = ViewState::default();
    let mut layout = GeometryLayout::new(&bound, SIZE, &env, &view).unwrap();
    let mut animator = Animator::new();
    for (now, x) in [(0.0, 300.0), (1.0, 300.0), (2.0, 0.0)] {
        let frame = layout.sample(&mut animator, now, None, &env, &view);
        animator.end_frame();
        let node = frame.nodes.iter().find(|node| node.name == "art").unwrap();
        assert_eq!(node.dest.x, x, "at {now}");
        if now == 1.0 {
            art.0.set(false);
            drop(layout.sample(&mut animator, now, None, &env, &view));
        }
    }
}

/// Counts text measurements, each character six pixels wide.
#[derive(Default)]
struct Counted(Cell<usize>);
impl crate::TextMeasure for Counted {
    fn extent(&self, text: &str) -> [f64; 2] {
        self.0.set(self.0.get() + 1);
        [text.len() as f64 * 6.0, 10.0]
    }
}

/// Resolves `fixture.root` from `document`.
fn bound(mut document: Value) -> ResolvedControl {
    document["namespace"] = json!("fixture");
    let mut catalog = crate::Catalog::default();
    catalog.overlay_text("ui/fixture.json", &document.to_string());
    crate::resolve(&catalog, "fixture.root", &crate::Context::desktop())
        .control
        .unwrap()
}

const SIZE: [f64; 2] = [200.0, 100.0];

fn labels(count: usize) -> Vec<Value> {
    (0..count)
        .map(|index| json!({format!("row{index}"):{"type":"label","text":format!("row {index}")}}))
        .collect()
}

/// A scroll view of `rows` labels whose bar panel hides while they fit, beside a growing leaf
/// in a holder, under a root that slides in.
fn page(rows: usize) -> ResolvedControl {
    let content = json!({"type":"stack_panel","size":[90,"100%c"],
        "anchor_from":"top_left","anchor_to":"top_left","controls":labels(rows)});
    let port = json!({"type":"panel","size":[90,50],"clips_children":true,
        "controls":[{"content":content}]});
    let track = json!({"type":"scroll_track","size":[4,50],"controls":[
        {"box":{"type":"scrollbar_box","size":[4,10],"draggable":"vertical"}}
    ]});
    let bars = json!({"type":"panel","size":[4,50],"controls":[{"track":track}]});
    let view = json!({"type":"scroll_view","size":[100,50],
        "scroll_view_port":"port","scroll_content":"content","scrollbar_track":"track",
        "scrollbar_box":"box","scroll_box_and_track_panel":"bars",
        "controls":[{"port":port},{"bars":bars}]});
    let holder = json!({"type":"stack_panel","size":[60,"100%c"],"controls":[
        {"leaf":{"type":"button","size":"@fixture.wait"}},
        {"after":{"type":"label","text":"after"}}
    ]});
    bound(json!({
        "slide":{"anim_type":"offset","from":[0,"50%"],"to":[0,0],"duration":0.5},
        "wait":{"anim_type":"size","from":[4,4],"to":[4,4],"duration":0.25,"next":"@fixture.grow"},
        "grow":{"anim_type":"size","from":[4,4],"to":["80%",20],"duration":0.75,"easing":"out_back"},
        "root":{"type":"panel","size":[200,100],"offset":"@fixture.slide",
            "controls":[{"holder":holder},{"view":view}]}
    }))
}

fn scrolled(offset: f64) -> ViewState {
    ViewState {
        scroll: [("/root/view".to_owned(), offset)].into_iter().collect(),
        ..ViewState::default()
    }
}

// Animation times are dyadic, so a stepped and a jumped timeline agree exactly.
#[test]
fn stepped_frames_match_a_fresh_layout_of_the_same_moment() {
    let text = Counted::default();
    let env = LayoutEnv {
        text: &text,
        textures: &Metrics,
    };
    for rows in [2, 12] {
        let bound = page(rows);
        let mut layout = GeometryLayout::new(&bound, SIZE, &env, &scrolled(0.0)).unwrap();
        let mut animator = Animator::starting_at(0.0);
        let mut held = None;
        for step in 0..40 {
            let now = f64::from(step) / 32.0;
            let mut view = scrolled(f64::from(step % 5) * 7.0);
            view.hovered = (step % 7 == 0).then(|| "/root/holder/leaf".to_owned());
            let frame = layout.sample(&mut animator, now, None, &env, &view);
            animator.end_frame();
            let mut fresh = GeometryLayout::new(&bound, SIZE, &env, &view).unwrap();
            let mut jumped = Animator::starting_at(0.0);
            let fresh = fresh.sample(&mut jumped, now, None, &env, &view);
            assert_eq!(frame.nodes, fresh.nodes, "{rows} rows at {now}: draws");
            assert_eq!(frame.hits, fresh.hits, "{rows} rows at {now}: hit regions");
            assert_eq!(frame.report, fresh.report, "{rows} rows at {now}: report");
            // A caller that keeps a frame makes the next layout copy the tree.
            held = (step % 11 == 0).then_some(frame);
        }
        drop(held);
    }
}

#[test]
fn a_growing_leaf_places_only_its_path_and_measures_no_text() {
    let text = Counted::default();
    let env = LayoutEnv {
        text: &text,
        textures: &Metrics,
    };
    let bound = bound(json!({
        "grow":{"anim_type":"size","from":[4,4],"to":[30,20],"duration":1},
        "root":{"type":"panel","size":[200,100],"controls":[
            {"rows":{"type":"stack_panel","size":["50%","100%c"],"controls":labels(40)}},
            {"holder":{"type":"panel","size":[40,40],"controls":[
                {"leaf":{"type":"button","size":"@fixture.grow"}}
            ]}}
        ]}
    }));
    let view = ViewState::default();
    let mut layout = GeometryLayout::new(&bound, SIZE, &env, &view).unwrap();
    let mut animator = Animator::starting_at(0.0);
    assert!(layout.placed() > 40);
    text.0.set(0);
    for step in 1..=8 {
        let frame = layout.sample(&mut animator, f64::from(step) / 8.0, None, &env, &view);
        animator.end_frame();
        let leaf = frame.hits.iter().find(|hit| hit.name == "leaf").unwrap();
        assert_eq!(leaf.rect.w, 4.0 + 26.0 * f64::from(step) / 8.0);
        assert_eq!(layout.placed(), 3, "the root, the holder and the leaf");
    }
    assert_eq!(text.0.get(), 0);
}

#[test]
fn a_settled_page_allocates_nothing_and_scrolls_without_measuring() {
    let text = Counted::default();
    let env = LayoutEnv {
        text: &text,
        textures: &Metrics,
    };
    let bound = page(12);
    let mut layout = GeometryLayout::new(&bound, SIZE, &env, &scrolled(0.0)).unwrap();
    let mut animator = Animator::starting_at(0.0);
    let settled = layout.sample(&mut animator, 2.0, None, &env, &scrolled(0.0));
    animator.end_frame();
    let view = scrolled(0.0);
    let (again, allocations) =
        test_alloc::count(|| layout.sample(&mut animator, 3.0, None, &env, &view));
    assert!(Arc::ptr_eq(&settled, &again));
    assert_eq!(allocations, 0);
    drop((settled, again));
    text.0.set(0);
    for offset in [7.0, 21.0, 0.0] {
        let frame = layout.sample(&mut animator, 3.0, None, &env, &scrolled(offset));
        assert_eq!(frame.report.scrolls["/root/view"].offset, offset);
    }
    assert_eq!(text.0.get(), 0);
}

// Hovers and scrolls between ticks measure too, and the next tick drops what they stored.
#[test]
fn retained_measurements_stay_bounded_across_ticks_and_view_changes() {
    let text = Counted::default();
    let env = LayoutEnv {
        text: &text,
        textures: &Metrics,
    };
    for rows in [2, 12] {
        let mut layout = GeometryLayout::new(&page(rows), SIZE, &env, &scrolled(0.0)).unwrap();
        let mut animator = Animator::starting_at(0.0);
        // Both animations are moving from here until the slide ends.
        let mut peaks = [0; 2];
        for step in 0..96_u16 {
            let now = 0.26 + f64::from(step) / 512.0;
            for offset in [0.0, 14.0] {
                drop(layout.sample(&mut animator, now, None, &env, &scrolled(offset)));
            }
            animator.end_frame();
            let peak = &mut peaks[usize::from(step >= 48)];
            *peak = (*peak).max(layout.measures.retained_entries());
        }
        assert!(peaks[1] <= peaks[0], "{rows} rows: {peaks:?}");
    }
}

#[test]
fn a_length_that_is_not_finite_keeps_the_last_rule() {
    let env = LayoutEnv {
        text: &Metrics,
        textures: &Metrics,
    };
    let bound = bound(json!({
        "grow":{"anim_type":"size","from":[10,10],"to":["1e300px",10],"duration":1},
        "root":{"type":"button","size":"@fixture.grow"}
    }));
    let view = ViewState::default();
    let mut layout = GeometryLayout::new(&bound, SIZE, &env, &view).unwrap();
    let mut animator = Animator::starting_at(0.0);
    let frame = layout.sample(&mut animator, 0.5, None, &env, &view);
    assert_eq!([frame.hits[0].rect.w, frame.hits[0].rect.h], [10.0, 10.0]);
    assert_eq!(layout.non_finite_samples(), 1);
}
