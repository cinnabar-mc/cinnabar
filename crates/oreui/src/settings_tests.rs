//! Settings layout, scrolling and editing drawn without the menu adapter.

use super::*;
use crate::test_support::{centre, option_index, settings_view};
use launcher::menu::settings_options::layout::VideoTab;
use launcher::menu::settings_options::{SETTINGS_OPTIONS, SettingKind};
use launcher::menu::{MenuAction, MenuView};
use std::collections::HashMap;
use ui_engine::menu_scroll::MenuScrolls;
use ui_engine::scroll::ScrollArea;
use ui_engine::test_support::fixture_font;

struct Frame {
    areas: Vec<ScrollArea>,
    hits: Vec<(MenuAction, UiRect)>,
}

fn paint(view: &MenuView, size: [f32; 2], offsets: HashMap<String, f32>) -> Frame {
    let (areas, hits, _) = super::review_tests::paint(offsets, |canvas| {
        settings::draw(canvas, view, size, &|_| None, None, &mut Default::default()).unwrap();
    });
    Frame { areas, hits }
}

fn panel(frame: &Frame, sidebar: bool) -> &ScrollArea {
    let compare = |left: &&ScrollArea, right: &&ScrollArea| {
        left.viewport.min().x().total_cmp(&right.viewport.min().x())
    };
    let area = if sidebar {
        frame.areas.iter().min_by(compare)
    } else {
        frame.areas.iter().max_by(compare)
    };
    area.expect("settings needs separate sidebar and content scroll views")
}

fn hit(hits: &[(MenuAction, UiRect)], point: UiPoint) -> Option<MenuAction> {
    hits.iter()
        .rev()
        .find_map(|(action, bounds)| bounds.contains(point).then_some(*action))
}

#[test]
fn native_video_settings_exposes_smaa_and_supported_msaa_stops_together() {
    use launcher::menu::settings_options::SMAA_OPTION;
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Graphics;
    Arc::make_mut(&mut view.settings_options)
        .set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts([1, 4]));
    let index = |name| {
        SETTINGS_OPTIONS
            .iter()
            .position(|option| option.name == name)
            .unwrap() as u16
    };
    let size = [1280.0, 720.0];
    let mut frame = paint(&view, size, HashMap::new());
    let mut scrolls = MenuScrolls::<MenuAction>::default();
    for _ in 0..64 {
        let viewport = panel(&frame, false).viewport;
        let revealed = [
            MenuAction::SettingsOption(index("msaa"), 1),
            MenuAction::SettingsOption(index("msaa"), 4),
            MenuAction::SettingsOption(index(SMAA_OPTION.name), ui::SmaaMode::Off as i32),
            MenuAction::SettingsOption(index(SMAA_OPTION.name), ui::SmaaMode::Smaa as i32),
        ]
        .into_iter()
        .all(|desired| {
            frame
                .hits
                .iter()
                .any(|(action, bounds)| *action == desired && contains(viewport, *bounds))
        });
        if revealed {
            break;
        }
        scrolls.set_areas(frame.areas.clone());
        assert!(
            scrolls.wheel(centre(viewport), -1.0, false),
            "anti-aliasing controls must be reachable by scrolling the Video pane"
        );
        frame = paint(&view, size, scrolls.offsets().clone());
    }
    let actions: Vec<_> = frame.hits.iter().map(|(action, _)| *action).collect();
    for samples in [1, 4] {
        assert!(actions.contains(&MenuAction::SettingsOption(index("msaa"), samples)));
    }
    for samples in [2, 3, 5, 6, 7, 8] {
        assert!(!actions.contains(&MenuAction::SettingsOption(index("msaa"), samples)));
    }
    for mode in [ui::SmaaMode::Off, ui::SmaaMode::Smaa] {
        assert!(actions.contains(&MenuAction::SettingsOption(
            index(SMAA_OPTION.name),
            mode as i32
        )));
    }
    let viewport = panel(&frame, false).viewport;
    for (action, bounds) in &frame.hits {
        if matches!(action, MenuAction::SettingsOption(option, _) if *option == index("msaa") || *option == index(SMAA_OPTION.name))
        {
            assert!(
                contains(viewport, *bounds),
                "both anti-aliasing controls must be visible in the same Video pane"
            );
        }
    }
}

#[test]
fn settings_oreui_body_and_heading_choose_separate_runtime_fonts() {
    use ui::oreui_theme::OreUiFont;

    let base = fixture_font();
    let font = base
        .with_named_font(OreUiFont::Seven.name(), &base)
        .unwrap()
        .with_named_font(OreUiFont::Ten.name(), &base)
        .unwrap();
    let body_page = font
        .font_named(OreUiFont::Seven.name())
        .glyph('0')
        .unwrap()
        .page;
    let heading_page = font
        .font_named(OreUiFont::Ten.name())
        .glyph('0')
        .unwrap()
        .page;
    let metrics = TextMetrics::for_viewport([1280, 720], ui::DpiScale::new(1.0).unwrap(), Some(2));
    let (mut nodes, mut next, mut layouts) = (Vec::new(), 1, ui::TextLayoutCache::new(8, 65536));
    let mut canvas = Canvas::new(&mut nodes, &mut next, &mut layouts, &font, metrics, 0, None);
    for (style, expected_page) in [
        (theme::BODY, body_page),
        (theme::SECTION_HEADER, heading_page),
    ] {
        canvas
            .text("0", [0.0, 0.0], 200.0, style, theme::TEXT, false)
            .unwrap();
        let ui::UiVisual::Text { layout, .. } = canvas.nodes.last().unwrap().visual() else {
            panic!("the label publishes its glyph layout");
        };
        assert!(
            layout
                .glyphs()
                .iter()
                .all(|glyph| glyph.page == expected_page),
            "OreUI semantic text must use its installed font face"
        );
    }
    assert_ne!(body_page, heading_page);
    assert_eq!(
        font.glyph('0'),
        base.glyph('0'),
        "runtime aliases preserve the HUD font"
    );
}

