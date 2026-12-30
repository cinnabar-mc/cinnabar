//! Input and non-interactive status remain usable when the new UI is enlarged.

use super::*;

#[test]
fn hovering_the_lower_cape_import_keeps_the_scrolled_button_under_the_pointer() {
    use crate::test_support::{add_capes, centre, dressing_room_view};
    use launcher::dressing_room::{Action, DressingRoomSection, STARTER_SKIN_NAMES};

    let import = MenuAction::DressingRoom(Action::ImportCape);
    let first = MenuAction::DressingRoom(Action::SelectCape(None));
    for size in [[1280.0, 720.0], [320.0, 480.0]] {
        let mut view = dressing_room_view(STARTER_SKIN_NAMES.len());
        add_capes(&mut view);
        let room = Arc::make_mut(&mut view.dressing_room);
        room.section = DressingRoomSection::Capes;
        room.capes = vec![room.capes[0].clone(); 12].into();
        view.navigation_focus_visible = false;
        let metrics = TextMetrics::for_viewport(
            size.map(|value| value as u32),
            DpiScale::new(1.0).unwrap(),
            Some(2),
        );
        let mut screen = OreUiScreen::default();
        let mut scrolls = MenuScrolls::default();
        paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
        let areas = screen.take_paint().unwrap().scrolls;
        let area = areas.iter().find(|area| area.max > 0.0).unwrap();
        let (viewport, max) = (area.viewport, area.max);
        scrolls.set_areas(areas);
        assert!(scrolls.wheel(centre(viewport), -max, true));
        let frame = paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
        let pointer = frame
            .hits
            .iter()
            .find_map(|(action, bounds)| {
                (*action == import && viewport.contains(centre(*bounds))).then(|| centre(*bounds))
            })
            .expect("the empty collection offers Import cape");
        assert!(!frame.hits.iter().any(|(action, _)| *action == first));
        let offsets = scrolls.offsets().clone();
        view.focused_action = Some(import);
        view.hovered = Some(import);
        for pressed in [None, Some(import)] {
            view.pressed = pressed;
            let frame = paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
            assert_eq!(scrolls.offsets(), &offsets);
            assert!(
                frame
                    .hits
                    .iter()
                    .any(|(action, bounds)| { *action == import && bounds.contains(pointer) })
            );
        }

        view.hovered = None;
        view.pressed = None;
        view.navigation_focus_visible = true;
        view.focused_action = Some(first);
        let frame = paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
        assert!(frame.hits.iter().any(|(action, _)| *action == first));
    }
}

#[test]
fn realm_focus_reveals_overflowing_rows_in_both_directions() {
    for size in [[1280.0, 720.0], [640.0, 320.0]] {
        for enlarged in [0, 1] {
            let mut view = MenuView::new(true, "Fixture".into());
            view.screen = MenuScreen::Social;
            view.auth_state = launcher::menu::auth::AuthState::Authenticated;
            view.navigation_focus_visible = true;
            view.realms = (0..40)
                .map(|index| launcher::menu::MenuRealmCard {
                    name: format!("Realm {index}"),
                    state: "OPEN".into(),
                    target: format!("{}{index}", launcher::menu::REALM_ADDRESS_PREFIX),
                    address: String::new(),
                    owner: "Fixture".into(),
                    online_players: 0,
                    max_players: 10,
                    days_left: 1,
                    expired: false,
                    member: index % 2 == 1,
                })
                .collect();
            Arc::make_mut(&mut view.settings_options).set(option_index(EXTRA_LARGE_UI), enlarged);
            let metrics = TextMetrics::for_viewport(
                size.map(|value| value as u32),
                DpiScale::new(1.0).unwrap(),
                Some(2),
            );
            let mut screen = OreUiScreen::default();
            let mut scrolls = MenuScrolls::default();
            let initial = paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
            assert!(
                !initial.hits.iter().any(|(action, _)| {
                    *action == MenuAction::SelectRealm(view.realms.len() - 1)
                }),
                "the fixture must overflow the Realm list"
            );
            let order: Vec<_> = [false, true]
                .into_iter()
                .flat_map(|member| {
                    view.realms
                        .iter()
                        .enumerate()
                        .filter(move |(_, realm)| realm.member == member)
                        .map(|(index, _)| MenuAction::SelectRealm(index))
                })
                .collect();
            let last = MenuAction::SelectRealm(view.realms.len() - 1);
            for action in
                std::iter::once(last).chain(order.iter().chain(order.iter().rev()).copied())
            {
                view.focused_action = Some(action);
                let frame = paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
                let paint = screen.take_paint().unwrap();
                let viewport = paint
                    .scrolls
                    .iter()
                    .find(|area| area.key == "realms_list")
                    .unwrap()
                    .viewport;
                let row = frame
                    .hits
                    .iter()
                    .find(|(at, _)| *at == action)
                    .unwrap_or_else(|| {
                        panic!("{action:?} must be visible at {size:?}, enlarged={enlarged}")
                    })
                    .1;
                let full = paint
                    .geometry
                    .focus_targets
                    .iter()
                    .find(|target| target.action == action)
                    .unwrap()
                    .bounds;
                assert!(full.min().y() >= viewport.min().y() - 0.01);
                assert!(full.max().y() <= viewport.max().y() + 0.01);
                assert!(
                    (row.height() - full.height()).abs() < 0.01,
                    "the whole focused row must be visible"
                );
                scrolls.set_areas(paint.scrolls);
            }
            paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
            let paint = screen.take_paint().unwrap();
            let viewport = paint
                .scrolls
                .iter()
                .find(|area| area.key == "realms_list")
                .unwrap()
                .viewport;
            scrolls.set_areas(paint.scrolls);
            assert!(scrolls.wheel(
                crate::test_support::centre(viewport),
                -viewport.height(),
                true
            ));
            let offsets = scrolls.offsets().clone();
            paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
            assert_eq!(
                scrolls.offsets(),
                &offsets,
                "unchanged focus must preserve later wheel input"
            );
        }
    }
}

