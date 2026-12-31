//! Offline Global Resources evidence through the real carrier and JSON-UI engine.
use super::{pack_harness, snapshot};
use std::sync::Arc;
use {
    crate::ui_runtime::UiRuntime,
    launcher::{
        global_resources::{Action, Snapshot},
        menu::{MenuAction, MenuScreen},
    },
};

/// A synthetic pack description; no third-party content is embedded.
fn fixture() -> resource_pack::InstalledPack {
    resource_pack::InstalledPack {
        id: "11111111-1111-4111-8111-111111111111".parse().unwrap(),
        version: [1, 0, 0],
        name: "Copper Test Pack".into(),
        description: "A local resource pack for reload verification.".into(),
        min_engine_version: None,
        revision: 0,
        subpacks: vec![
            resource_pack::Subpack {
                folder: "low".into(),
                name: "Low resolution".into(),
                memory_tier: 0,
            },
            resource_pack::Subpack {
                folder: "high".into(),
                name: "High resolution".into(),
                memory_tier: 2,
            },
        ],
    }
}

#[test]
fn pack_settings_fine_slider_distinguishes_the_midpoint_and_maximum() {
    use crate::ui_runtime::presentation::{UiPresentationRuntime, rect};
    use resource_pack::{PackSetting, SettingControl, SettingEdit};
    let mut ui = UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    let mut view = launcher::menu::MenuView::new(true, "Player".into());
    let snapshot = Arc::make_mut(&mut view.global_resources);
    let pack = fixture();
    let slider = PackSetting::new(
        "Speed",
        "speed",
        SettingControl::Slider {
            min: 0.0,
            max: 1.0,
            step: 1e-10,
            value: 0.0,
        },
    );
    snapshot
        .definitions
        .insert((pack.id.to_string(), pack.revision), Arc::from([slider]));
    snapshot.active.push(pack);
    ui.set_menu_view(Some(view));
    let action = |edit| MenuAction::GlobalResources(Action::Edit(0, 0, edit));
    ui.projections.oreui_slider_tracks.push((
        action(SettingEdit::Step(0)),
        rect(0.0, 0.0, 200.0, 20.0).unwrap(),
        None,
    ));
    let drag = |x| {
        ui.pack_slider_drag_action(0, 0, ui::UiPoint::new(x, 10.0).unwrap())
            .unwrap()
    };
    assert_eq!(drag(100.0), action(SettingEdit::slide(0.5)));
    assert_eq!(drag(200.0), action(SettingEdit::slide(1.0)));
}