#[test]
fn settings_small_text_selects_native_rasters_by_physical_size() {
    use assets::{FontLineMetrics, FontRendering};
    use std::collections::BTreeMap;
    use ui::oreui_theme::OreUiFont;

    let base = fixture_font();
    let face = |pixels: u32, rendering| {
        base.as_ref()
            .clone()
            .with_line_metrics(FontLineMetrics {
                em_64: pixels * 64,
                ascent_64: pixels * 48,
                descent_64: pixels * 8,
            })
            .unwrap()
            .with_rendering(rendering)
    };
    let sdf = face(52, FontRendering::NativeSdf);
    let sizes = BTreeMap::from([
        (7, face(7, FontRendering::NativeCoverage)),
        (8, face(8, FontRendering::NativeCoverage)),
    ]);
    let font = base
        .with_named_font_sizes(OreUiFont::Seven.name(), &sdf, &sizes)
        .unwrap()
        .with_named_font_sizes(OreUiFont::Ten.name(), &sdf, &sizes)
        .unwrap();
    for (gui, dpi, style, rendering, em) in [
        (1, 1.0, theme::CAPTION, FontRendering::NativeCoverage, 7),
        (1, 2.0, theme::CAPTION, FontRendering::NativeCoverage, 7),
        (1, 2.0, theme::BODY, FontRendering::NativeCoverage, 8),
        (
            1,
            2.0,
            theme::SECTION_HEADER,
            FontRendering::NativeCoverage,
            8,
        ),
        (1, 1.0, theme::HEADER5, FontRendering::NativeSdf, 52),
        (2, 2.0, theme::CAPTION, FontRendering::NativeSdf, 52),
    ] {
        let metrics =
            TextMetrics::for_viewport([1280, 720], ui::DpiScale::new(dpi).unwrap(), Some(gui));
        let (mut nodes, mut next, mut layouts) =
            (Vec::new(), 1, ui::TextLayoutCache::new(8, 65536));
        let canvas = Canvas::new(&mut nodes, &mut next, &mut layouts, &font, metrics, 0, None);
        let request = canvas.text_request("0", 200 * 64, style).unwrap();
        assert_eq!(
            request.font.rendering(),
            rendering,
            "GUI {gui}, DPI {dpi}, size {}",
            style.size
        );
        assert_eq!(request.font.line_metrics().unwrap().em_64, em * 64);
        let drawn = request.font.line_metrics().unwrap().em_64 as f32 / 64.0 * request.scale.get();
        assert!(
            (drawn - canvas.r(style.size)).abs() < 0.001,
            "native selection preserves the CSS font size"
        );
    }
}

fn window_bounds(nodes: &[ui::UiNode], node: &ui::UiNode) -> UiRect {
    let mut origin = [0.0; 2];
    let mut parent = node.parent();
    while let Some(ancestor) = parent.and_then(|id| nodes.iter().find(|node| node.id() == id)) {
        let min = ancestor.bounds().min();
        origin[0] += min.x();
        origin[1] += min.y();
        parent = ancestor.parent();
    }
    let bounds = node.bounds();
    ui_engine::engine::rect(
        bounds.min().x() + origin[0],
        bounds.min().y() + origin[1],
        bounds.max().x() + origin[0],
        bounds.max().y() + origin[1],
    )
    .unwrap()
}

