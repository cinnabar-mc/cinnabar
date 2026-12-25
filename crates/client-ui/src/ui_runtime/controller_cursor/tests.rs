use json_ui::{FocusMeta, HitKind, ScrollMetrics};

use super::*;

const SCREEN: [f32; 2] = [200.0, 100.0];
const FRAME: f32 = 1.0 / 60.0;

fn square(x: f64, y: f64, side: f64) -> RectOut {
    RectOut {
        x,
        y,
        w: side,
        h: side,
    }
}

fn region(key: &str, kind: HitKind, rect: RectOut) -> HitRegion {
    HitRegion {
        key: key.into(),
        name: key.into(),
        kind,
        rect,
        clip: RectOut {
            x: 0.0,
            y: 0.0,
            w: f64::from(SCREEN[0]),
            h: f64::from(SCREEN[1]),
        },
        layer: 0,
        order: 0,
        follows_cursor: false,
        pressed: None,
        control_name: None,
        collection_index: None,
        collection: None,
        enabled: true,
        checked: None,
        max_length: None,
        group_index: None,
        radio_index: None,
        renderer: None,
        drag_axes: [false; 2],
        sound: None,
        input: Default::default(),
        focus: None,
        collections: Vec::new(),
        widget: Default::default(),
        modal_root: None,
        transform: None,
        anim: None,
    }
}

fn slot(key: &str, x: f64, y: f64) -> HitRegion {
    HitRegion {
        focus: Some(FocusMeta {
            enabled: true,
            precedence: 0,
            wrap: false,
            magnet: true,
            identifier: String::new(),
            reset_on_focus_lost: false,
            change: Default::default(),
            mapping: Vec::new(),
            containers: Vec::new(),
        }),
        ..region(key, HitKind::Button, square(x, y, 18.0))
    }
}

fn frame(hits: Vec<HitRegion>) -> EngineFrame {
    EngineFrame {
        hits: hits.into(),
        report: Default::default(),
        cancel_target: None,
        origin: [0.0; 2],
        scale: 1.0,
        panel: None,
        edit_texts: Vec::new(),
        top: Vec::new(),
    }
}

/// Three slots in a row, centred on 49, 67 and 85.
fn row() -> EngineFrame {
    frame(vec![
        slot("a", 40.0, 40.0),
        slot("b", 58.0, 40.0),
        slot("c", 76.0, 40.0),
    ])
}

fn cursor(at: [f32; 2]) -> ControllerCursor {
    let mut cursor = ControllerCursor::default();
    cursor.take(at);
    cursor
}

fn push(cursor: &mut ControllerCursor, frame: &EngineFrame, stick: [f32; 2], frames: usize) {
    for _ in 0..frames {
        cursor.steer(Some(frame), SCREEN, stick, FRAME);
    }
    cursor.steer(Some(frame), SCREEN, [0.0; 2], FRAME);
}

#[test]
fn the_stick_steers_up_and_stays_on_the_screen() {
    let open = frame(Vec::new());
    let mut cursor = cursor([100.0, 50.0]);
    for _ in 0..10 {
        cursor.steer(Some(&open), SCREEN, [0.0, 1.0], FRAME);
    }
    let [x, y] = cursor.position().unwrap();
    assert_eq!(x, 100.0);
    assert!(y < 50.0);
    for _ in 0..240 {
        cursor.steer(Some(&open), SCREEN, [1.0, 1.0], FRAME);
    }
    assert_eq!(cursor.position(), Some([SCREEN[0], 0.0]));
}

#[test]
fn a_push_moves_the_cursor_from_its_first_frame() {
    let mut cursor = cursor([100.0, 50.0]);
    cursor.steer(None, SCREEN, [1.0, 0.0], 0.1);
    let [x, _] = cursor.position().unwrap();
    assert!((x - 105.2).abs() < 1e-3, "{x}");
}

#[test]
fn a_half_pushed_stick_moves_a_quarter_as_far() {
    let travelled = |stick| {
        let mut cursor = cursor([0.0, 50.0]);
        for _ in 0..20 {
            cursor.steer(None, [1000.0, 100.0], [stick, 0.0], FRAME);
        }
        cursor.position().unwrap()[0]
    };
    assert!((travelled(0.5) / travelled(1.0) - 0.25).abs() < 1e-3);
}

