use super::super::{motion::Surface, transitions::Transitions};
use crate::{review_tests::paint, test_support::solids};
use launcher::menu::server_list::{SectionStep, ServerGroup, ServerListAction, ServerRow};
use {
    super::*,
    launcher::menu::{MenuAction, MenuServerCard, MenuView},
};

fn saved(index: usize) -> ServerRow {
    ServerRow::new(ServerGroup::Saved, index)
}

fn featured(index: usize) -> ServerRow {
    ServerRow::new(ServerGroup::Featured, index)
}

fn creator(index: usize) -> ServerRow {
    ServerRow::new(ServerGroup::Creator, index)
}

/// The sections the fixture lists; it has no directory.
const LISTED: [ServerGroup; 3] = [
    ServerGroup::Saved,
    ServerGroup::Featured,
    ServerGroup::Creator,
];

fn view() -> MenuView {
    let mut view = MenuView::new(true, "Fixture".into());
    view.featured = ["Experience", "Creator"]
        .into_iter()
        .map(|name| MenuServerCard {
            name: name.into(),
            address: format!("{name}.test:19132"),
            caption: "Live".into(),
            image_path: String::new(),
            icon: None,
        })
        .collect();
    view.feeds.details.insert(
        view.featured[1].address.clone(),
        launcher::menu::ServerDetails {
            group: "creator".into(),
            ..Default::default()
        },
    );
    view.servers = vec![launcher::menu::SavedServer {
        name: "Home".into(),
        address: "home.test:19132".into(),
        favorite: false,
        last_joined_unix: 0,
    }]
    .into();
    view
}

fn render(view: &MenuView) -> Vec<(MenuAction, ui::UiRect)> {
    paint(HashMap::new(), |canvas| {
        draw(
            canvas,
            view,
            &Grid::new(canvas.rem, 1280.0),
            [20.0, 100.0, 1260.0, 700.0],
            &HashMap::new(),
        )
        .unwrap();
    })
    .1
}

#[test]
fn server_pins_follow_hover_visible_focus_and_touch_without_changing_hits() {
    use crate::icons::{Icon, draw_centred};
    use crate::theme::{OUTLINE, Rgba, SUCCESS_TINT, TEXT_DIMMEST};
    use MenuAction::{SelectServer, ToggleServerPin};

    let mut view = view();
    view.feeds.select(saved(0));
    let idle_hits = render(&view);
    let check = |view: &MenuView, expected: [Option<(Icon, Rgba)>; 3]| {
        let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
            draw(
                canvas,
                view,
                &Grid::new(canvas.rem, 1280.0),
                [20.0, 100.0, 1260.0, 700.0],
                &HashMap::new(),
            )
            .unwrap();
        });
        assert_eq!(hits, idle_hits);
        let fills = solids(&nodes);
        let pins = [
            ToggleServerPin(saved(0)),
            ToggleServerPin(featured(0)),
            ToggleServerPin(creator(1)),
        ];
        for (pin, icon) in pins.into_iter().zip(expected) {
            let slot = hits.iter().find(|(a, _)| *a == pin).unwrap().1;
            let (min, max) = (slot.min(), slot.max());
            let bounds = [min.x(), min.y(), max.x(), max.y()];
            let actual: Vec<_> = fills
                .iter()
                .copied()
                .filter(|(b, _)| {
                    b[0] > min.x() && b[1] > min.y() && b[2] < max.x() && b[3] < max.y()
                })
                .collect();
            let mut wanted = Vec::new();
            if let Some((icon, color)) = icon {
                let (_, _, nodes) = paint(HashMap::new(), |canvas| {
                    draw_centred(canvas, icon, bounds, color).unwrap();
                });
                wanted = solids(&nodes);
                assert!(!wanted.is_empty());
            }
            assert_eq!(actual, wanted, "{pin:?}");
            let outlined = fills.iter().any(|(b, color)| {
                b[0] == min.x() && b[1] == min.y() && b[2] == max.x() && *color == OUTLINE
            });
            assert_eq!(
                outlined,
                view.navigation_focus_visible && view.focused_action == Some(pin)
            );
        }
    };

    let pin = Some((Icon::Pin, TEXT_DIMMEST));
    view.focused_action = Some(SelectServer(saved(0)));
    view.navigation_focus_visible = false;
    check(&view, [None; 3]);
    view.hovered = Some(SelectServer(saved(0)));
    check(&view, [pin, None, None]);
    view.hovered = Some(ToggleServerPin(saved(0)));
    check(&view, [Some((Icon::Pin, TEXT)), None, None]);
    view.hovered = None;
    view.navigation_focus_visible = true;
    view.focused_action = Some(SelectServer(featured(0)));
    check(&view, [None, pin, None]);
    view.focused_action = Some(ToggleServerPin(creator(1)));
    check(&view, [None, None, pin]);
    view.focused_action = None;
    view.touch_input = true;
    check(&view, [pin; 3]);

    view.touch_input = false;
    view.servers[0].favorite = true;
    for server in &view.featured {
        std::sync::Arc::make_mut(&mut view.settings_options).toggle_catalog_pin(&server.address);
    }
    let pinned = Some((Icon::Pinned, SUCCESS_TINT));
    check(&view, [pinned; 3]);
    view.hovered = Some(ToggleServerPin(featured(0)));
    check(&view, [pinned, Some((Icon::Pinned, TEXT)), pinned]);
}