#[test]
fn settings_wrapped_inline_choice_labels_fit_their_selectable_controls() {
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Camera;
    let index = option_index("third_person");
    let SettingKind::Dropdown(choices) = SETTINGS_OPTIONS[index].kind else {
        panic!("camera perspective choices");
    };
    let labels = [
        "First Person Camera Perspective",
        "Third Person Camera Perspective Back",
        "Third Person Camera Perspective Front",
    ];
    let translate = |key: &str| {
        choices
            .iter()
            .position(|choice| choice.label == key)
            .map(|choice| std::sync::Arc::<str>::from(labels[choice]))
    };
    let draw = |offsets| {
        super::review_tests::paint(offsets, |canvas| {
            settings::draw(
                canvas,
                &view,
                [1280.0, 720.0],
                &translate,
                None,
                &mut Default::default(),
            )
            .unwrap();
        })
    };
    // Platform-only rows above it, such as the Windows graphics API, can push the row to the
    // viewport edge, which clips its hit targets; scroll it clear of both edges first.
    let mut scrolls = MenuScrolls::<MenuAction>::default();
    let (mut areas, mut hits, mut nodes) = draw(HashMap::new());
    for _ in 0..64 {
        let viewport = areas
            .iter()
            .max_by(|left, right| left.viewport.min().x().total_cmp(&right.viewport.min().x()))
            .expect("settings content scroll view")
            .viewport;
        if (0..choices.len()).all(|choice| {
            let action = MenuAction::SettingsOption(index as u16, choice as i32);
            hits.iter().any(|(found, bounds)| {
                *found == action
                    && bounds.min().y() > viewport.min().y()
                    && bounds.max().y() < viewport.max().y()
            })
        }) {
            break;
        }
        scrolls.set_areas(areas.clone());
        assert!(
            scrolls.wheel(centre(viewport), -1.0, false),
            "camera perspective choices must be reachable by scrolling the Video pane"
        );
        (areas, hits, nodes) = draw(scrolls.offsets().clone());
    }
    let mut wrapped = false;
    for choice in 0..choices.len() {
        let action = MenuAction::SettingsOption(index as u16, choice as i32);
        let bounds = hits
            .iter()
            .find_map(|(found, bounds)| (*found == action).then_some(*bounds))
            .expect("each inline camera perspective must remain selectable");
        let label = nodes
            .iter()
            .find_map(|node| {
                let ui::UiVisual::Text { layout, .. } = node.visual() else {
                    return None;
                };
                let text = window_bounds(&nodes, node);
                (text.min().x() >= bounds.min().x()
                    && text.max().x() <= bounds.max().x()
                    && text.min().y() >= bounds.min().y()
                    && text.min().y() < bounds.max().y())
                .then_some((text, layout))
            })
            .expect("each selectable choice needs a label");
        assert!(
            contains(bounds, label.0),
            "choice {choice} text must fit its button"
        );
        wrapped |= label.1.line_count() > 1;
    }
    assert!(wrapped, "the regression needs a label that wraps");
}

#[test]
fn settings_long_choice_picker_owns_pointer_input_and_scroll_views() {
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Graphics;
    let index = option_index("graphics_mode");
    let SettingKind::Dropdown(choices) = SETTINGS_OPTIONS[index].kind else {
        panic!("graphics mode choices");
    };
    view.settings.dropdown = Some(index as u16);
    let translate = |key: &str| {
        choices.iter().any(|choice| choice.label == key).then(|| {
            std::sync::Arc::<str>::from(
                "A graphics mode label long enough to require the native option picker",
            )
        })
    };
    let (areas, hits, _) = super::review_tests::paint(HashMap::new(), |canvas| {
        settings::draw(
            canvas,
            &view,
            [1280.0, 720.0],
            &translate,
            None,
            &mut Default::default(),
        )
        .unwrap();
    });
    assert_eq!(
        areas.len(),
        1,
        "the picker must own wheel and scrollbar input"
    );
    assert!(
        hits.iter().all(|(action, _)| match action {
            MenuAction::SettingsOption(at, _) | MenuAction::SettingsDropdown(at) =>
                usize::from(*at) == index,
            _ => false,
        }),
        "the picker must exclude background navigation and editing actions"
    );
    let close = MenuAction::SettingsDropdown(index as u16);
    assert_eq!(hit(&hits, UiPoint::new(1.0, 1.0).unwrap()), Some(close));
    for choice in 0..choices.len() {
        let action = MenuAction::SettingsOption(index as u16, choice as i32);
        let bounds = hits
            .iter()
            .find_map(|(found, bounds)| (*found == action).then_some(*bounds))
            .expect("each picker choice must commit its own value");
        assert_eq!(hit(&hits, centre(bounds)), Some(action));
    }
}

#[test]
fn settings_gui_scale_has_200_hit_targets_and_an_unmarked_track() {
    let view = settings_view("accessibility_forced_index");
    for width in [320.0, 1280.0] {
        let paint = |offsets| {
            let mut tracks = Vec::new();
            let (areas, hits, nodes) = super::review_tests::paint(offsets, |canvas| {
                settings::draw(
                    canvas,
                    &view,
                    [width, 2000.0],
                    &|_| None,
                    None,
                    &mut Default::default(),
                )
                .unwrap();
                tracks.extend(
                    canvas
                        .slider_tracks
                        .iter()
                        .filter(|(action, _, _)| matches!(action, MenuAction::SettingsScale(_)))
                        .map(|(_, track, _)| *track),
                );
            });
            let [track] = tracks[..] else {
                panic!("the GUI-scale row draws exactly one slider track at width {width}");
            };
            (track, areas, hits, nodes)
        };
        let (track, areas, _, _) = paint(HashMap::new());
        let position = centre(track);
        let area = areas
            .into_iter()
            .find(|area| (area.viewport.min().x()..area.viewport.max().x()).contains(&position.x()))
            .expect("the slider belongs to a scrolling settings column");
        let offset = (position.y() - centre(area.viewport).y()).clamp(0.0, area.max);
        let (track, _, hits, nodes) = paint(HashMap::from([(area.key, offset)]));
        let track_y = centre(track).y();
        let rem = track.height() / 3.2;
        let mark_size = [crate::theme::EDGE * rem, 1.2 * rem];
        let has_tick = nodes.iter().any(|node| {
            let bounds = node.bounds();
            if !matches!(node.visual(), ui::UiVisual::Solid { color, .. } if *color == crate::theme::BORDER)
                || (bounds.width() - mark_size[0]).abs() >= 0.001
                || (bounds.height() - mark_size[1]).abs() >= 0.001
            {
                return false;
            }
            let (mut x, mut y) = (bounds.min().x(), centre(bounds).y());
            let mut parent = node.parent();
            while let Some(ancestor) = parent.and_then(|id| nodes.iter().find(|node| node.id() == id)) {
                x += ancestor.bounds().min().x();
                y += ancestor.bounds().min().y();
                parent = ancestor.parent();
            }
            (track.min().x()..track.max().x()).contains(&x) && (track_y - y).abs() < 0.001
        });
        assert!(!has_tick, "the GUI-scale track has no intermediate ticks");
        let stops: Vec<_> = (1..=200)
            .map(|percent| {
                let action = MenuAction::SettingsScale(ui::GuiScalePercent::new(percent).unwrap());
                let bounds = hits
                    .iter()
                    .find_map(|(candidate, bounds)| (*candidate == action).then_some(*bounds))
                    .unwrap_or_else(|| {
                        panic!("missing the {percent}% stop at width {width} on {track:?}")
                    });
                assert_eq!(hit(&hits, centre(bounds)), Some(action));
                assert!(bounds.min().y() <= track.min().y() && bounds.max().y() >= track.max().y());
                centre(bounds).x()
            })
            .collect();
        assert!(
            stops.windows(2).all(|pair| pair[0] < pair[1]),
            "modifier stops run left to right in order at width {width}"
        );
    }
}

