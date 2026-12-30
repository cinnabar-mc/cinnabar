use super::*;
use crate::review_tests::paint;
use launcher::menu::{MenuView, settings_options::SETTINGS_OPTIONS};
use std::{collections::HashMap, sync::Arc};
use ui::UiVisual;

use launcher::menu::settings_options::SettingId;

/// Every painted text with its spaces removed, and its bounds.
fn texts(nodes: &[ui::UiNode]) -> Vec<(String, ui::UiRect)> {
    nodes
        .iter()
        .filter_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some((
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .filter(|codepoint| *codepoint != ' ')
                    .collect(),
                node.bounds(),
            )),
            _ => None,
        })
        .collect()
}

/// Names must stay on one line inside their cells, wrapping to more rows on narrow panels.
#[test]
fn preset_choices_precede_video_controls_and_fit_narrow_and_wide_panels() {
    // Conversion to layout units may round each edge.
    const ROUNDING: f32 = 0.1;
    for (width, single_row) in [(300.0, false), (500.0, false), (900.0, true)] {
        let view = MenuView::new(true, "Player".into());
        let mut widest = 0.0_f32;
        let (_, hits, _) =
            paint(HashMap::new(), |canvas| {
                canvas.capture_focus = true;
                for preset in VideoPreset::ALL {
                    widest = widest.max(widgets::choice_min_width(canvas, preset.label()).unwrap());
                }
                let mut content = Content {
                    canvas,
                    view: &view,
                    span: [100.0, 100.0 + width],
                    column_width: width,
                    y: 100.0,
                    translate: &|_| None,
                    nested: false,
                };
                super::super::sections::draw(
                    &mut content,
                    launcher::menu::settings_sections::SettingSection::Video,
                )
                .unwrap();
                for preset in VideoPreset::ALL {
                    assert!(content.canvas.focus_targets.iter().any(|target| {
                        target.action == MenuAction::SettingsVideoPreset(preset)
                    }));
                }
            });
        let first_option = hits
            .iter()
            .find_map(|(action, bounds)| {
                matches!(action, MenuAction::SettingsOption(..)).then_some(*bounds)
            })
            .unwrap();
        let cells = VideoPreset::ALL.map(|preset| {
            let action = MenuAction::SettingsVideoPreset(preset);
            let mut found = hits.iter().filter(|(candidate, _)| *candidate == action);
            let bounds = found.next().unwrap().1;
            assert!(found.next().is_none());
            bounds
        });
        for bounds in cells {
            assert!(bounds.min().x() >= 100.0 && bounds.max().x() <= 100.0 + width);
            assert!(bounds.max().y() < first_option.min().y());
            assert!(bounds.max().x() - bounds.min().x() + ROUNDING >= widest);
        }
        let mut rows = 1;
        for pair in cells.windows(2) {
            let [previous, next] = [pair[0], pair[1]];
            if next.min().y() > previous.min().y() {
                rows += 1;
                assert!(next.min().y() + ROUNDING >= previous.max().y());
                assert_eq!(next.min().x(), cells[0].min().x());
            } else {
                assert!(next.min().x() <= previous.max().x());
                assert!(next.max().x() > previous.max().x());
            }
        }
        assert_eq!(rows == 1, single_row, "{rows} rows at {width}");
    }
}

/// The tier always shows; without an adapter name it must not claim detected hardware.
#[test]
fn detected_hardware_is_named_below_the_preset_help() {
    for (tier, adapter, expected) in [
        (
            HardwareTier::High,
            Some("Apple M4 Max"),
            "Detected hardware: High tier — Apple M4 Max",
        ),
        (
            HardwareTier::Mid,
            None,
            "Hardware tier: Mid. Ultra may run slowly on this device.",
        ),
        (
            HardwareTier::Low,
            Some("Old GPU"),
            "Detected hardware: Low tier — Old GPU. Ultra may run slowly on this device.",
        ),
    ] {
        let mut view = MenuView::new(true, "Player".into());
        Arc::make_mut(&mut view.settings_options).set_detected_hardware(DetectedHardware {
            tier,
            adapter: adapter.map(str::to_owned),
        });
        for width in [300.0, 900.0] {
            let mut row_bottom = 0.0;
            let (_, _, nodes) = paint(HashMap::new(), |canvas| {
                let mut content = Content {
                    canvas,
                    view: &view,
                    span: [100.0, 100.0 + width],
                    column_width: width,
                    y: 100.0,
                    translate: &|_| None,
                    nested: false,
                };
                draw(&mut content).unwrap();
                row_bottom = content.y;
            });
            let texts = texts(&nodes);
            let find = |start: &str| {
                texts
                    .iter()
                    .find(|(text, _)| text.starts_with(start))
                    .unwrap_or_else(|| panic!("missing {start} in {texts:?}"))
            };
            let expected = expected.replace(' ', "");
            let (caption, bounds) = find(&expected);
            assert_eq!(*caption, expected);
            let help = find("Chooseagraphicspreset.").1;
            assert!(bounds.min().y() >= help.max().y());
            assert!(bounds.max().y() <= row_bottom);
        }
    }
}