#[test]
fn letting_go_over_a_slot_centres_the_cursor_on_it() {
    let frame = row();
    let mut cursor = cursor([64.0, 90.0]);
    let mut frames = 0;
    while cursor.position().unwrap()[1] > 54.0 {
        cursor.steer(Some(&frame), SCREEN, [0.0, 1.0], FRAME);
        frames += 1;
        assert!(frames < 120);
    }
    cursor.steer(Some(&frame), SCREEN, [0.0; 2], FRAME);
    assert_eq!(cursor.position(), Some([67.0, 49.0]));
}

#[test]
fn a_flick_steps_one_slot() {
    let frame = row();
    let mut cursor = cursor([49.0, 49.0]);
    push(&mut cursor, &frame, [1.0, 0.1], 4);
    assert_eq!(cursor.position(), Some([67.0, 49.0]));
    push(&mut cursor, &frame, [-1.0, 0.1], 4);
    assert_eq!(cursor.position(), Some([49.0, 49.0]));
}

#[test]
fn a_slow_nudge_inside_a_slot_returns_to_its_centre() {
    let frame = row();
    let mut cursor = cursor([49.0, 49.0]);
    push(&mut cursor, &frame, [0.2, 0.0], 40);
    assert_eq!(cursor.position(), Some([49.0, 49.0]));
}

#[test]
fn the_dpad_steps_between_slots_and_from_open_space() {
    let frame = row();
    let mut on_slot = cursor([44.0, 44.0]);
    on_slot.step(&frame, FocusDirection::Right);
    assert_eq!(on_slot.position(), Some([67.0, 49.0]));
    on_slot.step(&frame, FocusDirection::Right);
    on_slot.step(&frame, FocusDirection::Right);
    assert_eq!(on_slot.position(), Some([85.0, 49.0]));

    let mut off_slot = cursor([67.0, 90.0]);
    off_slot.step(&frame, FocusDirection::Up);
    assert_eq!(off_slot.position(), Some([67.0, 49.0]));
}

#[test]
fn the_right_stick_scrolls_the_list_under_the_cursor() {
    let list = region("list", HitKind::ScrollView, square(0.0, 0.0, 90.0));
    let mut frame = frame(vec![list]);
    frame.report.scrolls.insert(
        "list".into(),
        ScrollMetrics {
            content: 300.0,
            viewport: 90.0,
            viewport_rect: Some([0.0, 0.0, 90.0, 90.0]),
            speed: 10.0,
            ..Default::default()
        },
    );
    let over = cursor([45.0, 45.0]);
    let mut offsets = BTreeMap::new();
    let (key, down) = over.scroll(&frame, &offsets, -1.0, 0.1).unwrap();
    assert_eq!(key, "list");
    assert!((down - 20.0).abs() < 1e-3);
    offsets.insert(key, down);
    let (_, up) = over.scroll(&frame, &offsets, 1.0, 1.0).unwrap();
    assert_eq!(up, 0.0);

    let beside = cursor([150.0, 45.0]);
    assert_eq!(beside.scroll(&frame, &offsets, -1.0, 0.1), None);
}

#[test]
fn a_replaced_window_ends_the_push_and_keeps_the_cursor() {
    let frame = row();
    let mut state = crate::ui_runtime::screen_state::ScreenState::default();
    state.controller.take([49.0, 49.0]);
    for _ in 0..4 {
        state
            .controller
            .steer(Some(&frame), SCREEN, [1.0, 0.0], FRAME);
    }
    let pushed = state.controller.position();
    state.observe_window(Some(1));
    state
        .controller
        .steer(Some(&frame), SCREEN, [0.0; 2], FRAME);
    assert_eq!(state.controller.position(), pushed);
}

#[test]
fn moving_the_mouse_takes_the_screen_back() {
    let mut cursor = ControllerCursor::default();
    assert!(cursor.observe_mouse(Some([5.0, 5.0])));
    cursor.take([10.0, 10.0]);
    assert!(!cursor.observe_mouse(Some([5.0, 5.0])));
    assert!(cursor.position().is_some());
    cursor.observe_mouse(None);
    assert!(cursor.position().is_some());
    cursor.observe_mouse(Some([6.0, 5.0]));
    assert_eq!(cursor.position(), None);
}