#[test]
fn settings_sidebar_and_content_take_scroll_input_independently() {
    let view = settings_view("accessibility_forced_index");
    let size = [1280.0, 360.0];
    let initial = paint(&view, size, HashMap::new());
    let (side, content) = (panel(&initial, true), panel(&initial, false));
    assert_ne!(side.key, content.key);
    assert!(side.max > 0.0 && content.max > 0.0);
    let (side_key, content_key) = (side.key.clone(), content.key.clone());
    let mut scrolls = MenuScrolls::<MenuAction>::default();
    scrolls.set_areas(initial.areas.clone());
    assert!(scrolls.wheel(centre(side.viewport), -1000.0, false));
    assert_eq!(scrolls.offsets()[&side_key], side.max);
    assert_eq!(scrolls.offsets().get(&content_key), None);
    let moved_side = paint(&view, size, scrolls.offsets().clone());
    let controls = |frame: &Frame| {
        frame
            .hits
            .iter()
            .copied()
            .filter(|(action, _)| !matches!(action, MenuAction::SettingsSection(_)))
            .collect::<Vec<_>>()
    };
    assert_eq!(controls(&initial), controls(&moved_side));
    assert_ne!(initial.hits, moved_side.hits);
    scrolls.set_areas(moved_side.areas.clone());
    assert!(scrolls.wheel(centre(content.viewport), -1000.0, false));
    assert_eq!(scrolls.offsets()[&side_key], side.max);
    assert_eq!(scrolls.offsets()[&content_key], content.max);
    let moved_both = paint(&view, size, scrolls.offsets().clone());
    let categories = |frame: &Frame| {
        frame
            .hits
            .iter()
            .copied()
            .filter(|(action, _)| matches!(action, MenuAction::SettingsSection(_)))
            .collect::<Vec<_>>()
    };
    assert_eq!(categories(&moved_side), categories(&moved_both));
    assert_ne!(controls(&moved_side), controls(&moved_both));
}

fn contains(outer: UiRect, inner: UiRect) -> bool {
    let (min, max) = (inner.min(), inner.max());
    min.x() >= outer.min().x()
        && min.y() >= outer.min().y()
        && max.x() <= outer.max().x()
        && max.y() <= outer.max().y()
}

#[test]
fn settings_scrolling_never_publishes_offscreen_or_cross_panel_hits() {
    let mut view = settings_view("accessibility_forced_index");
    for query in ["", "vsync"] {
        view.settings_query = query.to_owned();
        for size in [[640.0, 360.0], [1280.0, 720.0], [2560.0, 1440.0]] {
            let initial = paint(&view, size, HashMap::new());
            let offsets = initial
                .areas
                .iter()
                .map(|area| (area.key.clone(), area.max))
                .collect();
            for frame in [initial, paint(&view, size, offsets)] {
                let window = ui_engine::engine::rect(0.0, 0.0, size[0], size[1]).unwrap();
                let (side, content) = (panel(&frame, true), panel(&frame, false));
                assert!(contains(window, side.viewport));
                assert!(contains(window, content.viewport));
                assert!(side.viewport.max().x() <= content.viewport.min().x());
                for (action, bounds) in &frame.hits {
                    assert!(contains(window, *bounds), "{size:?}: {action:?}");
                    match action {
                        MenuAction::SettingsSection(_) => assert!(contains(side.viewport, *bounds)),
                        MenuAction::SearchSettings
                        | MenuAction::ClearSettingsSearch
                        | MenuAction::SettingsFilter(_) => {
                            assert!(bounds.max().y() <= side.viewport.min().y());
                            assert!(bounds.max().y() <= content.viewport.min().y());
                        }
                        MenuAction::AddBack => {}
                        _ => assert!(contains(content.viewport, *bounds), "{size:?}: {action:?}"),
                    }
                    assert_eq!(hit(&frame.hits, centre(*bounds)), Some(*action));
                }
            }
        }
    }
}

