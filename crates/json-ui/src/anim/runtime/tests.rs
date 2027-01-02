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
fn replay_keeps_a_destroyed_root_only_while_its_screen_is_present() {
    let mut wait = node("wait", 0.0, 0.0);
    wait.destroy_at_end = Some("root".into());
    let anim = control(vec![wait], vec![0]);
    let mut animator = Animator::new();
    animator.sample(&anim, 0.0, None);
    animator.sample(&anim, 1.0, None);
    animator.end_frame();
    animator.record();
    assert!(animator.hides("/root/child", None));
    let record = animator.finish_record();
    animator.end_frame();
    for now in [2.0, 3.0, 4.0] {
        assert!(animator.can_replay(&record));
        assert!(animator.replay(&record, now));
        animator.end_frame();
        assert!(animator.is_destroyed("/root"));
    }
    animator.end_frame();
    assert!(!animator.is_destroyed("/root"));
    assert!(!animator.can_replay(&record));
}

#[test]
fn a_partial_settled_replay_retires_the_missing_screen_and_resumes_at_the_last_clock() {
    let mut animator = Animator::new();
    let first = control(vec![entrance()], vec![0]);
    let mut second = control(vec![entrance()], vec![0]);
    Arc::make_mut(&mut second).key = "/second".into();
    let [a, b] = [&first, &second].map(|control| {
        animator.record();
        animator.sample(control, 0.0, None);
        animator.finish_record()
    });
    animator.end_frame();
    for now in [1.0, 2.0, 12.0] {
        for record in [&a, &b] {
            assert!(animator.can_replay(record));
            assert!(animator.replay(record, now));
        }
        animator.end_frame();
    }
    assert!(animator.replay(&a, 13.0));
    animator.end_frame();
    assert!(!animator.can_replay(&b));
    animator.fire("screen.entrance_push");
    let written = animator.sample(&first, 13.25, None);
    assert_eq!(written.offset, Some([30.0, 0.0]));
    assert!(animator.take_events().is_empty());
    animator.sample(&first, 14.0, None);
    assert_eq!(
        animator.take_events(),
        vec![AnimEvent::End("entered".into())]
    );
}

