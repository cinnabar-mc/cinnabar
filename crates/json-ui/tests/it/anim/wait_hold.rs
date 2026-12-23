//! A recorded paint repeats while its animations only wait, and runs again as the first wait ends.

use std::cell::Cell;
use std::ops::RangeInclusive;

use json_ui::AnimationRecord;

use super::*;

/// `nodes` painted as a retained screen does, repeating the last paint while it holds, beside an
/// animator that paints every frame. The clock starts at one second.
struct Screen {
    nodes: Vec<DrawNode>,
    animator: Animator,
    every_frame: Animator,
    last: Option<(AnimationRecord, Vec<Animated>)>,
    /// Milliseconds since the first frame at which the screen painted.
    painted: Vec<u32>,
}

fn paint(nodes: &[DrawNode], animator: &mut Animator, now: f64) -> Vec<Animated> {
    nodes
        .iter()
        .map(|node| node.animate(animator, now, None, Some(&Strip)))
        .collect()
}

impl Screen {
    fn new(body: &str) -> Self {
        Self {
            nodes: draws(body, "root"),
            animator: Animator::new(),
            every_frame: Animator::new(),
            last: None,
            painted: Vec::new(),
        }
    }

    /// Shows the frame `ms` in and checks it draws what painting every frame does.
    fn frame(&mut self, ms: u32) -> &[Animated] {
        let now = f64::from(1_000 + ms) / 1_000.0;
        let animator = &mut self.animator;
        let holds = self
            .last
            .as_ref()
            .is_some_and(|(record, _)| animator.can_replay(record) && animator.replay(record, now));
        if !holds {
            animator.record();
            let drawn = paint(&self.nodes, animator, now);
            self.last = Some((animator.finish_record(), drawn));
            self.painted.push(ms);
        }
        let every_frame = paint(&self.nodes, &mut self.every_frame, now);
        self.animator.end_frame();
        self.every_frame.end_frame();
        let drawn = &self.last.as_ref().unwrap().1;
        // A paint that ends a wait still draws the control it destroys and hides it a frame later;
        // a repeat ends the wait before painting, so it hides the control at once.
        if !drawn.iter().any(|drawn| drawn.hidden) {
            assert_eq!(drawn, &every_frame, "at {ms} ms");
        }
        drawn
    }

    /// Shows a frame every millisecond of `span`.
    fn run(&mut self, span: RangeInclusive<u32>) {
        for ms in span {
            self.frame(ms);
        }
    }

    /// Whether the last paint holds until `ms` in, give or take the end's rounding slack.
    fn holds_until(&self, ms: u32) -> bool {
        let end = f64::from(1_000 + ms) / 1_000.0;
        self.held()
            .is_some_and(|until| until <= end && end - until < 1e-4)
    }

    fn held(&self) -> Option<f64> {
        self.animator.holds_until(&self.last.as_ref().unwrap().0)
    }
}

/// `parts` in order.
fn frames(parts: &[RangeInclusive<u32>]) -> Vec<u32> {
    parts.iter().cloned().flatten().collect()
}

/// An image child of `root` running `anims`.
fn image(name: &str, anims: &str) -> String {
    format!(
        r#"{{ "{name}": {{ "type": "image", "texture": "textures/ui/test", "size": [10, 10],
            "anims": [{anims}] }} }}"#
    )
}

/// `animations`, and a root panel holding `images`.
fn body(animations: &str, images: &[String]) -> String {
    format!(
        r#"{animations}, "root": {{ "type": "panel", "size": [50, 50], "controls": [{}] }}"#,
        images.join(", ")
    )
}

const FADE: &str = r#""fade": { "anim_type": "alpha", "from": 1, "to": 0, "duration": 1 },
    "dim": { "anim_type": "alpha", "from": 1, "to": 0.5, "duration": 0 }"#;

fn wait(name: &str, seconds: f64, next: &str) -> String {
    format!(
        r#""{name}": {{ "anim_type": "wait", "duration": {seconds}, "next": "@audit.{next}" }}"#
    )
}