#[test]
fn global_resources_screen_renders_actions_and_pack_settings() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping global_resources_screen_renders_actions_and_pack_settings: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let mut view = launcher::menu::MenuView::new(true, "Steve".into());
    view.screen = MenuScreen::Settings;
    view.settings.section = 24;
    let pack = fixture();
    let mut state = Snapshot {
        active: vec![pack.clone()],
        selection: vec![resource_pack::ActivePack {
            settings: Default::default(),
            id: pack.id,
            subpack: "high".into(),
            revision: 0,
        }],
        selected: Some((true, 0)),
        details_expanded: Some((true, 0)),
        applied_selection: Some(Vec::new()),
        memory_tier: 2,
        ..Snapshot::default()
    };
    view.global_resources = Arc::new(state.clone());
    let mut runtime = UiRuntime::new(1);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("../.local/assets/compiled/vanilla-v1.mcbelang");
    if let Ok(bytes) = std::fs::read(root)
        && let Ok(lang) = assets::RuntimeLangCatalog::decode(&bytes)
    {
        runtime.set_lang_catalog(Arc::new(lang));
    }
    presentation.set_menu_view(Some(view.clone()));
    let input = presentation
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    snapshot::write(&input, "global-resources");
    let mut nodes = Vec::new();
    let mut next = 1;
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        None,
    );
    presentation
        .append_menu(&runtime, &mut nodes, &mut next, metrics, 1280.0, 720.0)
        .unwrap();
    let labels = pack_harness::drawn_texts(&nodes);
    assert!(
        labels.iter().any(|text| text.contains("Copper Test Pack")),
        "pack name must be visible: {labels:?}"
    );
    let actions = &presentation.menu.menu_hit_targets;
    assert!(
        actions
            .iter()
            .any(|(action, _)| *action == MenuAction::GlobalResources(Action::Deactivate(0))),
        "deactivate action must render"
    );
    assert!(
        actions
            .iter()
            .any(|(action, _)| *action == MenuAction::GlobalResources(Action::Import)),
        "import action must remain available"
    );
    assert!(
        actions
            .iter()
            .any(|(action, _)| *action == MenuAction::GlobalResources(Action::Apply)),
        "apply action must remain available"
    );
    let sidebar = actions
        .iter()
        .find_map(|(action, bounds)| {
            matches!(action, MenuAction::SettingsSection(_)).then_some(*bounds)
        })
        .expect("resource settings must retain the settings sidebar");
    let sidebar_point = ui::UiPoint::new(
        (sidebar.min().x() + sidebar.max().x()) * 0.5,
        (sidebar.min().y() + sidebar.max().y()) * 0.5,
    )
    .unwrap();
    assert!(presentation.scroll_menu(sidebar_point, -1.0, false));
    state.settings = Some(0);
    view.global_resources = Arc::new(state.clone());
    presentation.set_menu_view(Some(view.clone()));
    let input = presentation
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    snapshot::write(&input, "global-resource-settings");
    nodes.clear();
    next = 1;
    let actions = presentation
        .append_menu(&runtime, &mut nodes, &mut next, metrics, 1280.0, 720.0)
        .unwrap();
    let labels = pack_harness::drawn_texts(&nodes);
    assert!(
        labels.iter().any(|text| text.contains("High resolution")),
        "the OreUI picker must show the selected variant: {labels:?}"
    );
    for action in [
        Action::CloseSettings,
        Action::Subpack(0),
        Action::Subpack(1),
    ] {
        assert!(
            actions
                .iter()
                .any(|(found, _)| *found == MenuAction::GlobalResources(action)),
            "the pack variant choices must remain interactive: {action:?}; {actions:?}"
        );
    }
    assert!(
        actions.iter().all(|(action, _)| matches!(
            action,
            MenuAction::GlobalResources(Action::CloseSettings | Action::Subpack(_))
        )),
        "the overlay must exclusively own input: {actions:?}"
    );
    assert!(
        presentation.visible_menu_actions().all(|action| matches!(
            action,
            MenuAction::GlobalResources(Action::CloseSettings | Action::Subpack(_))
        )),
        "background settings controls must not enter keyboard or controller focus"
    );
    let offsets = presentation.menu.menu_scrolls.offsets().clone();
    presentation.scroll_menu(sidebar_point, -1.0, false);
    assert!(
        offsets
            .iter()
            .all(|(key, offset)| presentation.menu.menu_scrolls.offsets().get(key) == Some(offset)),
        "scroll input over the overlay must not move the settings panels beneath it"
    );
    state.settings = None;
    view.global_resources = Arc::new(state);
    presentation.set_menu_view(Some(view));
    nodes.clear();
    next = 1;
    let actions = presentation
        .append_menu(&runtime, &mut nodes, &mut next, metrics, 1280.0, 720.0)
        .unwrap();
    assert!(
        actions
            .iter()
            .any(|(action, _)| *action == MenuAction::GlobalResources(Action::Deactivate(0))),
        "closing pack settings must restore the resource list's actions"
    );
}