#[test]
fn settings_resize_clamps_scroll_before_drawing_the_last_rows() {
    let view = settings_view("accessibility_forced_index");
    let short = paint(&view, [1280.0, 360.0], HashMap::new());
    let offsets = short
        .areas
        .iter()
        .map(|area| (area.key.clone(), area.max))
        .collect();
    let size = [1280.0, 720.0];
    let tall = paint(&view, size, HashMap::new());
    let clamped = tall
        .areas
        .iter()
        .map(|area| (area.key.clone(), area.max))
        .collect();
    let resized = paint(&view, size, offsets);
    let expected = paint(&view, size, clamped);
    assert_eq!(resized.areas, expected.areas);
    assert_eq!(resized.hits, expected.hits);
}

fn centered_option(view: &MenuView, index: usize, size: [f32; 2]) -> HashMap<String, f32> {
    let initial = paint(view, size, HashMap::new());
    let area = panel(&initial, false);
    let steps = (area.max / (area.viewport.height() * 0.5)).ceil() as usize;
    for step in 0..=steps {
        let offset = (step as f32 * area.viewport.height() * 0.5).min(area.max);
        let frame = paint(view, size, HashMap::from([(area.key.clone(), offset)]));
        if let Some(bounds) = frame.hits.iter().find_map(|(action, bounds)| {
            matches!(action, MenuAction::SettingsOption(at, _) | MenuAction::SettingsDropdown(at) if usize::from(*at) == index)
                .then_some(*bounds)
        }) {
            let offset = (offset + centre(bounds).y() - centre(area.viewport).y())
                .clamp(0.0, area.max);
            return HashMap::from([(area.key.clone(), offset)]);
        }
    }
    panic!(
        "{} must have an interactive row",
        SETTINGS_OPTIONS[index].name
    );
}

#[test]
fn settings_choice_rows_select_their_own_values() {
    let size = [1280.0, 720.0];
    for (section, name) in [
        ("video_forced_index", "graphics_mode"),
        ("video_forced_index", "third_person"),
        ("video_forced_index", "render_scale_sharpen"),
        ("accessibility_forced_index", "toast_notification_duration"),
        ("cinnabar_chat_index", "chat_message_duration"),
        ("keyboard_and_mouse_forced_index", "macro_modifier"),
    ] {
        let mut view = settings_view(section);
        let index = option_index(name);
        if let Some(tab) = SETTINGS_OPTIONS[index].section[0].0.video_tab() {
            view.settings.video_tab = tab;
        }
        let SettingKind::Dropdown(choices) = SETTINGS_OPTIONS[index].kind else {
            panic!("dropdown option");
        };
        let offsets = centered_option(&view, index, size);
        view.settings.dropdown = Some(index as u16);
        let frame = paint(&view, size, offsets);
        for choice in 0..choices.len() {
            let action = MenuAction::SettingsOption(index as u16, choice as i32);
            let bounds = frame
                .hits
                .iter()
                .find_map(|(found, bounds)| (*found == action).then_some(*bounds))
                .unwrap_or_else(|| panic!("{name} choice {choice} must be visible"));
            assert_eq!(hit(&frame.hits, centre(bounds)), Some(action), "{name}");
        }
    }
}

#[test]
fn native_video_settings_exposes_motion_blur_and_edits_all_presets() {
    use launcher::menu::settings_options::MOTION_BLUR_OPTION;

    for size in [[640.0, 720.0], [1280.0, 720.0]] {
        let mut view = settings_view("video_forced_index");
        view.settings.video_tab = VideoTab::Camera;
        let index = option_index(MOTION_BLUR_OPTION.name);
        assert_eq!(
            view.settings_options.user_settings().video.motion_blur,
            ui::MotionBlurQuality::Off
        );
        let offsets = centered_option(&view, index, size);
        for preset in ui::MotionBlurQuality::ALL {
            view.settings.dropdown = None;
            let mut frame = paint(&view, size, offsets.clone());
            let dropdown = MenuAction::SettingsDropdown(index as u16);
            if let Some(bounds) = frame
                .hits
                .iter()
                .find_map(|(action, bounds)| (*action == dropdown).then_some(*bounds))
            {
                assert_eq!(hit(&frame.hits, centre(bounds)), Some(dropdown));
                view.settings.dropdown = Some(index as u16);
                frame = paint(&view, size, offsets.clone());
            }
            let expected = MenuAction::SettingsOption(index as u16, preset.index());
            let bounds = frame
                .hits
                .iter()
                .find_map(|(action, bounds)| (*action == expected).then_some(*bounds))
                .expect("every Motion Blur preset must be selectable in the active Video page");
            let Some(MenuAction::SettingsOption(selected, value)) =
                hit(&frame.hits, centre(bounds))
            else {
                panic!("Motion Blur choice must edit a persisted option");
            };
            assert_eq!(selected, index as u16);
            Arc::make_mut(&mut view.settings_options).set(usize::from(selected), value);
            assert_eq!(
                view.settings_options.user_settings().video.motion_blur,
                preset
            );
        }
    }
}

