use super::*;
use crate::anim::{AnimGraph, Easing};

struct Ready;
impl TextureSource for Ready {
    fn texture(&self, _: &str) -> Option<crate::TextureMeta> {
        Some(crate::TextureMeta::plain([16.0; 2]))
    }
}

fn node(kind: &str, from: f32, to: f32) -> AnimNode {
    let props = serde_json::json!({"anim_type":kind,"duration":1});
    let mut node = AnimNode::parse(props.as_object().unwrap()).unwrap();
    node.from = [from, 0.0, 0.0, 0.0];
    node.to = [to, 0.0, 0.0, 0.0];
    node
}

fn control(nodes: Vec<AnimNode>, heads: Vec<usize>) -> Arc<ControlAnims> {
    Arc::new(ControlAnims {
        key: "/root".into(),
        graph: AnimGraph { nodes, heads },
        rest_alpha: 1.0,
        rest_offset: [0.0; 2],
        rect: [0.0, 0.0, 10.0, 10.0],
        anchor: [0.0; 2],
        born: None,
        clock: None,
        disable_fast_forward: false,
        reset_name: None,
        has_sprite: false,
        render_texture: None,
        size_motion: Motion::Placeable,
        offset_motion: Motion::Placeable,
    })
}

#[test]
fn layout_sample_identifies_the_last_write_when_a_chain_yields() {
    let count = MAX_LINKS_PER_TICK + 2;
    let nodes = (0..count)
        .map(|index| {
            let mut node = node("offset", index as f32, index as f32 + 1.0);
            node.next = (index + 1 < count).then_some(index + 1);
            node
        })
        .collect();
    let anim = control(nodes, vec![0]);
    let mut animator = Animator::new();
    animator.sample_layout(&anim, 0.0, None, &Ready);
    let samples = animator.sample_layout(&anim, count as f64, None, &Ready);
    assert_eq!(samples.size, None);
    let Some(LayoutSample::At { node, progress }) = samples.offset else {
        panic!("a played offset is sampled");
    };
    let written = animator.sample(&anim, count as f64, None).offset.unwrap();
    let node = &anim.graph.nodes[node];
    assert_eq!(
        written[0],
        Easing::Linear.apply(node.from[0], node.to[0], progress)
    );
    assert_eq!(written[0], MAX_LINKS_PER_TICK as f32);
}

// Two heads writing one channel resolve in head order, whichever other channels they skip.
#[test]
fn the_last_head_to_write_a_channel_wins_it() {
    let at = |node, progress| Some(LayoutSample::At { node, progress });
    for (heads, winner) in [(vec![0, 1, 2], 1), (vec![1, 2, 0], 0)] {
        let nodes = vec![
            node("size", 0.0, 10.0),
            node("size", 50.0, 60.0),
            node("offset", 0.0, 4.0),
        ];
        let anim = control(nodes, heads);
        let mut animator = Animator::new();
        animator.sample_layout(&anim, 0.0, None, &Ready);
        let samples = animator.sample_layout(&anim, 0.5, None, &Ready);
        assert_eq!(samples.size, at(winner, 0.5));
        assert_eq!(samples.offset, at(2, 0.5));
        let node = &anim.graph.nodes[winner];
        let written = animator.sample(&anim, 0.5, None).size.unwrap();
        assert_eq!(written[0], node.from[0] + 5.0);
    }
}

// Two heads advance the wait they share twice per tick, so it ends in half its time.
#[test]
fn a_shared_wait_holds_only_until_its_heads_end_it() {
    let anim = control(vec![node("wait", 0.0, 0.0)], vec![0, 0]);
    let mut animator = Animator::new();
    animator.record();
    animator.sample(&anim, 0.0, None);
    let record = animator.finish_record();
    let until = animator.holds_until(&record).unwrap();
    assert!((0.4999..0.5).contains(&until), "{until}");
    assert!(animator.replay(&record, 0.499));
    assert!(!animator.replay(&record, 0.5));
}

/// A form drawn after a reused HUD paint must not inherit the HUD's samples or stepped fades.
#[test]
fn a_replayed_screen_leaves_nothing_for_the_next_paint_to_record() {
    let anim = control(vec![node("alpha", 1.0, 0.0)], vec![0]);
    let lay_out = |animator: &mut Animator| {
        animator.hold_fades();
        animator.record_layout(|animator| {
            animator.sample_layout(&anim, 0.0, None, &Ready);
        });
    };
    let mut animator = Animator::new();
    lay_out(&mut animator);
    animator.record();
    let painted = animator.finish_record();
    assert!(painted.holds_fades && !painted.sampled.is_empty());
    for lays_out in [true, false] {
        if lays_out {
            lay_out(&mut animator);
        } else {
            animator.hold_fades();
        }
        assert!(animator.replay(&painted, 0.0));
        animator.record();
        let next = animator.finish_record();
        assert!(!next.holds_fades && next.sampled.is_empty(), "{lays_out}");
    }
}