#[test]
fn extra_large_servers_keeps_scrolled_group_drag_inside_small_windows() {
    use launcher::menu::server_list::{ServerGroup, ServerListAction};
    for size in [ui::MIN_WINDOW_LOGICAL_SIZE, [400.0, 250.0], [752.0, 500.0]] {
        for dpi in [1.0, 2.0] {
            for enabled in [0, 1] {
                let mut view = MenuView::new(true, "Fixture".into());
                view.screen = MenuScreen::Servers;
                view.servers = vec![launcher::menu::SavedServer {
                    name: "Fixture server".into(),
                    address: "fixture.test:19132".into(),
                    favorite: false,
                    last_joined_unix: 0,
                }]
                .into();
                Arc::make_mut(&mut view.settings_options)
                    .set(option_index(EXTRA_LARGE_UI), enabled);
                let metrics = TextMetrics::for_viewport(
                    size.map(|value| (value * dpi) as u32),
                    DpiScale::new(dpi).unwrap(),
                    Some(2),
                );
                let mut screen = OreUiScreen::default();
                let mut scrolls = MenuScrolls::default();
                let action = MenuAction::ServerList(ServerListAction::Toggle(ServerGroup::Saved));
                let mut header = None;
                for _ in 0..64 {
                    let frame = paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
                    header = frame
                        .hits
                        .iter()
                        .find_map(|(at, bounds)| (*at == action).then_some(*bounds));
                    if header.is_some() {
                        break;
                    }
                    let areas = screen.take_paint().unwrap().scrolls;
                    let area = areas
                        .iter()
                        .find(|area| area.key == "servers.side_menu")
                        .unwrap();
                    let point = crate::test_support::centre(area.viewport);
                    let delta = -area.viewport.height() * 0.5;
                    scrolls.set_areas(areas);
                    assert!(scrolls.wheel(point, delta, true));
                }
                let header =
                    header.expect("a server group can be reached through actual scrolling");
                let point = crate::test_support::centre(header);
                assert!(
                    screen
                        .server_list_pointer(
                            Some(MenuScreen::Servers),
                            Some(point),
                            (true, true),
                            false,
                            0.0
                        )
                        .0
                );
                let moved = UiPoint::new(point.x() + 8.0, point.y()).unwrap();
                assert!(
                    screen
                        .server_list_pointer(
                            Some(MenuScreen::Servers),
                            Some(moved),
                            (true, false),
                            false,
                            0.02
                        )
                        .0
                );
                paint_with_scrolls(&mut screen, &view, metrics, size, &mut scrolls);
                let preview = screen
                    .transitions
                    .server_list
                    .preview()
                    .expect("held group has a drag preview");
                let areas = screen.take_paint().unwrap().scrolls;
                let area = areas
                    .iter()
                    .find(|area| area.key == "servers.side_menu")
                    .unwrap();
                assert!(preview.bounds[1] >= area.viewport.min().y() - 0.01);
                assert!(preview.bounds[3] <= area.viewport.max().y() + 0.01);
                assert!(
                    screen
                        .server_list_pointer(
                            Some(MenuScreen::Servers),
                            Some(moved),
                            (false, false),
                            false,
                            0.04
                        )
                        .0
                );
                assert!(!screen.transitions.server_list.captured());
            }
        }
    }
}

