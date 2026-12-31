use super::*;
use crate::{review_tests::paint, test_support::solids};
use launcher::menu::{
    MenuView,
    settings_options::{FRAME_RATE_UNLIMITED, SETTINGS_OPTIONS, SettingKind},
};
use std::{collections::HashMap, sync::Arc};

/// One setting's drawn row.
struct Row {
    hits: Vec<(MenuAction, ui::UiRect)>,
    track: ui::UiRect,
    text: String,
    nodes: Vec<ui::UiNode>,
}

fn row(view: &MenuView, id: SettingId, width: f32) -> Row {
    let mut track = None;
    let translate = |key: &str| {
        (key == "options.msaa.description")
            .then(|| "How smooth the edges of blocks and other shapes look while you play.".into())
    };
    let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
        let mut content = Content {
            canvas,
            view,
            span: [100.0, 100.0 + width],
            column_width: width,
            y: 100.0,
            translate: &translate,
            nested: false,
        };
        content.option(id).unwrap();
        track = content
            .canvas
            .slider_tracks
            .first()
            .map(|(_, track, _)| *track);
    });
    let text = nodes
        .iter()
        .filter_map(|node| match node.visual() {
            ui::UiVisual::Text { layout, .. } => Some(
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .filter(|glyph| !glyph.is_whitespace())
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect();
    Row {
        hits,
        track: track.expect("a slider"),
        text,
        nodes,
    }
}

fn set(view: &mut MenuView, id: SettingId, value: i32) {
    Arc::make_mut(&mut view.settings_options).set(id.index(), value);
}

/// Every slider's value can be typed, and its readout stays clear of the rail below it.
#[test]
fn every_slider_offers_a_readout_above_its_rail() {
    let mut view = MenuView::new(true, "Player".into());
    view.touch_available = true;
    set(&mut view, SettingId::FullKeyboardGameplay, 1);
    let sliders = SETTINGS_OPTIONS
        .iter()
        .filter(|option| matches!(option.kind, SettingKind::Slider))
        .map(|option| option.id)
        .chain([SettingId::GuiScale]);
    for id in sliders {
        for width in [240.0, 800.0] {
            let row = row(&view, id, width);
            let action = MenuAction::SettingsValue(id);
            let mut readouts = row.hits.iter().filter(|(hit, _)| *hit == action);
            let (_, bounds) = readouts.next().unwrap_or_else(|| panic!("{id:?}"));
            assert!(readouts.next().is_none(), "{id:?}");
            assert!(bounds.max().y() <= row.track.min().y(), "{id:?} at {width}");
            assert!(bounds.min().x() >= 100.0, "{id:?} at {width}");
        }
    }
}

/// The Render Distance rail once drew 249 marks, which ran together into a solid bar.
#[test]
fn render_distance_draws_few_marks_and_keeps_every_stop() {
    let id = SettingId::RenderDistance;
    let row = row(&MenuView::new(true, "Player".into()), id, 800.0);
    let stops = row
        .hits
        .iter()
        .filter(|(action, _)| matches!(action, MenuAction::SettingsOption(..)))
        .count();
    let option = id.definition();
    assert_eq!(stops, (option.min..=option.max).count());
    let [top, bottom] = [row.track.min().y(), row.track.max().y()];
    let marks = solids(&row.nodes)
        .iter()
        .filter(|([left, above, right, below], color)| {
            *color == theme::BORDER && right - left < 3.0 && *above > top && *below < bottom
        })
        .count();
    assert_eq!(marks, 7);
}

/// While typing, the readout shows the draft with its unit and the row shows the range.
#[test]
fn typing_shows_the_draft_its_unit_and_the_range() {
    let id = SettingId::MaxFramerate;
    let mut view = MenuView::new(true, "Player".into());
    set(&mut view, id, 144);
    let resting = row(&view, id, 800.0);
    assert!(resting.text.contains("144FPS"), "{}", resting.text);
    assert!(!resting.text.contains("Enteranumber"), "{}", resting.text);
    view.field = Some(MenuField::SettingValue(id));
    view.setting_value = "100".into();
    let typing = row(&view, id, 800.0);
    assert!(typing.text.contains("100FPS"), "{}", typing.text);
    assert!(!typing.text.contains("144"), "{}", typing.text);
    assert!(
        typing.text.contains("Enteranumberfrom1to480."),
        "{}",
        typing.text
    );
    assert_eq!(
        typing.track, resting.track,
        "opening the readout moves the rail"
    );
    for (locale, unit) in [("fr_FR", "100IPS"), ("en_US", "100FPS")] {
        Arc::make_mut(&mut view.settings_options).set_language(locale);
        assert!(row(&view, id, 800.0).text.contains(unit), "{locale}");
    }
}

/// A longer value once wrapped the help text and moved the rail away from the pointer. The
/// longest is Unlimited at one end of the frame rate, but Off at the other end of MSAA.
#[test]
fn no_value_moves_the_rail_while_it_is_dragged() {
    let mut view = MenuView::new(true, "Player".into());
    for (id, values) in [
        (SettingId::MaxFramerate, [60, FRAME_RATE_UNLIMITED]),
        (SettingId::Msaa, [1, 8]),
    ] {
        for width in (240..=800).step_by(4) {
            let [first, last] = values.map(|value| {
                set(&mut view, id, value);
                row(&view, id, width as f32).track
            });
            assert_eq!(first, last, "{id:?} at {width}");
        }
    }
}

/// Focus on a typed value between two stops must still outline the slider.
#[test]
fn a_value_between_stops_keeps_its_focus_and_place() {
    let id = SettingId::MaxFramerate;
    let mut view = MenuView::new(true, "Player".into());
    set(&mut view, id, 100);
    let action = MenuAction::SettingsOption(id.index() as u16, 100);
    view.focused_action = Some(action);
    let mut thumb = None;
    let (_, _, nodes) = paint(HashMap::new(), |canvas| {
        canvas.capture_focus = true;
        let mut content = Content {
            canvas,
            view: &view,
            span: [100.0, 900.0],
            column_width: 800.0,
            y: 100.0,
            translate: &|_| None,
            nested: false,
        };
        content.option(id).unwrap();
        assert!(
            content
                .canvas
                .focus_targets
                .iter()
                .any(|target| target.action == action)
        );
        thumb = content.canvas.slider_tracks[0].2;
    });
    let [left, right] = [60, 120].map(|cap| {
        let mut view = view.clone();
        set(&mut view, id, cap);
        let mut at = None;
        paint(HashMap::new(), |canvas| {
            let mut content = Content {
                canvas,
                view: &view,
                span: [100.0, 900.0],
                column_width: 800.0,
                y: 100.0,
                translate: &|_| None,
                nested: false,
            };
            content.option(id).unwrap();
            at = content.canvas.slider_tracks[0].2;
        });
        at.unwrap().min().x()
    });
    let at = thumb.unwrap().min().x();
    assert!(left < at && at < right, "{left} < {at} < {right}");
    assert!(
        solids(&nodes)
            .iter()
            .any(|(_, color)| *color == theme::OUTLINE),
        "the focused thumb is outlined"
    );
}