#[test]
fn settings_sliders_reach_both_limits_and_choose_the_nearest_stop() {
    let size = [1280.0, 720.0];
    for (section, name) in [
        ("video_forced_index", "render_distance"),
        ("video_forced_index", "gamma"),
        ("video_forced_index", "nametag_background_opacity"),
        ("video_forced_index", "field_of_view"),
        ("video_forced_index", "max_framerate"),
        (
            "keyboard_and_mouse_forced_index",
            "keyboard_mouse_sensitivity",
        ),
        (
            "controller_and_switch_forced_index",
            "controller_sensitivity",
        ),
        ("sound_forced_index", "main_volume"),
        ("accessibility_forced_index", "hud_text_background_opacity"),
    ] {
        let mut view = settings_view(section);
        if name == "nametag_background_opacity" {
            view.settings.video_tab = VideoTab::Hud;
        }
        let index = option_index(name);
        let option = &SETTINGS_OPTIONS[index];
        assert!(matches!(option.kind, SettingKind::Slider));
        let frame = paint(&view, size, centered_option(&view, index, size));
        let mut stops = frame
            .hits
            .iter()
            .filter_map(|(action, bounds)| match action {
                MenuAction::SettingsOption(at, value) if usize::from(*at) == index => {
                    Some((*value, *bounds))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        stops.sort_by_key(|(value, _)| *value);
        let expected = view.settings_options.slider_stops(option.id);
        assert_eq!(
            stops.iter().map(|(value, _)| *value).collect::<Vec<_>>(),
            expected,
            "{name}"
        );
        for (value, bounds) in &stops {
            assert_eq!(
                hit(&frame.hits, centre(*bounds)),
                Some(MenuAction::SettingsOption(index as u16, *value)),
                "{name} value {value}"
            );
        }
        let first = stops.first().unwrap();
        let interval = centre(stops[2].1).x() - centre(stops[1].1).x();
        let left = centre(stops[1].1).x() - interval;
        let right = centre(stops[stops.len() - 2].1).x() + interval;
        let y = centre(first.1).y();
        let last = expected.len() - 1;
        for (x, value) in [
            (left + interval * 0.25, expected[0]),
            (left + interval * 0.75, expected[1]),
            (right - interval * 0.75, expected[last - 1]),
            (right - interval * 0.25, expected[last]),
        ] {
            assert_eq!(
                hit(&frame.hits, UiPoint::new(x, y).unwrap()),
                Some(MenuAction::SettingsOption(index as u16, value)),
                "{name} near a track endpoint"
            );
        }
    }
}

#[test]
fn settings_language_scroll_reveals_the_last_language() {
    let mut view = settings_view("language_forced_index");
    view.language_choices = (0..40)
        .map(|index| (format!("language_{index}"), format!("Language {index}")))
        .collect::<Vec<_>>()
        .into();
    let size = [1280.0, 720.0];
    let initial = paint(&view, size, HashMap::new());
    let content = panel(&initial, false);
    assert!(content.max > 0.0);
    let frame = paint(
        &view,
        size,
        HashMap::from([(content.key.clone(), content.max)]),
    );
    let action = MenuAction::SettingsLanguage((view.language_choices.len() - 1) as u16);
    let bounds = frame
        .hits
        .iter()
        .find_map(|(found, bounds)| (*found == action).then_some(*bounds))
        .expect("scrolling must reveal the last language");
    assert_eq!(hit(&frame.hits, centre(bounds)), Some(action));
}

#[test]
fn native_video_settings_exposes_all_vrr_choices() {
    use launcher::menu::settings_options::VRR_OPTION;
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Performance;
    let index = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.name == VRR_OPTION.name)
        .unwrap() as u16;
    let mut frame = paint(&view, [1280.0, 720.0], HashMap::new());
    let mut scrolls = MenuScrolls::<MenuAction>::default();
    for _ in 0..64 {
        let viewport = panel(&frame, false).viewport;
        if (VRR_OPTION.min..=VRR_OPTION.max).all(|choice| {
            frame.hits.iter().any(|(action, bounds)| {
                *action == MenuAction::SettingsOption(index, choice) && contains(viewport, *bounds)
            })
        }) {
            return;
        }
        scrolls.set_areas(frame.areas.clone());
        assert!(
            scrolls.wheel(centre(viewport), -1.0, false),
            "VRR choices must be reachable"
        );
        frame = paint(&view, [1280.0, 720.0], scrolls.offsets().clone());
    }
    panic!("VRR choices were not visible after scrolling");
}

#[test]
fn settings_native_font_keeps_css_line_boxes_and_pointer_caret_in_sync() {
    use launcher::menu::MenuField;
    use ui::oreui_theme::OreUiFont;

    let base = fixture_font();
    let native = base
        .as_ref()
        .clone()
        .with_line_metrics(assets::FontLineMetrics {
            em_64: 32 * 64,
            ascent_64: 26 * 64,
            descent_64: 3 * 64,
        })
        .unwrap();
    let font = base
        .with_named_font(OreUiFont::Seven.name(), &native)
        .unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], ui::DpiScale::new(1.0).unwrap(), Some(2));
    let (mut nodes, mut next, mut layouts) = (Vec::new(), 1, ui::TextLayoutCache::new(16, 65536));
    let mut canvas = Canvas::new(&mut nodes, &mut next, &mut layouts, &font, metrics, 0, None);
    assert_eq!(
        canvas.measure_height("0\n0", 200.0, theme::BODY).unwrap(),
        canvas.r(theme::BODY.line) * 2.0
    );
    canvas
        .text_centred(
            "00",
            [0.0, 0.0, 100.0, 40.0],
            theme::BODY,
            theme::TEXT,
            false,
        )
        .unwrap();
    let label = canvas.nodes.last().unwrap();
    assert_eq!(
        (label.bounds().min().y() + label.bounds().max().y()) * 0.5,
        20.0
    );
    let ui::UiVisual::Text { layout, .. } = label.visual() else {
        panic!("centered label publishes glyphs");
    };
    assert_eq!(
        layout.key().wrap.letter_spacing_64,
        (canvas.r(theme::LETTER_SPACING) * 64.0).round() as i32
    );
    let view = settings_view("video_forced_index");
    widgets::text_field(
        &mut canvas,
        &view,
        [0.0, 0.0, 200.0, 50.0],
        "0000",
        "",
        false,
        Some(MenuAction::AddName),
    )
    .unwrap();
    let point = UiPoint::new(
        canvas.spots[0].left + canvas.measure("00", theme::BODY).unwrap(),
        25.0,
    )
    .unwrap();
    let spots = std::mem::take(&mut canvas.spots);
    let spot = spots
        .iter()
        .find(|spot| spot.field == MenuField::Name && spot.bounds.contains(point))
        .expect("the pressed field's text spot");
    let mut layouts = ui::TextLayoutCache::new(16, 65536);
    assert_eq!(
        spot.byte_at(&mut layouts, &font, "0000", point.x()),
        2,
        "pointer caret uses the same native face, scale and spacing as the label"
    );
}