/// Layout samples a control that may also move before its paint does, on the same clock value, so
/// it must already step the fade.
#[test]
fn a_held_fade_steps_when_layout_samples_it_first() {
    let anim = control(vec![node("alpha", 1.0, 0.0)], vec![0]);
    let mut animator = Animator::new();
    for (now, expected) in [(0.0, 1.0), (0.1, 0.904), (0.111, 0.904), (0.112, 0.888)] {
        animator.hold_fades();
        animator.record_layout(|animator| {
            animator.sample_layout(&anim, now, None, &Ready);
        });
        animator.record();
        let alpha = animator.sample(&anim, now, None).alpha.unwrap();
        assert!((alpha - expected).abs() < 1e-5, "{alpha} at {now}");
        assert!(!animator.finish_record().playing(), "at {now}");
        animator.end_frame();
    }
}

/// Holding one screen's fades must not reach a screen drawn after it.
#[test]
fn only_the_screen_that_asked_holds_its_fades() {
    let anim = control(vec![node("alpha", 1.0, 0.0)], vec![0]);
    let mut animator = Animator::new();
    animator.sample(&anim, 0.0, None);
    animator.hold_fades();
    animator.record_layout(|_| {});
    // The first screen repeats without recording a paint.
    animator.record_layout(|_| {});
    animator.record();
    let alpha = animator.sample(&anim, 0.111, None).alpha.unwrap();
    assert!((alpha - 0.889).abs() < 1e-5, "{alpha}");
    assert!(animator.finish_record().playing());
}

/// An offset from 40 to 0 that waits for its screen to open.
fn entrance() -> AnimNode {
    let mut entrance = node("offset", 40.0, 0.0);
    entrance.play_event = Some("screen.entrance_push".into());
    entrance.end_event = Some("entered".into());
    entrance
}

/// The clocks of a screen opened at `at`.
fn opened(at: f64) -> BTreeMap<String, f64> {
    [("screen.entrance_push".to_owned(), at)].into()
}

// Catching up with a clock that started between frames must not hurry other animations.
#[test]
fn a_late_entrance_advances_only_what_it_starts() {
    let mut fade = node("alpha", 0.0, 1.0);
    fade.duration = 4.0;
    let mut anim = control(vec![entrance(), fade], vec![0, 1]);
    for (reset, drawn_before, faded) in [
        (None, true, 1.25),
        (None, false, 0.0),
        (Some("screen_animation_reset"), true, 0.25),
    ] {
        Arc::make_mut(&mut anim).reset_name = reset.map(str::to_owned);
        let mut animator = Animator::new();
        if drawn_before {
            animator.sample(&anim, 9.0, None);
        }
        let written = animator.sample(&anim, 10.25, Some(&opened(10.0)));
        assert_eq!(written.offset, Some([30.0, 0.0]), "{reset:?}");
        assert_eq!(written.alpha, Some(faded / 4.0), "{reset:?}");
    }
}

// Only the entrance ends unheard, even where another chain ends in the same node.
#[test]
fn an_entrance_silences_no_other_animation() {
    let mut fade = node("alpha", 0.0, 1.0);
    fade.duration = 2.0;
    fade.end_event = Some("faded".into());
    let mut linger = node("wait", 0.0, 0.0);
    linger.end_event = Some("lingered".into());
    for (next, heard) in [(None, "faded"), (Some(2), "lingered")] {
        let mut nodes = vec![entrance(), fade.clone(), linger.clone()];
        nodes[0].next = next;
        nodes[1].next = next;
        let anim = control(nodes, vec![0, 1]);
        let mut animator = Animator::new();
        for now in [10.0, 20.0] {
            animator.sample(&anim, now, Some(&opened(10.0)));
        }
        assert_eq!(animator.take_events(), [AnimEvent::End(heard.into())]);
    }
}

// An owner stops an entrance by withdrawing its clock, which must not leave it moving.
#[test]
fn an_entrance_settles_once_its_clock_goes() {
    let mut fade = node("alpha", 0.0, 1.0);
    fade.duration = 4.0;
    let mut entrance = entrance();
    entrance.next = Some(2);
    let nodes = vec![entrance, fade, node("offset", 0.0, 8.0)];
    let anim = control(nodes, vec![0, 1]);
    let clocks = opened(10.0);
    let mut animator = Animator::new();
    for (now, clocks, offset) in [
        (10.0, Some(&clocks), 40.0),
        (10.25, Some(&clocks), 30.0),
        (10.5, None, 8.0),
        (10.75, Some(&clocks), 8.0),
    ] {
        let written = animator.sample(&anim, now, clocks);
        assert_eq!(written.offset, Some([offset, 0.0]), "at {now}");
        assert_eq!(written.alpha, Some((now - 10.0) as f32 / 4.0), "at {now}");
    }
}