/// Builds an original test raster for a known HUD texture path.
fn test_raster() -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(24, 24, image::Rgba([235, 110, 35, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn live_hud_texture_and_definition_swap_reverts_without_session_change() {
    let mut player_runtime = player_state::PlayerState::new(7);

    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping live_hud_texture_and_definition_swap_reverts_without_session_change: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let mut runtime = UiRuntime::new(7);
    player_runtime
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    let dpi = ui::DpiScale::new(1.0).unwrap();
    let before = presentation
        .build(&player_runtime, &runtime, 0, [1280, 720], dpi)
        .unwrap();
    let before_image = snapshot::rasterize(&before);
    snapshot::write(&before, "hud-before");
    let definition = br##"{"namespace":"hud","root_panel":{"modifications":[{"array_name":"controls","operation":"insert_back","value":[{"live_pack_marker":{"type":"image","texture":"textures/ui/cinnabar_live_marker","size":[96,32],"offset":[0,40],"anchor_from":"top_middle","anchor_to":"top_middle","layer":100}}]}]}}"##.to_vec();
    let pack = super::ServerUiPack {
        item_glint: None,
        blank_effect_icons: Default::default(),
        screen_settings: None,
        builtin_screen_catalog: None,
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/live_reload.json"]}"#.to_vec(),
            ),
            ("ui/live_reload.json".into(), definition),
        ]],
        textures: vec![
            ("textures/ui/cinnabar_live_marker.png".into(), test_raster()),
            ("textures/ui/hotbar_0.png".into(), test_raster()),
        ],
        catalog: None,
        view: None,
    }
    .prepare_catalog(&presentation.pack_catalog_base().unwrap());
    let retired = Arc::downgrade(&pack);
    runtime.set_server_ui(Some(pack));
    let after = presentation
        .build(&player_runtime, &runtime, 0, [1280, 720], dpi)
        .unwrap();
    snapshot::write(&after, "hud-after");
    assert!(
        presentation
            .hud_draw_nodes()
            .iter()
            .any(|node| node.name == "live_pack_marker"),
        "the registered pack definition must reach the HUD"
    );
    assert_ne!(
        before_image,
        snapshot::rasterize(&after),
        "pack definition and raster must affect the HUD"
    );
    runtime.set_server_ui(None);
    let removed = presentation
        .build(&player_runtime, &runtime, 0, [1280, 720], dpi)
        .unwrap();
    snapshot::write(&removed, "hud-removed");
    assert_eq!(
        before_image,
        snapshot::rasterize(&removed),
        "removal resolves the original catalog and art"
    );
    assert_eq!(runtime.session_id(), 7, "no session replacement");
    assert!(
        retired.upgrade().is_none(),
        "old pack data is retired after the frame swap"
    );
}