#[test]
fn extra_large_realm_invite_keeps_edit_submit_and_back_reachable() {
    use launcher::menu::realm_membership::{Action, State};
    for size in [
        [400.0, 150.0],
        ui::MIN_WINDOW_LOGICAL_SIZE,
        [400.0, 250.0],
        [752.0, 500.0],
    ] {
        for dpi in [1.0, 2.0] {
            for enabled in [0, 1] {
                let mut view = MenuView::new(true, "Fixture".into());
                view.screen = MenuScreen::Social;
                view.realm_membership = Some(State {
                    code: "fixture-code".into(),
                    ..Default::default()
                });
                Arc::make_mut(&mut view.settings_options)
                    .set(option_index(EXTRA_LARGE_UI), enabled);
                let metrics = TextMetrics::for_viewport(
                    size.map(|value| (value * dpi) as u32),
                    DpiScale::new(dpi).unwrap(),
                    Some(2),
                );
                let frame = paint(&mut OreUiScreen::default(), &view, metrics, size);
                for action in [Action::EditCode, Action::Verify, Action::Back] {
                    let bounds = frame
                        .hits
                        .iter()
                        .find_map(|(at, bounds)| {
                            (*at == MenuAction::RealmMembership(action)).then_some(*bounds)
                        })
                        .expect("invite navigation remains available");
                    assert!(bounds.width() > 0.0 && bounds.height() > 0.0);
                    assert!(bounds.min().x() >= 0.0 && bounds.min().y() >= 0.0);
                    assert!(
                        bounds.max().x() <= size[0] && bounds.max().y() <= size[1],
                        "{action:?}: {bounds:?} at {size:?}, DPI {dpi}, enabled {enabled}"
                    );
                }
            }
        }
    }
}

/// Paints the loading adapter without scroll input, as the client does outside menus.
fn loading_nodes(size: [f32; 2], dpi: f32, enabled: i32) -> Vec<UiNode> {
    let font = fixture_font();
    let mut layouts = TextLayoutCache::new(64, 1024 * 1024);
    let (mut nodes, mut next) = (Vec::new(), 1);
    let artwork = HashMap::new();
    let metrics = TextMetrics::for_viewport(
        size.map(|value| (value * dpi) as u32),
        DpiScale::new(dpi).unwrap(),
        Some(2),
    );
    let mut frame = PaintFrame {
        layouts: &mut layouts,
        font: &font,
        metrics,
        solid_page: 0,
        safe_area: SafeArea::ZERO,
        content: size,
        translate: &|_| None,
        language: [0; 3],
        now: 0.0,
        nodes: &mut nodes,
        next: &mut next,
        renderers: &mut [],
    };
    let mut settings = SettingsOptions::default();
    settings.set(option_index(EXTRA_LARGE_UI), enabled);
    let mut screen = OreUiScreen::default();
    screen.configure_accessibility(&settings);
    screen
        .paint_loading(
            crate::loading_screen::LoadingInput {
                stage: ui::LoadingStage::Connecting,
                words: ["Connecting", "Loading world"],
                size,
                title_artwork: None,
                destination_icon: None,
                artwork: &artwork,
                dimension: 0,
            },
            &mut frame,
        )
        .unwrap();
    assert_eq!(frame.metrics.gui_scale, metrics.gui_scale);
    nodes
}