#[test]
fn pins_move_rows_within_their_section_and_keep_separate_hit_targets() {
    let mut view = view();
    view.feeds.select(saved(0));
    view.servers.push(launcher::menu::SavedServer {
        name: "Pinned".into(),
        address: "pinned.test".into(),
        favorite: true,
        last_joined_unix: 0,
    });
    let mut card = view.featured[0].clone();
    card.address = "another.test".into();
    view.featured.push(card);
    let toggle = |view: &mut MenuView| {
        std::sync::Arc::make_mut(&mut view.settings_options)
            .toggle_catalog_pin(&view.featured[2].address);
    };
    toggle(&mut view);
    let hits = render(&view);
    let bounds = |action| hits.iter().find(|(a, _)| *a == action).unwrap().1;
    for (row, pin) in [
        (
            MenuAction::SelectServer(saved(1)),
            MenuAction::ToggleServerPin(saved(1)),
        ),
        (
            MenuAction::SelectServer(featured(2)),
            MenuAction::ToggleServerPin(featured(2)),
        ),
        (
            MenuAction::SelectServer(creator(1)),
            MenuAction::ToggleServerPin(creator(1)),
        ),
    ] {
        assert_eq!(bounds(row).min().y(), bounds(pin).min().y());
        assert!(bounds(row).max().x() <= bounds(pin).min().x());
    }
    assert!(hits.iter().any(|(a, _)| *a == MenuAction::PlaySaved(0)));
    let order = |view: &MenuView| {
        render(view)
            .into_iter()
            .filter_map(|(action, _)| match action {
                MenuAction::SelectServer(row) => Some(row),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order(&view),
        [saved(1), saved(0), featured(2), featured(0), creator(1)]
    );
    toggle(&mut view);
    view.servers[1].favorite = false;
    assert_eq!(
        order(&view),
        [saved(0), saved(1), featured(0), featured(2), creator(1)]
    );
}

#[test]
fn server_list_collapsing_hides_only_its_rows_and_keeps_the_selected_details() {
    let mut view = view();
    view.feeds.select(featured(0));
    let before = render(&view);
    assert!(
        before
            .iter()
            .any(|(a, _)| *a == MenuAction::SelectServer(featured(0)))
    );
    std::sync::Arc::make_mut(&mut view.settings_options)
        .apply_server_list(ServerListAction::Toggle(ServerGroup::Featured));
    let after = render(&view);
    assert!(
        !after
            .iter()
            .any(|(a, _)| *a == MenuAction::SelectServer(featured(0)))
    );
    assert!(
        after
            .iter()
            .any(|(a, _)| *a == MenuAction::SelectServer(creator(1)))
    );
    assert!(
        after
            .iter()
            .any(|(a, _)| *a == MenuAction::SelectServer(saved(0)))
    );
    assert!(
        after
            .iter()
            .any(|(a, _)| *a == MenuAction::PlayCatalog(featured(0)))
    );
    assert_eq!(view.feeds.selected_server, Some(featured(0)));
}

#[test]
fn section_height_interpolates_on_reopening_and_collapse_and_respects_motion_setting() {
    let mut view = view();
    std::sync::Arc::make_mut(&mut view.settings_options)
        .apply_server_list(ServerListAction::Toggle(ServerGroup::Featured));
    let mut transitions = Transitions::default();
    let mut frame = |view: &MenuView, seconds: f64, animated: bool| {
        transitions.configure_motion(animated);
        let (mut nodes, mut next, mut layouts) =
            (Vec::new(), 1, ui::TextLayoutCache::new(128, 1024 * 1024));
        let font = ui_engine::test_support::fixture_font();
        let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
            Some(2),
        );
        let mut canvas = Canvas::new(&mut nodes, &mut next, &mut layouts, &font, metrics, 0, None);
        canvas.surface = Surface::Play(2);
        canvas.seconds = seconds;
        canvas.transitions = Some(&mut transitions);
        let grid = Grid::new(canvas.rem, 1280.0);
        draw(
            &mut canvas,
            view,
            &grid,
            [20.0, 100.0, 1260.0, 700.0],
            &HashMap::new(),
        )
        .unwrap();
        let hits = std::mem::take(&mut canvas.hits);
        drop(canvas);
        transitions.motion.end_frame(seconds);
        hits.into_iter()
            .find(|(action, _)| {
                *action == MenuAction::ServerList(ServerListAction::Toggle(ServerGroup::Creator))
            })
            .unwrap()
            .1
            .min()
            .y()
    };
    let closed = frame(&view, 0.0, true);
    frame(&view, 0.5, true);
    std::sync::Arc::make_mut(&mut view.settings_options)
        .apply_server_list(ServerListAction::Toggle(ServerGroup::Featured));
    assert_eq!(frame(&view, 1.0, true), closed);
    let middle = frame(&view, 1.06, true);
    let open = frame(&view, 1.3, true);
    assert!(closed < middle && middle < open);
    std::sync::Arc::make_mut(&mut view.settings_options)
        .apply_server_list(ServerListAction::Toggle(ServerGroup::Featured));
    assert_eq!(frame(&view, 2.0, true), open);
    let closing = frame(&view, 2.06, true);
    assert!(closed < closing && closing < open);
    assert_eq!(frame(&view, 2.3, true), closed);
    std::sync::Arc::make_mut(&mut view.settings_options)
        .apply_server_list(ServerListAction::Toggle(ServerGroup::Featured));
    assert_eq!(frame(&view, 3.0, false), open);
}

#[test]
fn server_list_defaults_to_custom_rows_first_and_reorders_without_changing_actions() {
    let mut view = view();
    let hits = render(&view);
    let top = |action| hits.iter().find(|(a, _)| *a == action).unwrap().1.min().y();
    assert!(top(MenuAction::SelectServer(saved(0))) < top(MenuAction::SelectServer(featured(0))));
    assert!(top(MenuAction::SelectServer(saved(0))) < top(MenuAction::SelectServer(creator(1))));
    assert!(
        std::sync::Arc::make_mut(&mut view.settings_options).apply_server_list(
            ServerListAction::MoveBefore(ServerGroup::Featured, Some(ServerGroup::Saved)),
        )
    );
    let hits = render(&view);
    let top = |action| hits.iter().find(|(a, _)| *a == action).unwrap().1.min().y();
    assert!(top(MenuAction::SelectServer(featured(0))) < top(MenuAction::SelectServer(saved(0))));
    assert!(top(MenuAction::SelectServer(saved(0))) < top(MenuAction::SelectServer(creator(1))));
    // Each header is one click/drag target, with no separate reorder buttons.
    assert_eq!(
        hits.iter()
            .filter(|(action, _)| matches!(
                action,
                MenuAction::ServerList(ServerListAction::MoveBefore(_, _))
            ))
            .count(),
        0
    );
    assert!(
        hits.iter().any(
            |(a, _)| *a == MenuAction::ServerList(ServerListAction::Toggle(ServerGroup::Saved))
        )
    );
}

#[test]
fn every_server_category_header_has_a_muted_grip_that_brightens_on_hover() {
    let mut view = view();
    std::sync::Arc::make_mut(&mut view.settings_options)
        .apply_server_list(ServerListAction::Toggle(ServerGroup::Saved));
    for hovered in std::iter::once(None).chain(LISTED.into_iter().map(Some)) {
        view.hovered = hovered.map(|group| MenuAction::ServerList(ServerListAction::Toggle(group)));
        let mut dot = 0.0;
        let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
            dot = canvas.r(super::super::theme::EDGE);
            draw(
                canvas,
                &view,
                &Grid::new(canvas.rem, 1280.0),
                [20.0, 100.0, 1260.0, 700.0],
                &HashMap::new(),
            )
            .unwrap();
        });
        let fills = solids(&nodes);
        for group in LISTED {
            let action = MenuAction::ServerList(ServerListAction::Toggle(group));
            let headers: Vec<_> = hits.iter().filter(|(a, _)| *a == action).collect();
            assert_eq!(headers.len(), 1, "{group:?} keeps one click/drag target");
            let header = headers[0].1;
            let dots: Vec<_> = fills
                .iter()
                .filter(|(b, _)| {
                    b[0] >= header.min().x()
                        && b[1] >= header.min().y()
                        && b[2] <= header.max().x()
                        && b[3] <= header.max().y()
                        && (b[2] - b[0] - dot).abs() < 0.01
                        && (b[3] - b[1] - dot).abs() < 0.01
                })
                .collect();
            assert_eq!(dots.len(), 6, "{group:?} has a six-dot grip");
            let color = if hovered == Some(group) {
                TEXT_DIMMER
            } else {
                super::super::theme::TEXT_DIMMEST
            };
            assert!(dots.iter().all(|(_, c)| *c == color));
            let mut columns: Vec<_> = dots.iter().map(|(b, _)| b[0]).collect();
            let mut rows: Vec<_> = dots.iter().map(|(b, _)| b[1]).collect();
            columns.sort_by(f32::total_cmp);
            rows.sort_by(f32::total_cmp);
            columns.dedup();
            rows.dedup();
            assert_eq!(columns.len(), 2);
            assert_eq!(rows.len(), 3);
        }
    }
}

