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