#[test]
fn one_wait_advances_without_touching_the_settled_hud_and_still_destroys() {
    let mut animator = Animator::new();
    let mut wait = node("wait", 0.0, 0.0);
    wait.destroy_at_end = Some("root".into());
    let timer = control(vec![wait], vec![0]);
    animator.record_hud_screen();
    for index in 0..128 {
        let mut idle = control(vec![entrance()], vec![0]);
        Arc::make_mut(&mut idle).key = format!("/idle{index}");
        animator.sample(&idle, 0.0, None);
    }
    animator.sample(&timer, 0.0, None);
    let hud = animator.finish_record();
    let mut extra = control(vec![entrance()], vec![0]);
    Arc::make_mut(&mut extra).key = "/extra".into();
    animator.record();
    animator.sample(&extra, 0.0, None);
    let overlay = animator.finish_record();
    animator.end_frame();
    for now in [0.1, 0.2, 0.3] {
        assert!(animator.replay(&hud, now));
        assert!(animator.replay(&overlay, now));
        animator.end_frame();
        assert_eq!(animator.settled.active(&hud).unwrap().len(), 1);
        assert!((animator.holds_until(&hud).unwrap() - (1.0 - END_SLACK)).abs() < 1e-9);
    }
    assert_eq!(animator.components["/idle0"].last, 0.1);
    assert_eq!(animator.components["/root"].last, 0.3);
    assert!(animator.replay(&hud, 0.4));
    animator.end_frame();
    assert!(!animator.can_replay(&overlay));
    assert!(animator.can_replay(&hud));
    for now in [0.5, 0.9] {
        assert!(animator.replay(&hud, now));
        animator.end_frame();
    }
    assert!(!animator.replay(&hud, 1.0));
    animator.end_frame();
    assert!(animator.is_destroyed("/root"));
    assert_eq!(animator.take_events(), [AnimEvent::Destroy("/root".into())]);
    animator.end_frame();
    assert!(!animator.is_destroyed("/root"));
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

/// Replaying must preserve per-tick accumulation, including a long frame and its catch-up.
#[test]
fn hud_flip_books_repaint_only_on_an_actual_frame_change() {
    let mut strip = node("flip_book", 0.0, 0.0);
    strip.frame_count = 4;
    strip.fps = 8.0;
    strip.reversible = true;
    let anim = control(vec![strip], vec![0]);
    let (mut retained, mut fresh) = (Animator::new(), Animator::new());
    let mut last: Option<(AnimationRecord, Written)> = None;
    let mut paints = Vec::new();
    for ms in [0, 50, 124, 125, 150, 250, 875, 876, 877, 878, 879, 880] {
        let now = f64::from(ms) / 1000.0;
        if ms == 50 {
            assert!(retained.hud_quiet_at(124));
            assert!(!retained.hud_quiet_at(125));
        }
        let holds = last
            .as_ref()
            .is_some_and(|(record, _)| retained.can_replay(record) && retained.replay(record, now));
        if !holds {
            retained.hold_fades();
            retained.record();
            let written = retained.sample(&anim, now, None);
            last = Some((retained.finish_record(), written));
            paints.push(ms);
        }
        assert_eq!(
            last.as_ref().unwrap().1,
            fresh.sample(&anim, now, None),
            "at {ms}"
        );
        retained.end_frame();
        fresh.end_frame();
    }
    assert_eq!(paints, [0, 125, 250, 875, 877, 878, 879]);
}

#[test]
fn a_held_sheet_changes_only_when_it_selects_another_cell() {
    use crate::sidecar::{AsepriteFrame, AsepriteSheet};
    let mut anim = control(vec![node("aseprite_flip_book", 0.0, 0.0)], vec![0]);
    Arc::make_mut(&mut anim).has_sprite = true;
    let sheet = Arc::new(AsepriteSheet {
        frames: [0, 16]
            .map(|x| AsepriteFrame {
                x,
                y: 0,
                duration_ms: 15,
            })
            .into(),
        size: [32.0, 16.0],
    });
    let mut animator = Animator::new();
    animator.record_hud_screen();
    animator.sample(&anim, 0.0, None);
    animator.note_sheet(&anim, &sheet, [0.0; 2]);
    let record = animator.finish_record();
    assert_eq!(animator.holds_until(&record), Some(f64::INFINITY));
    // Compare against the actual accumulated milliseconds, including f32 rounding.
    let mut fresh = Animator::new();
    let mut record = record;
    let mut origin = [0.0; 2];
    let mut changes = 0;
    for tick in 0..=200 {
        let now = f64::from(tick) / 2_000.0;
        let ms = fresh.sample(&anim, now, None).aseprite_ms.unwrap();
        let next = super::super::paint::aseprite_origin(&sheet.frames, ms);
        assert_eq!(animator.replay(&record, now), next == origin, "tick {tick}");
        if next != origin {
            changes += 1;
            origin = next;
            animator.record_hud_screen();
            animator.sample(&anim, now, None);
            animator.note_sheet(&anim, &sheet, origin);
            record = animator.finish_record();
            assert!(animator.can_replay(&record));
        }
        animator.end_frame();
        fresh.end_frame();
    }
    assert_eq!(changes, 6);
}

/// A HUD that waits for a texture can repeat until the next sample. A paint triggered
/// earlier by texture completion starts the animation immediately.
#[test]
fn hud_render_waits_hold_between_checks_and_wake_on_readiness() {
    let mut slide = node("offset", 0.0, 20.0);
    slide.wait_until_rendered = true;
    let anim = control(vec![slide], vec![0]);
    let mut animator = Animator::new();
    animator.record_hud_screen();
    animator.sample_when(&anim, 0.001, None, || false);
    let record = animator.finish_record();
    let edge = Animator::HUD_STEP_MILLIS as f64 / 1_000.0;
    assert_eq!(animator.holds_until(&record), Some(edge));
    for tick in 2..Animator::HUD_STEP_MILLIS * 2 {
        assert!(animator.replay(&record, tick as f64 / 2_000.0));
        animator.end_frame();
    }
    assert!(!animator.replay(&record, edge));
    animator.record_hud_screen();
    animator.sample_when(&anim, edge, None, || false);
    let waiting = animator.finish_record();
    assert!(waiting.waits_for_render());
    animator.record_hud_screen();
    let started = animator.sample_when(&anim, edge + 0.001, None, || true);
    assert_eq!(started.offset, Some([0.0; 2]));
    assert!(!animator.finish_record().waits_for_render());
}

#[test]
fn a_removed_layout_retries_its_texture_from_the_current_display_sample() {
    let mut slide = node("offset", 0.0, 20.0);
    slide.wait_until_rendered = true;
    let anim = control(vec![slide], vec![0]);
    let mut animator = Animator::new();
    animator.set_hud_step_millis(13);
    animator.record_hud_screen();
    animator.sample_when(&anim, 0.001, None, || false);
    animator.finish_record();
    animator.end_frame();
    animator.record_hud_screen();
    animator.hold_layout(&anim, 0.101).unwrap();
    let record = animator.finish_record();
    assert_eq!(animator.holds_until(&record), Some(0.104));
    assert!(animator.replay(&record, 0.103));
    assert!(!animator.replay(&record, 0.104));
}

/// Finite motion must turn exactly at its end even inside a held interval.
#[test]
fn held_motion_ticks_through_an_off_grid_wait_and_end() {
    let mut wait = node("wait", 0.0, 0.0);
    wait.duration = 0.013;
    wait.next = Some(1);
    let mut slide = node("offset", 0.0, 20.0);
    slide.duration = 0.022;
    slide.end_event = Some("done".into());
    let anim = control(vec![wait, slide], vec![0]);
    let mut animator = Animator::new();
    let mut record = None;
    let mut paints = Vec::new();
    for ms in 0..=50 {
        let now = f64::from(ms) / 1000.0;
        if !record
            .as_ref()
            .is_some_and(|last| animator.can_replay(last) && animator.replay(last, now))
        {
            animator.hold_fades();
            animator.record();
            let written = animator.sample(&anim, now, None);
            record = Some(animator.finish_record());
            paints.push(ms);
            if ms == 35 {
                assert_eq!(written.offset, Some([20.0, 0.0]));
                assert_eq!(animator.take_events(), [AnimEvent::End("done".into())]);
            } else {
                assert!(animator.take_events().is_empty());
            }
        }
        animator.end_frame();
    }
    assert_eq!(paints, [0, 13, 16, 24, 32, 35]);
}

/// A refresh change must reach a retained component before its next paint.
#[test]
fn display_step_updates_replay_and_preserves_an_off_grid_end() {
    let mut slide = node("offset", 0.0, 20.0);
    slide.duration = 0.019;
    slide.end_event = Some("done".into());
    let anim = control(vec![slide], vec![0]);
    let mut animator = Animator::new();
    animator.record_hud_screen();
    animator.sample(&anim, 0.0, None);
    let record = animator.finish_record();
    animator.end_frame();
    animator.set_hud_step_millis(13);
    assert!(animator.replay(&record, 0.008));
    assert!(!animator.replay(&record, 0.013));
    animator.record_hud_screen();
    animator.sample(&anim, 0.013, None);
    let record = animator.finish_record();
    animator.end_frame();
    assert!(animator.replay(&record, 0.018));
    assert!(!animator.replay(&record, 0.019));
    assert_eq!(animator.take_events(), [AnimEvent::End("done".into())]);
}

/// A display faster than the default cadence must see motion move on each of its refreshes.
#[test]
fn a_fast_display_moves_motion_on_every_refresh() {
    let anim = control(vec![node("offset", 0.0, 20.0)], vec![0]);
    for (hz, step) in [(144.0, 6), (240.0, 4)] {
        let mut animator = Animator::new();
        animator.set_hud_step_millis(step);
        let mut last: Option<(AnimationRecord, Written)> = None;
        for refresh in 0..100 {
            let now = f64::from(refresh) / hz;
            if let Some((record, _)) = &last {
                assert!(!animator.replay(record, now), "{hz} Hz held {refresh}");
            }
            animator.record_hud_screen();
            let written = animator.sample(&anim, now, None);
            if let Some((_, before)) = &last {
                assert_ne!(written.offset, before.offset, "{hz} Hz at {refresh}");
            }
            last = Some((animator.finish_record(), written));
            animator.end_frame();
        }
    }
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
    for (now, expected) in [(0.0, 1.0), (0.1, 0.904), (0.103, 0.904), (0.104, 0.896)] {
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

/// A display-clocked HUD ticks even on intervening frames, publishing the accumulated cell
/// on the next refresh. A standalone animator supplies the per-tick reference.
#[test]
fn display_paces_looping_sprite_writes_without_losing_ticks() {
    let mut strip = node("flip_book", 0.0, 0.0);
    strip.frame_count = 23;
    strip.fps = 500.0;
    strip.looping = true;
    let anim = control(
        vec![strip, node("aseprite_flip_book", 0.0, 0.0)],
        vec![0, 1],
    );
    let (mut held, mut fresh) = (Animator::new(), Animator::new());
    held.set_hud_step_millis(13);
    let mut record: Option<AnimationRecord> = None;
    for ms in 0..=104 {
        let now = f64::from(ms) / 1000.0;
        let expected = fresh.sample(&anim, now, None);
        let repeats = record.as_ref().is_some_and(|last| held.replay(last, now));
        assert_eq!(repeats, ms % 13 != 0, "at {ms}");
        if !repeats {
            held.record_hud_screen();
            assert_eq!(held.sample(&anim, now, None), expected);
            record = Some(held.finish_record());
        }
        held.end_frame();
        fresh.end_frame();
    }
}

#[test]
fn hud_tint_replays_until_the_painted_channel_changes() {
    let mut anim = control(vec![node("color", 0.0, 0.01)], vec![0]);
    Arc::make_mut(&mut anim).has_sprite = true;
    let mut animator = Animator::new();
    animator.set_hud_step_millis(13);
    animator.record_hud_screen();
    let first = animator.sample(&anim, 0.0, None);
    let record = animator.finish_record();
    animator.end_frame();
    assert!(animator.replay(&record, 0.013));
    animator.end_frame();
    assert!(!animator.replay(&record, 0.260));
    animator.record_hud_screen();
    let current = animator.sample(&anim, 0.260, None);
    assert_eq!(first.sprite_color().unwrap()[0], 0);
    assert_eq!(current.sprite_color().unwrap()[0], 1);
}

#[test]
fn stationary_hud_motion_keeps_ticking_without_invalidating_each_sample() {
    for kind in ["size", "offset"] {
        let mut still = node(kind, 12.0, 12.0);
        still.end_event = Some("done".into());
        let anim = control(vec![still], vec![0]);
        let mut animator = Animator::new();
        animator.set_hud_step_millis(13);
        animator.record_hud_screen();
        animator.sample_layout(&anim, 0.0, None, &Ready);
        let record = animator.finish_record();
        animator.end_frame();
        for now in [0.013, 0.250, 0.999] {
            assert!(animator.replay(&record, now));
            animator.end_frame();
        }
        assert!(!animator.replay(&record, 1.0));
        assert_eq!(animator.take_events(), [AnimEvent::End("done".into())]);
    }

    // A pixel match at one parent size does not make different expressions constant.
    let mut resize = node("size", 12.0, 12.0);
    resize.from_expr = serde_json::json!([12, 0]);
    resize.to_expr = serde_json::json!(["50%", 0]);
    let anim = control(vec![resize], vec![0]);
    let mut animator = Animator::new();
    animator.record_hud_screen();
    animator.sample_layout(&anim, 0.0, None, &Ready);
    let record = animator.finish_record();
    animator.end_frame();
    assert!(!animator.replay(&record, 0.013));
}

#[test]
fn an_invisible_strip_replays_until_its_parent_fades_in_at_the_current_cell() {
    use crate::{
        emit::{Draw, DrawNode},
        layout::Rect,
    };
    let mut strip = node("flip_book", 0.0, 0.0);
    strip.looping = true;
    strip.frame_count = 8;
    strip.fps = 20.0;
    let mut sprite = control(vec![strip], vec![0]);
    Arc::make_mut(&mut sprite).has_sprite = true;
    let mut wait = node("wait", 0.0, 0.0);
    wait.duration = 0.2;
    wait.next = Some(1);
    let mut parent = control(vec![wait, node("alpha", 0.0, 1.0)], vec![0]);
    Arc::make_mut(&mut parent).key = "/parent".into();
    Arc::make_mut(&mut parent).rest_alpha = 0.0;
    let rect = Rect::new(0., 0., 8., 8.);
    let draw = DrawNode {
        name: "strip".into(),
        key: "/root".into(),
        dest: rect.into(),
        clip: rect.into(),
        draw: Draw::Sprite {
            texture: "strip".into(),
            uv: crate::emit::UvRect::full(),
            slice: None,
            repeat: None,
            color: [255; 4],
            filter: Default::default(),
        },
        layer: 0,
        alpha: 1.0,
        paint_region: None,
        gates: vec![],
        anim: Some(Arc::new(NodeAnim {
            own: Some(sprite.clone()),
            alpha: vec![parent],
            alpha_static: 1.,
            ..Default::default()
        })),
    };
    let mut held = Animator::new();
    let mut fresh = Animator::new();
    held.record_hud_screen();
    assert_eq!(draw.animate(&mut held, 0.0, None, Some(&Ready)).opacity, 0.);
    let record = held.finish_record();
    held.end_frame();
    for now in [0., 0.055, 0.11, 0.165, 0.22] {
        fresh.record_hud_screen();
        let expected = draw.animate(&mut fresh, now, None, Some(&Ready));
        fresh.finish_record();
        if now > 0. && now < 0.2 {
            assert!(held.replay(&record, now));
            held.end_frame();
        } else if now > 0.2 {
            assert!(!held.replay(&record, now));
            held.record_hud_screen();
            let actual = draw.animate(&mut held, now, None, Some(&Ready));
            assert!(actual.opacity > 0.);
            assert_eq!(actual.opacity, expected.opacity);
            assert_eq!(actual.uv, expected.uv);
            assert_eq!(held.sample(&sprite, now, None).flip.unwrap().frame, 4.0);
        }
        fresh.end_frame();
    }
}