#[test]
fn server_list_highlights_fade_for_hover_selection_and_focus_and_can_be_disabled() {
    let mut view = view();
    let mut transitions = Transitions::default();
    transitions.motion.end_frame(0.0);
    let b = [100.0, 100.0, 300.0, 150.0];
    let action = MenuAction::SelectServer(saved(0));
    let mut frame = |view: &MenuView, selected: bool, seconds: f64, animated: bool| {
        transitions.configure_motion(animated);
        let (mut nodes, mut next, mut layouts) =
            (Vec::new(), 1, ui::TextLayoutCache::new(16, 65536));
        let font = ui_engine::test_support::fixture_font();
        let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
            Some(2),
        );
        let mut canvas = Canvas::new(&mut nodes, &mut next, &mut layouts, &font, metrics, 0, None);
        canvas.surface = Surface::Play(2);
        canvas.seconds = seconds;
        canvas.transitions = Some(&mut transitions);
        server_row(&mut canvas, view, b, selected, action).unwrap();
        drop(canvas);
        transitions.motion.end_frame(seconds);
        solids(&nodes)
    };
    view.hovered = Some(action);
    let start = frame(&view, false, 1.0, true);
    let first_frame = frame(&view, false, 1.0 + 1.0 / 60.0, true);
    let middle = frame(&view, false, 1.035, true);
    let end = frame(&view, false, 1.2, true);
    let alpha = |nodes: &[([f32; 4], [u8; 4])]| {
        nodes
            .iter()
            .find(|(bounds, _)| *bounds == b)
            .map_or(0, |(_, color)| color[3])
    };
    assert_eq!(alpha(&start), 0);
    assert!(f32::from(alpha(&first_frame)) < f32::from(alpha(&end)) * 0.4);
    assert!(alpha(&middle) > 0 && alpha(&middle) < alpha(&end));
    view.hovered = None;
    frame(&view, true, 1.2, true);
    frame(&view, true, 1.4, true);
    let selected_start = frame(&view, false, 1.4, true);
    let selected_middle = frame(&view, false, 1.435, true);
    let selected_end = frame(&view, false, 1.6, true);
    assert!(alpha(&selected_middle) < alpha(&selected_start));
    assert_eq!(alpha(&selected_end), 0);
    view.navigation_focus_visible = true;
    view.focused_action = Some(action);
    frame(&view, false, 2.0, true);
    let focus = frame(&view, false, 2.035, true);
    assert!(
        focus
            .iter()
            .any(|(_, c)| c[..3] == super::super::theme::OUTLINE[..3] && c[3] > 0 && c[3] < 255)
    );
    view.hovered = Some(action);
    assert_eq!(alpha(&frame(&view, false, 3.0, false)), alpha(&end));
}