// Ten seconds of 1 ms frames would drift a wait timed in `f32` off its last frame.
#[test]
fn a_wait_repeats_until_the_exact_frame_its_fade_starts() {
    for seconds in [2, 10] {
        let animations = format!("{FADE}, {}", wait("stay", f64::from(seconds), "fade"));
        let mut screen = Screen::new(&body(&animations, &[image("text", r#""@audit.stay""#)]));
        let end = seconds * 1_000;
        screen.frame(0);
        assert!(screen.holds_until(end));
        screen.run(1..=end - 1);
        assert!(screen.holds_until(end), "repeats keep the same end");
        screen.run(end..=end + 500);
        assert_eq!(screen.held(), None, "a fade changes every frame");
        screen.run(end + 501..=end + 2_000);
        assert_eq!(screen.held(), Some(f64::INFINITY));
        assert_eq!(screen.painted, frames(&[0..=0, end..=end + 1_000]));
    }
}

#[test]
fn a_wait_that_destroys_its_control_hides_it_on_the_frame_it_ends() {
    let gone = r#""gone": { "anim_type": "wait", "duration": 1, "destroy_at_end": "root" }"#;
    let images = [image("text", r#""@audit.gone""#), image("still", "")];
    let mut screen = Screen::new(&body(gone, &images));
    for ms in 0..=1_500 {
        let hidden = screen.frame(ms).iter().all(|drawn| drawn.hidden);
        assert_eq!(hidden, ms >= 1_000, "at {ms} ms");
    }
    assert_eq!(screen.painted, [0, 1_000]);
    assert_eq!(
        screen.animator.take_events(),
        [AnimEvent::Destroy("/root".into())]
    );
}

#[test]
fn concurrent_waits_wake_at_each_end_in_turn() {
    let animations = [
        FADE.to_owned(),
        wait("long", 2.0, "dim"),
        wait("short", 0.5, "dim"),
    ]
    .join(", ");
    let (long, short) = (r#""@audit.long""#, r#""@audit.short""#);
    for images in [
        vec![image("a", long), image("b", short)],
        vec![image("both", &format!("{long}, {short}"))],
    ] {
        let mut screen = Screen::new(&body(&animations, &images));
        screen.frame(0);
        assert!(screen.holds_until(500));
        screen.run(1..=500);
        assert!(screen.holds_until(2_000));
        screen.run(501..=2_500);
        assert_eq!(screen.painted, [0, 500, 2_000]);
    }
}

#[test]
fn a_running_animation_beside_a_wait_paints_every_frame_until_it_ends() {
    let animations = format!("{FADE}, {}", wait("stay", 2.0, "dim"));
    let (stay, fade) = (r#""@audit.stay""#, r#""@audit.fade""#);
    for images in [
        vec![image("a", stay), image("b", fade)],
        vec![image("both", &format!("{stay}, {fade}"))],
    ] {
        let mut screen = Screen::new(&body(&animations, &images));
        screen.run(0..=2_500);
        assert_eq!(screen.painted, frames(&[0..=1_000, 2_000..=2_000]));
    }
}

#[test]
fn an_event_played_during_a_wait_paints_from_the_next_frame() {
    let animations = format!(
        r#"{FADE}, {}, "played": {{ "anim_type": "alpha", "from": 1, "to": 0, "duration": 1,
            "play_event": "button.play" }}"#,
        wait("stay", 2.0, "dim")
    );
    let images = [
        image("a", r#""@audit.stay""#),
        image("b", r#""@audit.played""#),
    ];
    let mut screen = Screen::new(&body(&animations, &images));
    screen.run(0..=500);
    screen.animator.fire("button.play");
    screen.every_frame.fire("button.play");
    assert_eq!(screen.held(), None);
    screen.run(501..=2_500);
    let expected = frames(&[0..=0, 501..=1_500, 2_000..=2_000]);
    assert_eq!(screen.painted, expected);
}

/// Artwork that loads when told to.
struct Loading(Cell<bool>);
impl TextureSource for Loading {
    fn texture(&self, _: &str) -> Option<TextureMeta> {
        Some(TextureMeta::plain([16.0, 16.0]))
    }

    fn loading(&self, _: &str) -> bool {
        self.0.get()
    }
}

// Only a paint sees its texture load, so a wait that has not started must not hold one.
#[test]
fn a_wait_for_a_loading_texture_does_not_hold() {
    let nodes = draws(
        r#""stay": { "anim_type": "wait", "duration": 1, "wait_until_rendered_to_play": true },
        "root": { "type": "image", "texture": "textures/ui/test", "size": [10, 10],
            "anims": ["@audit.stay"] }"#,
        "root",
    );
    let art = Loading(Cell::new(true));
    let mut animator = Animator::new();
    for (now, loading) in [(0.0, true), (5.0, true), (6.0, false)] {
        art.0.set(loading);
        animator.record();
        nodes[0].animate(&mut animator, now, None, Some(&art));
        let record = animator.finish_record();
        let until = animator.holds_until(&record);
        assert_eq!(until.is_none(), loading, "at {now}");
        assert!(until.is_none_or(|until| (until - 7.0).abs() < 1e-4));
        animator.end_frame();
    }
}
