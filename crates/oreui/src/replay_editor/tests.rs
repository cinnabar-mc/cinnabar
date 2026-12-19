use super::*;
use crate::{review_tests::paint, theme::GUI_PIXELS_PER_REM};
use launcher::menu::settings_options::{SettingId, SettingsOptions};
use std::time::Duration;
use ui_engine::text_metrics::TextMetrics;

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

/// The editor's controls at the GUI scale the viewer picks for a window of `size`.
fn hits(editor: &Editor, size: [f32; 2]) -> Vec<(MenuAction, UiRect)> {
    hits_at(editor, size, false)
}

fn hits_at(editor: &Editor, size: [f32; 2], extra_large: bool) -> Vec<(MenuAction, UiRect)> {
    let view = MenuView::new(true, "Test".into());
    let metrics = TextMetrics::for_viewport(
        size.map(|side| side as u32),
        ui::DpiScale::new(1.0).unwrap(),
        None,
    );
    let mut settings = SettingsOptions::default();
    settings.set(
        SettingId::GuiAccessibilityScaling.index(),
        i32::from(extra_large),
    );
    let mut screen = OreUiScreen::default();
    screen.configure_accessibility(&settings);
    let metrics = screen.accessibility_metrics(metrics);
    paint(Default::default(), |canvas| {
        canvas.metrics = metrics;
        canvas.rem = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32 * GUI_PIXELS_PER_REM;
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

fn assert_layout(size: [f32; 2], extra_large: bool) {
    for panel in [None, Some(Panel::Scene), Some(Panel::Export)] {
        let hits = hits_at(&Editor { panel, ..editor() }, size, extra_large);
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

#[test]
fn every_control_stays_on_screen_without_overlapping() {
    let sizes = [
        [320.0, 240.0],
        [400.0, 250.0],
        [1280.0, 720.0],
        [1920.0, 1080.0],
        [720.0, 1280.0],
    ];
    assert_layout(ui::MIN_WINDOW_LOGICAL_SIZE, false);
    for size in sizes {
        assert_layout(size, false);
        assert_layout(size, true);
    }
}

#[test]
fn stacked_transport_controls_sit_in_the_middle_of_the_window() {
    let size = [400.0, 250.0];
    let hits = hits(&editor(), size);
    let bounds = |wanted: EditorAction| {
        let (_, rect) = hits
            .iter()
            .find(|(action, _)| *action == wanted.into())
            .unwrap();
        (rect.min().x(), rect.max().x())
    };
    let before = bounds(EditorAction::JumpToStart).0;
    let after = size[0] - bounds(EditorAction::Faster).1;
    assert!((before - after).abs() < 1.0, "{before} {after}");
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
fn an_open_drawer_takes_the_timelines_place_only_in_short_windows() {
    let timeline = MenuAction::from(EditorAction::Drag(Track::Timeline));
    let shown = |panel, size| {
        hits(&Editor { panel, ..editor() }, size)
            .iter()
            .any(|(action, _)| *action == timeline)
    };
    for panel in [Panel::Scene, Panel::Export] {
        assert!(shown(Some(panel), [1280.0, 720.0]));
        assert!(!shown(Some(panel), ui::MIN_WINDOW_LOGICAL_SIZE));
        let drawer = hits(
            &Editor {
                panel: Some(panel),
                ..editor()
            },
            ui::MIN_WINDOW_LOGICAL_SIZE,
        );
        let toggle = EditorAction::Panel(panel).into();
        assert!(drawer.iter().any(|(action, _)| *action == toggle));
    }
    assert!(shown(None, ui::MIN_WINDOW_LOGICAL_SIZE));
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