/// The advice is joined to the hardware line, which the shared label resolver never sees.
#[test]
fn french_players_read_the_ultra_advice_in_french() {
    let mut view = MenuView::new(true, "Player".into());
    let options = Arc::make_mut(&mut view.settings_options);
    options.set_language("fr_FR");
    options.set_detected_hardware(DetectedHardware {
        tier: HardwareTier::Low,
        adapter: None,
    });
    let (_, _, nodes) = paint(HashMap::new(), |canvas| {
        let mut content = Content {
            canvas,
            view: &view,
            span: [100.0, 900.0],
            column_width: 800.0,
            y: 100.0,
            translate: &|_| None,
            nested: false,
        };
        draw(&mut content).unwrap();
    });
    let painted: String = texts(&nodes).into_iter().map(|(text, _)| text).collect();
    assert!(painted.contains("surcetappareil."), "{painted}");
    assert!(!painted.contains("Ultramayrunslowly"), "{painted}");
}

#[test]
fn selection_caption_is_derived_and_description_stays_below_the_choices() {
    let mut view = MenuView::new(true, "Player".into());
    for selected in VideoPreset::ALL.into_iter().map(Some).chain([None]) {
        let settings = Arc::make_mut(&mut view.settings_options);
        settings.apply_video_preset(selected.unwrap_or(VideoPreset::Balanced));
        if selected.is_none() {
            let index = SETTINGS_OPTIONS
                .iter()
                .position(|option| option.id == SettingId::SmoothLighting)
                .unwrap();
            settings.set(index, SETTINGS_OPTIONS[index].min);
        }
        let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
            let mut content = Content {
                canvas,
                view: &view,
                span: [100.0, 900.0],
                column_width: 800.0,
                y: 100.0,
                translate: &|_| None,
                nested: false,
            };
            draw(&mut content).unwrap();
        });
        let texts = texts(&nodes);
        let labels: String = texts.iter().map(|(text, _)| text.as_str()).collect();
        let caption = format!(
            "Video preset: {}",
            selected.map_or("Custom", VideoPreset::label)
        )
        .replace(' ', "");
        assert!(labels.contains(&caption));
        assert!(labels.contains("Balancedisthedefault.ChangestopresetsettingsshowCustom."));
        for preset in VideoPreset::ALL {
            assert!(labels.contains(&preset.label().replace(' ', "")));
        }
        let bottom = hits
            .iter()
            .map(|(_, bounds)| bounds.max().y())
            .fold(0.0_f32, f32::max);
        let (_, description) = texts
            .iter()
            .find(|(text, _)| text.starts_with("Chooseagraphicspreset."))
            .expect("the preset control explains Custom");
        assert!(description.min().y() >= bottom);
    }
}

/// Leaving Ultra by dragging Render Distance once removed a note above the slider being dragged.
#[test]
fn leaving_ultra_never_moves_the_render_distance_slider() {
    let id = SettingId::RenderDistance;
    for tier in [HardwareTier::Low, HardwareTier::Mid, HardwareTier::High] {
        let mut view = MenuView::new(true, "Player".into());
        let options = Arc::make_mut(&mut view.settings_options);
        options.set_detected_hardware(DetectedHardware {
            tier,
            adapter: None,
        });
        options.set_render_distance_defaults(ui::RenderDistanceDefaults {
            recommended: 10,
            native_maximum: 51,
        });
        options.apply_video_preset(VideoPreset::Ultra);
        let track = |view: &MenuView| {
            let mut track = None;
            paint(HashMap::new(), |canvas| {
                let mut content = Content {
                    canvas,
                    view,
                    span: [100.0, 900.0],
                    column_width: 800.0,
                    y: 100.0,
                    translate: &|_| None,
                    nested: false,
                };
                super::super::sections::draw(
                    &mut content,
                    launcher::menu::settings_sections::SettingSection::Video,
                )
                .unwrap();
                track = content
                    .canvas
                    .slider_tracks
                    .iter()
                    .find_map(|(action, track, _)| {
                        matches!(action, MenuAction::SettingsOption(row, _)
                            if usize::from(*row) == id.index())
                        .then_some(*track)
                    });
            });
            track.expect("the Overview tab shows Render Distance")
        };
        let before = track(&view);
        let options = Arc::make_mut(&mut view.settings_options);
        options.set(id.index(), options.value(id) - 1);
        assert_eq!(options.video_preset(), None);
        assert_eq!(track(&view), before, "{tier:?}");
    }
}