#[test]
fn settings_header_reads_the_active_pack_language() {
    let view = settings_view("accessibility_forced_index");
    let translate = |key: &str| match key {
        "menu.settings.caps" => Some(std::sync::Arc::<str>::from("Einstellungen")),
        "menu.accessibility.tab.title" => Some("Barrierefreiheit".into()),
        _ => None,
    };
    for (width, expected) in [
        (1280.0, "EINSTELLUNGEN  /  BARRIEREFREIHEIT"),
        (400.0, "EINSTELLUNGEN"),
    ] {
        let (_, _, nodes) = super::review_tests::paint(HashMap::new(), |canvas| {
            settings::draw(
                canvas,
                &view,
                [width, 720.0],
                &translate,
                None,
                &mut Default::default(),
            )
            .unwrap();
        });
        let title = nodes.iter().find_map(|node| match node.visual() {
            ui::UiVisual::Text { layout, .. } => Some(
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .collect::<String>(),
            ),
            _ => None,
        });
        assert_eq!(title.as_deref(), Some(expected), "width {width}");
    }
}

#[test]
fn graphics_api_shows_only_platform_backends_and_explains_restart() {
    use launcher::{graphics_backend::Platform, menu::settings_options::graphics_api};
    let index = option_index(graphics_api::OPTION.name) as u16;
    for platform in [Platform::Windows, Platform::Android, Platform::Linux] {
        let mut view = settings_view("video_forced_index");
        view.settings.video_tab = VideoTab::Display;
        std::sync::Arc::make_mut(&mut view.settings_options).set_platform(platform);
        let (_, hits, nodes) = super::review_tests::paint(HashMap::new(), |canvas| {
            settings::draw(
                canvas,
                &view,
                [1280.0, 720.0],
                &|_| None,
                None,
                &mut Default::default(),
            )
            .unwrap();
        });
        let actions: Vec<_> = hits
            .iter()
            .filter_map(|(action, _)| match action {
                MenuAction::SettingsOption(option, value) if *option == index => Some(*value),
                _ => None,
            })
            .collect();
        if platform.backends().len() == 1 {
            assert!(actions.is_empty());
            continue;
        }
        for choice in 0..graphics_api::CHOICES.len() {
            assert_eq!(
                actions.contains(&(choice as i32)),
                graphics_api::visible(choice, platform),
                "choice {choice} on {platform:?}"
            );
        }
        assert!(nodes.iter().any(|node| matches!(node.visual(), ui::UiVisual::Text { layout, .. } if layout.glyphs().iter().map(|glyph| glyph.codepoint).collect::<String>().contains("apply after a restart"))));
    }
}

#[test]
fn server_settings_tab_is_available_only_over_a_session() {
    let mut view = settings_view("video_forced_index");
    let action = MenuAction::SettingsSection(
        launcher::menu::settings_sections::SettingSection::Server
            .definition()
            .index,
    );
    for over_world in [false, true] {
        view.over_world = over_world;
        let frame = paint(&view, [1280.0, 1600.0], HashMap::new());
        assert_eq!(frame.hits.iter().any(|(hit, _)| *hit == action), over_world);
    }
}