#[test]
fn extra_large_noninteractive_loading_keeps_title_and_details_visible() {
    for size in [ui::MIN_WINDOW_LOGICAL_SIZE, [400.0, 250.0], [752.0, 500.0]] {
        for dpi in [1.0, 2.0] {
            for enabled in [0, 1] {
                let nodes = loading_nodes(size, dpi, enabled);
                for text in ["CONNECTING", "Loading world"] {
                    let node = nodes.iter().find(|node| matches!(node.visual(), ui::UiVisual::Text { layout, .. } if layout.glyphs().iter().map(|glyph| glyph.codepoint).collect::<String>() == text)).expect("loading status is painted");
                    let mut bounds = [
                        node.bounds().min().x(),
                        node.bounds().min().y(),
                        node.bounds().max().x(),
                        node.bounds().max().y(),
                    ];
                    let mut parent = node.parent();
                    while let Some(ancestor) =
                        parent.and_then(|id| nodes.iter().find(|node| node.id() == id))
                    {
                        if ancestor.clips_children() {
                            assert!(
                                bounds[0] >= -0.01
                                    && bounds[1] >= -0.01
                                    && bounds[2] <= ancestor.bounds().width() + 0.01
                                    && bounds[3] <= ancestor.bounds().height() + 0.01,
                                "{text} is clipped at {size:?}, DPI {dpi}, enabled {enabled}: {bounds:?} in {:?}",
                                ancestor.bounds()
                            );
                        }
                        let min = ancestor.bounds().min();
                        bounds = [
                            bounds[0] + min.x(),
                            bounds[1] + min.y(),
                            bounds[2] + min.x(),
                            bounds[3] + min.y(),
                        ];
                        parent = ancestor.parent();
                    }
                    assert!(
                        bounds[0] >= -0.01
                            && bounds[1] >= -0.01
                            && bounds[2] <= size[0] + 0.01
                            && bounds[3] <= size[1] + 0.01
                    );
                }
            }
        }
    }
}

/// Narrow, enlarged settings must reflow the selected shader card instead of pushing
/// its controls past the panel, where scrolling can't reach them.
#[test]
fn extra_large_shader_library_keeps_every_control_inside_the_settings_panel() {
    use launcher::menu::{
        RendererChoice,
        settings_sections::SettingSection,
        settings_storage::{StorageAction, StorageFolder},
    };

    for size in [ui::MIN_WINDOW_LOGICAL_SIZE, [240.0, 720.0], [400.0, 250.0]] {
        for (enabled, failed) in [(0, false), (0, true), (1, false), (1, true)] {
            let chip = if failed { "Failed" } else { "Loading…" };
            let mut view =
                crate::test_support::settings_view(SettingSection::Shaders.definition().name);
            view.shader_packs = Arc::from(["Dusk.zip".to_owned(), "Lumen".to_owned()]);
            view.render_mode = ui::RenderMode::ShaderPack;
            view.shader_pack = Some("Dusk.zip".into());
            let selected = RendererChoice::ShaderPack(0, view.shader_packs_revision);
            view.renderer = Some(selected);
            view.shader_options_available = true;
            if failed {
                view.renderer_issue = Some(launcher::menu::shader_pack_status::PackIssue::Failure(
                    "Pack failed: unknown bloomTint".into(),
                ));
            } else {
                view.shader_pack_loading = true;
            }
            Arc::make_mut(&mut view.storage).opens_folders = true;
            Arc::make_mut(&mut view.settings_options).set(option_index(EXTRA_LARGE_UI), enabled);
            let metrics = TextMetrics::for_viewport(
                size.map(|value| value as u32),
                DpiScale::new(1.0).unwrap(),
                Some(2),
            );
            let mut screen = OreUiScreen::default();
            let painted = paint_with_scrolls(
                &mut screen,
                &view,
                metrics,
                size,
                &mut MenuScrolls::default(),
            );
            let paint = screen.take_paint().unwrap();
            let panel = paint
                .scrolls
                .iter()
                .find(|area| area.key.starts_with("oreui_settings/"))
                .expect("settings content scroll view")
                .viewport;
            for action in [
                MenuAction::SelectRenderer(RendererChoice::Vanilla),
                MenuAction::SelectRenderer(selected),
                MenuAction::SelectRenderer(RendererChoice::ShaderPack(
                    1,
                    view.shader_packs_revision,
                )),
                MenuAction::RemoveShaderPackDialog(0, view.shader_packs_revision),
                MenuAction::ShaderOptions(launcher::shader_options::Action::Open),
                MenuAction::ReloadShaders,
                MenuAction::ImportShaderPacks,
                MenuAction::SettingsStorage(StorageAction::OpenFolder(StorageFolder::ShaderPacks)),
            ] {
                let bounds = paint
                    .geometry
                    .focus_targets
                    .iter()
                    .find(|target| target.action == action)
                    .unwrap_or_else(|| panic!("{size:?} xl={enabled}: {action:?} is focusable"))
                    .bounds;
                assert!(bounds.width() > 0.0, "{size:?} xl={enabled}: {action:?}");
                assert!(
                    bounds.min().x() >= panel.min().x() && bounds.max().x() <= panel.max().x(),
                    "{size:?} xl={enabled}: {action:?} at {bounds:?} leaves {panel:?}"
                );
            }
            let ink = chip_ink(&painted.nodes, chip);
            assert!(!ink.is_empty(), "{size:?} xl={enabled}: {chip} is drawn");
            for [left, right] in ink {
                assert!(
                    left >= panel.min().x() && right <= panel.max().x(),
                    "{size:?} xl={enabled}: {chip} glyph at {left}..{right} leaves {panel:?}"
                );
            }
            let radios = radio_rects(&painted.nodes);
            assert!(
                !radios.is_empty(),
                "{size:?} xl={enabled}: radios are drawn"
            );
            for chip_rect in chip_rects(&painted.nodes, chip) {
                for radio in &radios {
                    assert!(
                        !overlaps(chip_rect, *radio),
                        "{size:?} xl={enabled}: {chip} at {chip_rect:?} covers a radio at {radio:?}"
                    );
                }
            }
        }
    }
}