#[test]
fn saved_avatar_matches_featured_thumbnail_only_when_ready() {
    let mut view = view();
    view.featured[0].image_path = "featured".into();
    let avatar = IconRef {
        page: 111,
        uv: [0, 0, 32, 32],
        color_mask: None,
        glint: false,
    };
    let render_rows = |view: &MenuView| {
        paint(HashMap::new(), |canvas| {
            draw(
                canvas,
                view,
                &Grid::new(canvas.rem, 1280.0),
                [20.0, 100.0, 1260.0, 700.0],
                &HashMap::from([("featured".into(), avatar), ("saved".into(), avatar)]),
            )
            .unwrap();
        })
        .2
    };
    let plain = render_rows(&view);
    let address = view.servers[0].address.clone();
    std::sync::Arc::make_mut(&mut view.feeds.server_avatars)
        .insert(address.clone(), Some("unavailable".into()));
    assert_eq!(plain, render_rows(&view));
    std::sync::Arc::make_mut(&mut view.feeds.server_avatars).insert(address, Some("saved".into()));
    let loaded = render_rows(&view);
    let thumbnails = |nodes: &[ui::UiNode]| {
        nodes
            .iter()
            .filter_map(|node| match node.visual() {
                ui::UiVisual::Sprite {
                    texture_page: 111, ..
                } => Some(node.bounds()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let title_left = |nodes: &[ui::UiNode], text: &str| {
        nodes
            .iter()
            .find_map(|node| match node.visual() {
                ui::UiVisual::Text { layout, .. }
                    if layout
                        .glyphs()
                        .iter()
                        .map(|glyph| glyph.codepoint)
                        .eq(text.chars()) =>
                {
                    Some(node.bounds().min().x())
                }
                _ => None,
            })
            .unwrap()
    };
    let [saved, featured] = thumbnails(&loaded)[..] else {
        panic!("expected both thumbnails")
    };
    assert_eq!(thumbnails(&plain), [featured]);
    assert_eq!(saved.min().x(), featured.min().x());
    assert_eq!(saved.width(), featured.width());
    assert_eq!(saved.height(), featured.height());
    assert_eq!(title_left(&plain, "Home"), saved.min().x());
    assert_eq!(
        title_left(&loaded, "Home"),
        title_left(&loaded, "Experience")
    );
    assert!(title_left(&loaded, "Home") > saved.max().x());
}

#[test]
fn saved_avatar_selection_plays_the_featured_thumbnail_highlight() {
    let mut view = view();
    view.featured[0].image_path = "featured".into();
    let address = view.servers[0].address.clone();
    std::sync::Arc::make_mut(&mut view.feeds.server_avatars).insert(address, Some("saved".into()));
    let originals = crate::Originals::new(120, crate::test_support::settings_icon_images());
    let avatar = IconRef {
        page: 111,
        uv: [0, 0, 32, 32],
        color_mask: None,
        glint: false,
    };
    let images = HashMap::from([("featured".into(), avatar), ("saved".into(), avatar)]);
    let font = ui_engine::test_support::fixture_font();
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let mut transitions = Transitions::default();
    let mut render = |view: &MenuView, now: f64, motion: bool| {
        transitions.configure_motion(motion);
        transitions.begin_frame(None, false, now);
        let (mut nodes, mut next, mut layouts) =
            (Vec::new(), 1, ui::TextLayoutCache::new(128, 1024 * 1024));
        let mut canvas = Canvas::new(
            &mut nodes,
            &mut next,
            &mut layouts,
            &font,
            metrics,
            0,
            Some(&originals),
        );
        canvas.seconds = now;
        canvas.transitions = Some(&mut transitions);
        let grid = Grid::new(canvas.rem, 1280.0);
        draw(
            &mut canvas,
            view,
            &grid,
            [20.0, 100.0, 1260.0, 700.0],
            &images,
        )
        .unwrap();
        transitions.end_frame();
        nodes
            .iter()
            .filter_map(|node| match node.visual() {
                ui::UiVisual::Sprite {
                    texture_page: 121,
                    uv,
                    ..
                } => Some((node.bounds(), *uv)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    view.feeds.select(featured(0));
    let [(featured_bounds, featured_uv)] = render(&view, 0.0, true)[..] else {
        panic!("featured thumbnail should highlight");
    };
    view.feeds.select(saved(0));
    let [(saved_bounds, saved_uv)] = render(&view, 1.0, true)[..] else {
        panic!("saved thumbnail should highlight");
    };
    assert_eq!(saved_uv, featured_uv);
    assert_eq!(saved_bounds.width(), featured_bounds.width());
    assert_eq!(saved_bounds.height(), featured_bounds.height());
    assert_ne!(render(&view, 1.1, true)[0].1, saved_uv);
    assert!(render(&view, 1.2, false).is_empty());
}

/// The same server under two headings: only the row the player picked and focused lights up.
#[test]
fn a_server_listed_in_two_sections_highlights_one_row() {
    let mut view = view();
    let rows = [featured(0), creator(0)];
    let b = [100.0, 100.0, 500.0, 160.0];
    let fills = |view: &MenuView, row: ServerRow| {
        let (_, _, nodes) = paint(HashMap::new(), |canvas| {
            let selected = Some(rows[0]);
            list::entry(canvas, view, row, b, selected, &HashMap::new()).unwrap();
        });
        solids(&nodes)
    };
    let idle = |view: &MenuView| {
        let (_, _, nodes) = paint(HashMap::new(), |canvas| {
            list::entry(canvas, view, rows[1], b, None, &HashMap::new()).unwrap();
        });
        solids(&nodes)
    };
    let quiet = idle(&view);
    assert_ne!(fills(&view, rows[0]), quiet);
    assert_eq!(fills(&view, rows[1]), quiet);
    view.navigation_focus_visible = true;
    for action in [
        MenuAction::SelectServer(rows[0]),
        MenuAction::ToggleServerPin(rows[0]),
    ] {
        view.focused_action = Some(action);
        view.hovered = Some(action);
        assert_eq!(fills(&view, rows[1]), quiet, "{action:?}");
    }
}

#[test]
fn section_moves_show_only_while_the_keys_focus_that_header() {
    let mut view = view();
    let toggle = |group| MenuAction::ServerList(ServerListAction::Toggle(group));
    let up = MenuAction::StepServerGroup(ServerGroup::Featured, SectionStep::Up);
    let grips = |view: &MenuView| {
        let mut dot = 0.0;
        let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
            dot = canvas.r(super::super::theme::EDGE);
            draw(
                canvas,
                view,
                &Grid::new(canvas.rem, 1280.0),
                [20.0, 100.0, 1260.0, 700.0],
                &HashMap::new(),
            )
            .unwrap();
        });
        assert!(
            !hits
                .iter()
                .any(|(action, _)| matches!(action, MenuAction::StepServerGroup(..))),
            "a pointer drags the header instead"
        );
        LISTED.map(|group| {
            let header = hits.iter().find(|(a, _)| *a == toggle(group)).unwrap().1;
            let dots = solids(&nodes).into_iter().filter(|(b, _)| {
                b[1] >= header.min().y()
                    && b[3] <= header.max().y()
                    && (b[2] - b[0] - dot).abs() < 0.01
                    && (b[3] - b[1] - dot).abs() < 0.01
            });
            dots.count() == 6
        })
    };
    assert_eq!(grips(&view), [true; 3]);
    for focused in [toggle(ServerGroup::Featured), up] {
        view.focused_action = Some(focused);
        view.navigation_focus_visible = true;
        assert_eq!(grips(&view), [true, false, true], "{focused:?}");
        view.navigation_focus_visible = false;
        assert_eq!(grips(&view), [true; 3], "{focused:?}");
    }
}
