use super::*;
use crate::review_tests::paint;
use std::time::Duration;

fn editor() -> Editor {
    Editor {
        at: Duration::from_secs(10),
        length: Duration::from_secs(30),
        playing: false,
        speed: 1.0,
        camera: Camera::Path,
        keyframes: vec![Duration::from_secs(5)],
        time_of_day: 0.25,
        raining: false,
        shader: Some(true),
        can_export: true,
        exporting: false,
        panel: None,
        message: None,
    }
}

fn hits(editor: &Editor, size: [f32; 2]) -> Vec<(MenuAction, UiRect)> {
    let view = MenuView::new(true, "Test".into());
    paint(Default::default(), |canvas| {
        draw(canvas, &view, editor, size).unwrap();
    })
    .1
}

fn inside(rect: &UiRect, [width, height]: [f32; 2]) -> bool {
    rect.min().x() >= 0.0
        && rect.min().y() >= 0.0
        && rect.max().x() <= width
        && rect.max().y() <= height
}

fn overlaps(a: &UiRect, b: &UiRect) -> bool {
    a.min().x() < b.max().x()
        && b.min().x() < a.max().x()
        && a.min().y() < b.max().y()
        && b.min().y() < a.max().y()
}

#[test]
fn every_control_stays_on_screen_without_overlapping() {
    for size in [[1280.0, 720.0], [1920.0, 1080.0], [720.0, 1280.0]] {
        for panel in [None, Some(Panel::Scene), Some(Panel::Export)] {
            let hits = hits(&Editor { panel, ..editor() }, size);
            for (index, (action, rect)) in hits.iter().enumerate() {
                assert!(inside(rect, size), "{action:?} leaves {size:?}");
                for (other, against) in &hits[index + 1..] {
                    assert!(
                        !overlaps(rect, against),
                        "{action:?} overlaps {other:?} at {size:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn drawers_offer_the_scene_and_both_video_shapes() {
    let offered = |editor: &Editor| -> Vec<MenuAction> {
        hits(editor, [1280.0, 720.0])
            .into_iter()
            .map(|(action, _)| action)
            .collect()
    };
    let scene = offered(&Editor {
        panel: Some(Panel::Scene),
        ..editor()
    });
    for action in [
        EditorAction::Drag(Track::TimeOfDay),
        EditorAction::Rain(true),
        EditorAction::ToggleShader,
    ] {
        assert!(scene.contains(&action.into()), "{action:?}");
    }
    let export = offered(&Editor {
        panel: Some(Panel::Export),
        ..editor()
    });
    for format in [VideoFormat::Landscape, VideoFormat::Portrait] {
        assert!(export.contains(&EditorAction::Export(format).into()));
    }
    let unsupported = offered(&Editor {
        can_export: false,
        ..editor()
    });
    assert!(!unsupported.contains(&EditorAction::Panel(Panel::Export).into()));
}

#[test]
fn exporting_leaves_no_controls_to_press() {
    let exporting = Editor {
        exporting: true,
        ..editor()
    };
    assert!(hits(&exporting, [1280.0, 720.0]).is_empty());
}

#[test]
fn time_of_day_counts_from_sunrise() {
    assert_eq!(time_label(0.0), "06:00");
    assert_eq!(time_label(0.25), "12:00");
    assert_eq!(time_label(0.75), "00:00");
}