/// `node`'s bounds in window coordinates, through its clipping parents.
fn window_rect(nodes: &[UiNode], node: &UiNode) -> [f32; 4] {
    let (mut x, mut y, mut parent) = (0.0, 0.0, node.parent());
    while let Some(clip) = parent.and_then(|id| nodes.iter().find(|node| node.id() == id)) {
        x += clip.bounds().min().x();
        y += clip.bounds().min().y();
        parent = clip.parent();
    }
    let bounds = node.bounds();
    [
        x + bounds.min().x(),
        y + bounds.min().y(),
        x + bounds.max().x(),
        y + bounds.max().y(),
    ]
}

/// Whether `node` is text reading `label`, ignoring wrapping.
fn reads(node: &UiNode, label: &str) -> bool {
    matches!(node.visual(), ui::UiVisual::Text { layout, .. } if layout
        .glyphs()
        .iter()
        .zip(layout.glyph_source_indices())
        .filter(|(glyph, source)| source.is_some() && !glyph.codepoint.is_whitespace())
        .map(|(glyph, _)| glyph.codepoint)
        .eq(label.chars().filter(|codepoint| !codepoint.is_whitespace())))
}

fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Each chip's face: the smallest solid fill holding a `label` text node.
fn chip_rects(nodes: &[UiNode], label: &str) -> Vec<[f32; 4]> {
    nodes
        .iter()
        .filter(|node| reads(node, label))
        .filter_map(|text| {
            let text = window_rect(nodes, text);
            nodes
                .iter()
                .filter(|node| matches!(node.visual(), ui::UiVisual::Solid { .. }))
                .map(|node| window_rect(nodes, node))
                .filter(|face| {
                    face[0] <= text[0] + 0.5
                        && face[1] <= text[1] + 0.5
                        && face[2] >= text[2] - 0.5
                        && face[3] >= text[3] - 0.5
                })
                .min_by(|a, b| {
                    ((a[2] - a[0]) * (a[3] - a[1])).total_cmp(&((b[2] - b[0]) * (b[3] - b[1])))
                })
        })
        .collect()
}

/// The axis-aligned extent of every turned square, which only radios draw here.
fn radio_rects(nodes: &[UiNode]) -> Vec<[f32; 4]> {
    nodes
        .iter()
        .filter(|node| matches!(node.visual(), ui::UiVisual::RotatedSprite { .. }))
        .map(|node| {
            let [x0, y0, x1, y1] = window_rect(nodes, node);
            let reach = ((x1 - x0) + (y1 - y0)) * 0.5 * std::f32::consts::FRAC_1_SQRT_2;
            let centre = [(x0 + x1) * 0.5, (y0 + y1) * 0.5];
            [
                centre[0] - reach,
                centre[1] - reach,
                centre[0] + reach,
                centre[1] + reach,
            ]
        })
        .collect()
}

/// The window-x extent of every glyph in text nodes reading `label`.
fn chip_ink(nodes: &[UiNode], label: &str) -> Vec<[f32; 2]> {
    nodes
        .iter()
        .filter(|node| reads(node, label))
        .filter_map(|node| match node.visual() {
            ui::UiVisual::Text { layout, .. } => {
                let x = window_rect(nodes, node)[0];
                Some(layout.glyphs().iter().map(move |glyph| {
                    [
                        x + glyph.bounds_64[0] as f32 / 64.0,
                        x + glyph.bounds_64[2] as f32 / 64.0,
                    ]
                }))
            }
            _ => None,
        })
        .flatten()
        .collect()
}