#[test]
fn a_parallel_wait_preserves_a_faded_draw_only_if_it_can_reveal_it() {
    for reveals in [false, true] {
        let mut wait = node("wait", 0.0, 0.0);
        wait.duration = 10.0;
        wait.next = reveals.then_some(2);
        let alpha = control(
            vec![node("alpha", 1.0, 0.0), wait, node("alpha", 0.0, 1.0)],
            vec![0, 1],
        );
        let mut animator = Animator::new();
        animator.sample_layout(&alpha, 0.0, None, &Ready);
        animator.sample_layout(&alpha, 1.5, None, &Ready);
        let draw = NodeAnim {
            alpha: vec![alpha],
            alpha_static: 1.0,
            ..Default::default()
        };
        assert!(animator.playing("/root"));
        assert_eq!(animator.fade_opacity(&draw) > 0.0, reveals);
    }
}

#[test]
fn a_sprite_chain_that_never_finishes_cannot_reveal_a_faded_control() {
    for (kind, looping, resettable) in [
        (AnimKind::Aseprite, false, false),
        (AnimKind::FlipBook, true, false),
        (AnimKind::FlipBook, false, true),
    ] {
        let mut sprite = node("wait", 0.0, 0.0);
        sprite.kind = kind;
        sprite.looping = looping;
        sprite.resettable = resettable;
        sprite.next = Some(2);
        let alpha = control(
            vec![node("alpha", 1.0, 0.0), sprite, node("alpha", 0.0, 1.0)],
            vec![0, 1],
        );
        let mut animator = Animator::new();
        animator.sample_layout(&alpha, 0.0, None, &Ready);
        animator.sample_layout(&alpha, 1.5, None, &Ready);
        let draw = NodeAnim {
            alpha: vec![alpha],
            alpha_static: 1.0,
            ..Default::default()
        };
        assert_eq!(animator.fade_opacity(&draw), 0.0);
    }
}

#[test]
fn an_elastic_fade_can_reappear_after_crossing_zero_but_expires_at_the_end() {
    let mut fade = node("alpha", 1.0, 0.0);
    fade.easing = Easing::OutElastic;
    let alpha = control(vec![fade], vec![0]);
    let draw = NodeAnim {
        alpha: vec![alpha.clone()],
        alpha_static: 1.0,
        ..Default::default()
    };
    let mut animator = Animator::new();
    animator.sample(&alpha, 0.0, None);
    assert!(animator.sample(&alpha, 0.1, None).alpha.unwrap() < 0.0);
    let peak = animator.fade_opacity(&draw);
    let rebound = animator.sample(&alpha, 0.3, None).alpha.unwrap();
    assert!(rebound > 0.0 && rebound <= peak);
    animator.sample(&alpha, 1.0, None);
    assert_eq!(animator.fade_opacity(&draw), 0.0);
}

#[test]
fn tint_rounding_preserves_a_pending_fade_in_but_not_a_fade_out() {
    use crate::{
        emit::{Draw, DrawNode},
        layout::Rect,
    };
    for (from, to, now, pending) in [
        (0.0, 1.0, 0.25, true),
        (1.0, 0.0, 0.75, false),
        (0.0, 0.4, 0.25, false),
    ] {
        let mut animator = Animator::new();
        let draw = DrawNode {
            name: "art".into(),
            key: "/root".into(),
            dest: Rect::new(0.0, 0.0, 10.0, 10.0).into(),
            clip: Rect::new(0.0, 0.0, 10.0, 10.0).into(),
            draw: Draw::Solid {
                color: [255, 255, 255, 1],
            },
            layer: 0,
            alpha: 1.0,
            paint_region: None,
            anim: Some(Arc::new(NodeAnim {
                alpha: vec![control(vec![node("alpha", from, to)], vec![0])],
                alpha_static: 1.0,
                ..Default::default()
            })),
            gates: Vec::new(),
        };
        draw.lasts(&mut animator, 0.0, None);
        assert_eq!(
            draw.lasts(&mut animator, now, None),
            pending,
            "{from} to {to}"
        );
    }
}

#[test]
fn static_and_moving_draws_must_overlap_their_screen_clip() {
    use crate::{
        emit::{Draw, DrawNode},
        layout::Rect,
        transform::Affine,
    };
    let mut draw = DrawNode {
        name: "art".into(),
        key: "/root".into(),
        dest: Rect::new(0.0, 0.0, 10.0, 10.0).into(),
        clip: Rect::new(0.0, 0.0, 0.0, 10.0).into(),
        draw: Draw::Custom {
            renderer: "widget".into(),
            data: Default::default(),
        },
        layer: 0,
        alpha: 1.0,
        paint_region: None,
        anim: None,
        gates: Vec::new(),
    };
    assert!(!draw.paints_static());
    draw.clip = draw.dest;
    assert!(draw.paints_static());
    let mut animator = Animator::new();
    let mover = control(vec![node("offset", 0.0, 20.0)], vec![0]);
    draw.anim = Some(Arc::new(NodeAnim {
        movers: vec![mover],
        alpha_static: 1.0,
        ..Default::default()
    }));
    assert!(draw.lasts(&mut animator, 0.0, None));
    assert!(!draw.lasts(&mut animator, 1.5, None));
    Arc::make_mut(draw.anim.as_mut().unwrap()).transform = Some(Affine {
        translation: [-15.0, 0.0],
        ..Affine::IDENTITY
    });
    assert!(draw.lasts(&mut animator, 1.5, None));
}