fn colored_raster(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(width, height, image::Rgba(rgba))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn custom_pack_hotbar_toggle_and_pack_reorder_refresh_hud_live() {
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping custom_pack_hotbar_toggle_and_pack_reorder_refresh_hud_live: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let mut player_runtime = player_state::PlayerState::new(7);
    player_runtime
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    let mut runtime = UiRuntime::new(7);
    let dpi = ui::DpiScale::new(1.0).unwrap();
    let base_catalog = presentation.pack_catalog_base().unwrap();
    let definition = br##"{"namespace":"hud","root_panel":{"modifications":[{"array_name":"controls","operation":"insert_back","value":[{"live_pack_marker":{"type":"image","texture":"textures/ui/cinnabar_live_marker","size":[48,16],"offset":[0,40],"anchor_from":"top_middle","anchor_to":"top_middle","layer":100}}]}]}}"##.to_vec();
    let ui_layers = vec![vec![
        (
            "ui/_ui_defs.json".into(),
            br#"{"ui_defs":["ui/live_reload.json"]}"#.to_vec(),
        ),
        ("ui/live_reload.json".into(), definition),
    ]];
    let marker_only = super::ServerUiPack {
        ui_layers: ui_layers.clone(),
        textures: vec![(
            "textures/ui/cinnabar_live_marker.png".into(),
            colored_raster(16, 16, [40, 180, 220, 255]),
        )],
        ..super::ServerUiPack::default()
    }
    .prepare_catalog(&base_catalog);
    runtime.set_server_ui(Some(marker_only));
    let vanilla_hotbar_with_marker = snapshot::rasterize(
        &presentation
            .build(&player_runtime, &runtime, 0, [1280, 720], dpi)
            .unwrap(),
    );

    let make_hotbar_pack = |rgba: [u8; 4]| {
        let mut textures = vec![(
            "textures/ui/cinnabar_live_marker.png".into(),
            colored_raster(16, 16, [40, 180, 220, 255]),
        )];
        for role in assets::HudTextureRole::HOTBAR_ROLES {
            let [width, height] = role.expected_size();
            textures.push((
                role.source_path().to_owned(),
                colored_raster(width, height, rgba),
            ));
        }
        super::ServerUiPack {
            ui_layers: ui_layers.clone(),
            textures,
            ..super::ServerUiPack::default()
        }
        .prepare_catalog(&base_catalog)
    };

    // Default (enabled): pack overrides hotbar sprites alongside the marker.
    runtime.set_server_ui(Some(make_hotbar_pack([235, 110, 35, 255])));
    let pack_a_enabled = snapshot::rasterize(
        &presentation
            .build(&player_runtime, &runtime, 1, [1280, 720], dpi)
            .unwrap(),
    );
    assert_ne!(
        pack_a_enabled, vanilla_hotbar_with_marker,
        "enabled custom pack hotbar must override vanilla hotbar pixels"
    );

    // Toggling off reverts the hotbar to vanilla immediately while keeping non-hotbar pack HUD.
    let mut settings = launcher::menu::settings_options::SettingsOptions::default();
    let toggle_index = launcher::menu::settings_options::SettingId::CustomPackHotbar.index();
    settings.set(toggle_index, 0);
    assert!(presentation.set_chat_settings_snapshot((Arc::new(settings.clone()), None)));
    let pack_a_disabled = snapshot::rasterize(
        &presentation
            .build(&player_runtime, &runtime, 2, [1280, 720], dpi)
            .unwrap(),
    );
    assert_eq!(
        pack_a_disabled, vanilla_hotbar_with_marker,
        "disabling custom pack hotbar must restore vanilla hotbar while retaining other pack UI"
    );

    // Re-enabling and reordering to another pack updates the hotbar immediately without restart.
    settings.set(toggle_index, 1);
    assert!(presentation.set_chat_settings_snapshot((Arc::new(settings), None)));
    runtime.set_server_ui(Some(make_hotbar_pack([35, 210, 120, 255])));
    let pack_b_enabled = snapshot::rasterize(
        &presentation
            .build(&player_runtime, &runtime, 3, [1280, 720], dpi)
            .unwrap(),
    );
    assert_ne!(pack_b_enabled, pack_a_disabled);
    assert_ne!(
        pack_b_enabled, pack_a_enabled,
        "reordered/replaced pack hotbar must apply immediately"
    );
    assert_eq!(runtime.session_id(), 7);
}

#[test]
fn gui_png_only_pack_themes_hud_hotbar_and_subpack_uidx_respects_toggle() {
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping gui_png_only_pack_themes_hud_hotbar_and_subpack_uidx_respects_toggle: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let mut player_runtime = player_state::PlayerState::new(7);
    player_runtime
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    let mut runtime = UiRuntime::new(7);
    let dpi = ui::DpiScale::new(1.0).unwrap();
    let base_catalog = presentation.pack_catalog_base().unwrap();
    let vanilla_image = snapshot::rasterize(
        &presentation
            .build(&player_runtime, &runtime, 0, [1280, 720], dpi)
            .unwrap(),
    );

    // 2x HD gui.png (512x512) with distinct hotbar bar [0..182,0..22] and selector [0..24,22..46].
    let mut sheet = image::RgbaImage::new(512, 512);
    for y in 0..44u32 {
        for x in 0..364u32 {
            sheet.put_pixel(x, y, image::Rgba([220, 40, 140, 255]));
        }
    }
    for y in 44..92u32 {
        for x in 0..48u32 {
            sheet.put_pixel(x, y, image::Rgba([40, 220, 240, 255]));
        }
    }
    let mut sheet_bytes = std::io::Cursor::new(Vec::new());
    sheet
        .write_to(&mut sheet_bytes, image::ImageFormat::Png)
        .unwrap();
    let gui_png = sheet_bytes.into_inner();

    // Pack with ONLY textures/gui/gui.png (no textures/ui/hotbar_*).
    let gui_only_pack = super::ServerUiPack {
        view: Some(resource_pack::test_support::pack_view(&[(
            "textures/gui/gui.png".into(),
            gui_png.clone(),
        )])),
        ..super::ServerUiPack::default()
    }
    .prepare_catalog(&base_catalog);

    runtime.set_server_ui(Some(gui_only_pack));
    let pack_enabled = snapshot::rasterize(
        &presentation
            .build(&player_runtime, &runtime, 1, [1280, 720], dpi)
            .unwrap(),
    );
    assert_ne!(
        pack_enabled, vanilla_image,
        "textures/gui/gui.png must theme the in-game hotbar when CustomPackHotbar is enabled"
    );

    // Turning CustomPackHotbar OFF must restore the exact vanilla HUD live.
    let mut settings = launcher::menu::settings_options::SettingsOptions::default();
    let toggle_index = launcher::menu::settings_options::SettingId::CustomPackHotbar.index();
    settings.set(toggle_index, 0);
    assert!(presentation.set_chat_settings_snapshot((Arc::new(settings.clone()), None)));
    let pack_disabled = snapshot::rasterize(
        &presentation
            .build(&player_runtime, &runtime, 2, [1280, 720], dpi)
            .unwrap(),
    );
    assert_eq!(
        pack_disabled, vanilla_image,
        "turning CustomPackHotbar OFF must restore vanilla hotbar pixels even with gui.png active"
    );

    // Turning CustomPackHotbar back ON restores the gui.png hotbar without restarting.
    settings.set(toggle_index, 1);
    assert!(presentation.set_chat_settings_snapshot((Arc::new(settings), None)));
    let pack_reenabled = snapshot::rasterize(
        &presentation
            .build(&player_runtime, &runtime, 3, [1280, 720], dpi)
            .unwrap(),
    );
    assert_eq!(pack_reenabled, pack_enabled);

    // Verify a subpack archive with ui/_ui_defs.json + .uidx + ui/hud_screen.json reaches HUD.
    let id = "00000000-0000-0000-0000-000000000099";
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}],"subpacks":[{{"folder_name":"pvp","name":"PvP","memory_tier":0}}]}}"#
    );
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let defs = br#"{"ui_defs":["./custom\\pvp_hotbar.uidx"]}"#;
    let uidx = br##"{"namespace":"pvp","marker":{"type":"image","texture":"textures/ui/cinnabar_live_marker","size":[32,16],"anchor_from":"top_middle","anchor_to":"top_middle","offset":[0,48],"layer":100}}"##;
    let hud_screen = br#"{"namespace":"hud","root_panel":{"modifications":[{"array_name":"controls","operation":"insert_back","value":[{"pvp_subpack_marker@pvp.marker":{}}]}]}}"#;
    let marker = colored_raster(16, 16, [255, 220, 40, 255]);
    for (path, bytes) in [
        ("manifest.json", manifest.as_bytes()),
        ("subpacks/PvP/ui/_ui_defs.json", defs.as_slice()),
        ("subpacks/PvP/custom/pvp_hotbar.uidx", uidx.as_slice()),
        ("subpacks/PvP/ui/hud_screen.json", hud_screen.as_slice()),
        ("subpacks/PvP/textures/gui/gui.png", gui_png.as_slice()),
        (
            "subpacks/PvP/textures/ui/cinnabar_live_marker.png",
            marker.as_slice(),
        ),
    ] {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zip, bytes).unwrap();
    }
    let archive_bytes = zip.finish().unwrap().into_inner();
    let subpack_view = resource_pack::LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(vec![
            protocol::ResourcePackArchive::unencrypted(
                id.parse().unwrap(),
                "1.0.0".into(),
                "pvp".into(),
                archive_bytes,
            ),
        ]),
    ));
    let subpack_defs =
        json_ui::Catalog::declared_paths(&subpack_view.read("ui/_ui_defs.json").unwrap()).unwrap();
    let mut layer_files = vec![
        (
            "ui/_ui_defs.json".to_owned(),
            subpack_view.read("ui/_ui_defs.json").unwrap().into_vec(),
        ),
        (
            "ui/hud_screen.json".to_owned(),
            subpack_view.read("ui/hud_screen.json").unwrap().into_vec(),
        ),
    ];
    for path in subpack_defs {
        let bytes = subpack_view.read(&path).unwrap().into_vec();
        layer_files.push((path, bytes));
    }
    let subpack_pack = super::ServerUiPack {
        ui_layers: vec![layer_files],
        view: Some(subpack_view),
        ..super::ServerUiPack::default()
    }
    .prepare_catalog(&base_catalog);

    runtime.set_server_ui(Some(subpack_pack));
    let _ = presentation
        .build(&player_runtime, &runtime, 4, [1280, 720], dpi)
        .unwrap();
    assert!(
        presentation
            .hud_draw_nodes()
            .iter()
            .any(|node| node.name == "pvp_subpack_marker"),
        "subpack .uidx + hud_screen.json patch must reach the HUD"
    );
}