/// Party offered only inert Xbox party rows and is gone from the sidebar. Every remaining page
/// still paints and lists every available tab, so navigation between them is unchanged.
#[test]
fn removed_party_tab_is_absent_and_remaining_tabs_still_navigate() {
    use launcher::menu::settings_sections::{SETTINGS_TABS, SettingSection};
    for (name, _) in SETTINGS_TABS {
        let mut view = settings_view(name);
        view.over_world = true;
        let expected: std::collections::BTreeSet<_> = SETTINGS_TABS
            .iter()
            .filter_map(|(name, _)| {
                let section = SettingSection::from_name(name).expect("registered settings tab");
                view.settings_section_shown(section)
                    .then_some(section.definition().index)
            })
            .collect();
        assert!(!expected.contains(&SettingSection::Party.definition().index));
        let frame = paint(&view, [1280.0, 4000.0], HashMap::new());
        let tabs: std::collections::BTreeSet<_> = frame
            .hits
            .iter()
            .filter_map(|(action, _)| match action {
                MenuAction::SettingsSection(index) => Some(*index),
                _ => None,
            })
            .collect();
        assert_eq!(tabs, expected, "from {name}");
    }
}

#[test]
fn video_render_resolution_slider_edits_every_integer_percentage() {
    use launcher::menu::settings_options::SettingId;
    let index = SettingId::RenderResolution.index();
    for size in [[640.0, 720.0], [1280.0, 720.0]] {
        let mut view = settings_view("video_forced_index");
        view.settings.video_tab = VideoTab::Performance;
        assert_eq!(
            view.settings_options
                .user_settings()
                .video
                .render_scale_percent,
            ui::DEFAULT_RENDER_SCALE_PERCENT
        );
        let offsets = centered_option(&view, index, size);
        let frame = paint(&view, size, offsets.clone());
        assert!(
            !frame
                .hits
                .iter()
                .any(|(action, _)| { *action == MenuAction::SettingsDropdown(index as u16) })
        );
        for percent in ui::MIN_RENDER_SCALE_PERCENT..=ui::MAX_RENDER_SCALE_PERCENT {
            let action = MenuAction::SettingsOption(index as u16, i32::from(percent));
            let bounds = frame
                .hits
                .iter()
                .find_map(|(found, bounds)| (*found == action).then_some(*bounds))
                .expect("every integer render percentage is selectable");
            assert_eq!(hit(&frame.hits, centre(bounds)), Some(action));
            Arc::make_mut(&mut view.settings_options).set(index, i32::from(percent));
            assert_eq!(
                view.settings_options
                    .user_settings()
                    .video
                    .render_scale_percent,
                percent
            );
        }
        for percent in [
            ui::MIN_RENDER_SCALE_PERCENT,
            37,
            ui::MAX_RENDER_SCALE_PERCENT,
        ] {
            Arc::make_mut(&mut view.settings_options).set(index, i32::from(percent));
            let (_, _, nodes) = super::review_tests::paint(offsets.clone(), |canvas| {
                settings::draw(
                    canvas,
                    &view,
                    size,
                    &|_| None,
                    None,
                    &mut Default::default(),
                )
                .unwrap();
            });
            let caption = format!("{percent}%");
            assert!(nodes.iter().any(|node| matches!(node.visual(),
                ui::UiVisual::Text { layout, .. }
                    if layout.glyphs().iter().map(|glyph| glyph.codepoint).collect::<String>() == caption
            )), "the slider must display the selected percentage");
        }
    }
}

/// The caption reflects launch overrides without changing the saved choice.
#[test]
fn max_framerate_slider_marks_unlimited_when_vsync_is_active() {
    use launcher::menu::settings_options::{FRAME_RATE_UNLIMITED, MAX_FIXED_FRAME_RATE, SettingId};
    use render_api::VsyncMode::{Off, On};
    let index = SettingId::MaxFramerate.index();
    let size = [1280.0, 720.0];
    let mut view = settings_view("video_forced_index");
    // iOS ignores the saved choice.
    Arc::make_mut(&mut view.settings_options)
        .set_platform(launcher::graphics_backend::Platform::Linux);
    let offsets = centered_option(&view, index, size);
    for (value, saved, forced, caption) in [
        (
            MAX_FIXED_FRAME_RATE,
            On,
            None,
            format!("{MAX_FIXED_FRAME_RATE} FPS"),
        ),
        (FRAME_RATE_UNLIMITED, Off, None, "Unlimited".into()),
        (FRAME_RATE_UNLIMITED, On, None, "Unlimited (VSync)".into()),
        (FRAME_RATE_UNLIMITED, On, Some(false), "Unlimited".into()),
        (
            FRAME_RATE_UNLIMITED,
            Off,
            Some(true),
            "Unlimited (VSync)".into(),
        ),
    ] {
        let options = Arc::make_mut(&mut view.settings_options);
        options.set(SettingId::Vsync.index(), saved as i32);
        options.set(index, value);
        view.vsync.forced = forced;
        let (_, _, nodes) = super::review_tests::paint(offsets.clone(), |canvas| {
            settings::draw(
                canvas,
                &view,
                size,
                &|_| None,
                None,
                &mut Default::default(),
            )
            .unwrap();
        });
        assert!(
            nodes.iter().any(|node| matches!(node.visual(),
                ui::UiVisual::Text { layout, .. }
                    if layout.glyphs().iter().map(|glyph| glyph.codepoint).filter(|c| !c.is_whitespace()).eq(caption.chars().filter(|c| !c.is_whitespace()))
            )),
            "{caption}"
        );
    }
}
