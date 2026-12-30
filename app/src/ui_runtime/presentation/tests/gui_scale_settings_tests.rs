use bevy::{
    prelude::{App, MinimalPlugins, Update, With},
    window::{PrimaryWindow, Window, WindowResolution},
};
use client_shell::ui_resources::UiPresentationResource;
use ui::{DpiScale, UiPoint};

use client_ui::test_support::{engine_presentation, fixture_hud};
use client_ui::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};
use ui_engine::test_support::fixture_font;
use {
    client_shell::{menu::MenuRuntime, settings_runtime::gui_scale::apply_gui_scale_setting},
    launcher::menu::{MenuAction, MenuScreen},
};

fn settings_app(visible: bool, preference: Option<u8>) -> App {
    let mut menu = MenuRuntime::new(visible, 2, "Player".to_owned());
    menu.activate(MenuAction::SettingsScale(ui::GuiScalePercent::DEFAULT));
    menu.set_gui_scale_preference(preference);
    let presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(menu)
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(Update, apply_gui_scale_setting);
    app.world_mut().spawn((
        Window {
            resolution: WindowResolution::new(1920, 1080),
            ..Default::default()
        },
        PrimaryWindow,
    ));
    app.update();
    app
}

fn build_menu(app: &mut App, physical: [u32; 2], dpi: f32) -> render_model::UiRenderInput {
    {
        let world = app.world_mut();
        let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        windows
            .single_mut(world)
            .unwrap()
            .resolution
            .set_physical_resolution(physical[0], physical[1]);
    }
    app.update();
    let view = app.world().resource::<MenuRuntime>().view();
    app.world_mut().resource_scope(
        |world, mut presentation: bevy::prelude::Mut<UiPresentationResource>| {
            presentation.set_menu_view(Some(view));
            presentation
                .build(
                    world.resource::<client_state::PlayerRuntime>(),
                    &UiRuntime::new(1),
                    0,
                    physical,
                    DpiScale::new(dpi).unwrap(),
                )
                .unwrap()
        },
    )
}

fn largest_font_quad_height(input: &render_model::UiRenderInput) -> f32 {
    input
        .batches
        .iter()
        .filter(|batch| batch.texture_page == 0)
        .flat_map(|batch| {
            let start = batch.first_index as usize;
            let end = start + batch.index_count as usize;
            input.indices[start..end]
                .as_chunks::<6>()
                .0
                .iter()
                .map(|indices| {
                    let positions = indices
                        .iter()
                        .map(|index| input.vertices[*index as usize].position[1]);
                    let bottom = positions.clone().fold(f32::NEG_INFINITY, f32::max);
                    let top = positions.fold(f32::INFINITY, f32::min);
                    bottom - top
                })
        })
        .fold(0.0, f32::max)
}

/// The most common glyph quad height: body text, whose style is the same in every layout width.
fn body_glyph_height(input: &render_model::UiRenderInput) -> f32 {
    let mut counts = std::collections::BTreeMap::<u32, usize>::new();
    for batch in input.batches.iter().filter(|batch| batch.texture_page == 0) {
        let start = batch.first_index as usize;
        let end = start + batch.index_count as usize;
        for quad in input.indices[start..end].as_chunks::<6>().0 {
            let ys = quad
                .iter()
                .map(|index| input.vertices[*index as usize].position[1]);
            let height =
                ys.clone().fold(f32::NEG_INFINITY, f32::max) - ys.fold(f32::INFINITY, f32::min);
            *counts.entry(height.to_bits()).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map_or(0.0, |(bits, _)| f32::from_bits(bits))
}

/// Picks a complete visible toggle, rather than a fragment clipped by the scroll viewport.
fn native_toggle(app: &App) -> MenuAction {
    let presentation = app.world().resource::<UiPresentationResource>();
    client_ui::test_support::menu_hit_targets(presentation)
        .iter()
        .filter(|(action, _)| {
            matches!(action, MenuAction::SettingsOption(index, _)
            if matches!(launcher::menu::settings_options::SETTINGS_OPTIONS[usize::from(*index)].kind,
                launcher::menu::settings_options::SettingKind::Toggle))
        })
        .max_by(|(_, left), (_, right)| left.height().total_cmp(&right.height()))
        .expect("the initial native Settings category renders a toggle")
        .0
}

/// Measures `toggle` alone, because help text makes some toggles taller than others.
fn native_toggle_height(app: &App, toggle: MenuAction, dpi: DpiScale) -> f32 {
    let presentation = app.world().resource::<UiPresentationResource>();
    let (action, bounds) = client_ui::test_support::menu_hit_targets(presentation)
        .iter()
        .find(|(action, _)| *action == toggle)
        .expect("the toggle stays on screen");
    let physical_centre = [
        (bounds.min().x() + bounds.max().x()) / 2.0 * dpi.get(),
        (bounds.min().y() + bounds.max().y()) / 2.0 * dpi.get(),
    ];
    assert_eq!(
        presentation.hit_test_menu(UiPoint::from_physical(physical_centre, dpi).unwrap()),
        Some(*action),
        "physical pointer conversion selects the rendered native control"
    );
    bounds.height() * dpi.get()
}

#[test]
fn gui_scale_minimum_on_high_dpi_resizes_native_menu_text_controls_and_pointer() {
    let dpi = DpiScale::new(2.0).unwrap();
    let point = UiPoint::new(120.0, 90.0).unwrap();
    // Half scale fits above the menu floor at 1080p. At 720p the normal scale is already the
    // floor, so the menu keeps its size while gameplay coordinates still follow the setting.
    for (physical, menu_ratio) in [([1920, 1080], 0.5), ([1280, 720], 1.0)] {
        let mut app = settings_app(true, None);
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .activate(MenuAction::Navigate(MenuScreen::Settings));
        let before = build_menu(&mut app, physical, dpi.get());
        let toggle = native_toggle(&app);
        let before_toggle = native_toggle_height(&app, toggle, dpi);
        let before_pointer = app
            .world()
            .resource::<UiPresentationResource>()
            .inventory_gui_point(point, physical, dpi.get())
            .unwrap();
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .activate(MenuAction::SettingsScale(
                ui::GuiScalePercent::new(50).unwrap(),
            ));
        let after = build_menu(&mut app, physical, dpi.get());
        assert!(largest_font_quad_height(&before) > 0.0);
        assert_eq!(
            largest_font_quad_height(&after),
            largest_font_quad_height(&before) * menu_ratio,
            "menu text at {physical:?} with a platform DPI of 2"
        );
        assert_eq!(
            native_toggle_height(&app, toggle, dpi),
            before_toggle * menu_ratio,
            "menu controls at {physical:?} with a platform DPI of 2"
        );
        if menu_ratio < 1.0 {
            assert_ne!(before.revision, after.revision);
        }
        let presentation = app.world().resource::<UiPresentationResource>();
        assert_eq!(
            presentation
                .inventory_gui_point(point, physical, dpi.get())
                .unwrap(),
            [before_pointer[0] * 2.0, before_pointer[1] * 2.0],
            "gameplay pointer at {physical:?}"
        );
    }
}

#[test]
fn viewport_text_metrics_cover_supported_dpi_and_native_gui_scale_bounds() {
    for dpi in [DpiScale::MIN, 2.0, DpiScale::MAX] {
        for gui in [1, ui::gui_scale([3840, 2160], None) as u8] {
            let metrics = client_ui::test_support::text_metrics(
                [3840, 2160],
                DpiScale::new(dpi).unwrap(),
                Some(gui),
            );
            assert_eq!(
                client_ui::test_support::text_scale(&metrics).get()
                    * ui::FONT_DESIGN_PIXEL_TEXELS as f32
                    * dpi,
                gui as f32,
                "derived font scale preserves physical GUI scale {gui} at DPI {dpi}"
            );
            for factor in [0.5, 0.75, 1.5] {
                let styled = client_ui::test_support::text_scale(&metrics).get() * factor;
                assert_eq!(ui::UiScale::new_display(styled).unwrap().get(), styled);
            }
        }
    }
}

#[test]
fn gui_scale_video_action_resizes_rendered_menu_text_and_keeps_hits_aligned() {
    let mut app = settings_app(true, None);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::Navigate(MenuScreen::Settings));
    let before = build_menu(&mut app, [1920, 1080], 1.0);
    let before_height = largest_font_quad_height(&before);
    assert!(before_height > 0.0, "the menu renders text");

    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::SettingsScale(
            ui::GuiScalePercent::new(75).unwrap(),
        ));
    app.update();
    let after = build_menu(&mut app, [1920, 1080], 1.0);
    assert_eq!(largest_font_quad_height(&after), before_height / 4.0 * 3.0);
    assert_ne!(before.revision, after.revision);

    let presentation = app.world().resource::<UiPresentationResource>();
    assert!(!client_ui::test_support::menu_hit_targets(presentation).is_empty());
    for (action, bounds) in client_ui::test_support::menu_hit_targets(presentation) {
        let centre = UiPoint::new(
            (bounds.min().x() + bounds.max().x()) / 2.0,
            (bounds.min().y() + bounds.max().y()) / 2.0,
        )
        .unwrap();
        assert_eq!(presentation.hit_test_menu(centre), Some(*action));
    }
}

#[test]
fn gui_scale_video_action_updates_inventory_pointer_coordinates_while_menu_is_hidden() {
    let mut app = settings_app(false, None);
    let point = UiPoint::new(300.0, 180.0).unwrap();
    let physical = [1920, 1080];
    let dpi = 1.5;
    let before = app
        .world()
        .resource::<UiPresentationResource>()
        .inventory_gui_point(point, physical, dpi)
        .unwrap();

    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::SettingsScale(
            ui::GuiScalePercent::new(75).unwrap(),
        ));
    app.update();
    let after = app
        .world()
        .resource::<UiPresentationResource>()
        .inventory_gui_point(point, physical, dpi)
        .unwrap();
    assert_eq!(after, [before[0] * 4.0 / 3.0, before[1] * 4.0 / 3.0]);
    assert!(!app.world().resource::<MenuRuntime>().is_visible());
}

#[test]
fn gui_scale_keeps_the_saved_percentage_after_resize() {
    let mut app = settings_app(true, None);
    let automatic = build_menu(&mut app, [1920, 1080], 1.0);
    let smaller = build_menu(&mut app, [1280, 720], 1.0);
    // OreUI fits its scale to the window, so sizes order rather than double.
    assert!(
        body_glyph_height(&automatic) > body_glyph_height(&smaller),
        "automatic scale responds to the current physical window dimensions"
    );

    build_menu(&mut app, [1920, 1080], 1.0);
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::SettingsScale(
            ui::GuiScalePercent::new(50).unwrap(),
        ));
    app.update();
    let capped = build_menu(&mut app, [1280, 720], 1.0);
    assert_eq!(
        body_glyph_height(&capped),
        body_glyph_height(&smaller),
        "menu text at the readable floor does not shrink further"
    );
    let hud_scale = |app: &App, physical| {
        app.world()
            .resource::<UiPresentationResource>()
            .effective_gui_scale(physical)
    };
    assert_eq!(
        hud_scale(&app, [1280, 720]),
        ui::gui_scale([1280, 720], None) as f32 / 2.0,
        "the HUD follows the saved percentage below the menu floor"
    );
    let menu = app.world().resource::<MenuRuntime>();
    assert_eq!(menu.view().gui_scale_percent.get(), 50);
    assert!(menu.view().gui_scale_modified);
    let restored = build_menu(&mut app, [1920, 1080], 1.0);
    assert!(body_glyph_height(&restored) < body_glyph_height(&automatic));
    assert_eq!(
        hud_scale(&app, [1920, 1080]),
        ui::gui_scale([1920, 1080], None) as f32 / 2.0
    );
    let menu = app.world().resource::<MenuRuntime>();
    assert_eq!(menu.view().gui_scale_percent.get(), 50);
}

#[test]
fn gui_scale_video_action_relayouts_cached_engine_hud_at_the_new_scale() {
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping gui_scale_video_action_relayouts_cached_engine_hud_at_the_new_scale: fixture unavailable; requires installed local carriers (make assets)"
        );
        return; // The real JSON-UI carrier is local and never committed.
    };
    *presentation.hud_frame_mut() = super::super::HudFrame {
        first_person: true,
        ..Default::default()
    };
    let mut app = settings_app(false, None);
    app.insert_resource(UiPresentationResource(Box::new(presentation)));
    app.update();

    let runtime = UiRuntime::new(1);
    player_runtime
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    app.insert_resource(player_runtime);
    let physical = [1920, 1080];
    for (percent, physical_scale) in [(50, 2), (100, 4)] {
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .activate(MenuAction::SettingsScale(
                ui::GuiScalePercent::new(percent).unwrap(),
            ));
        app.update();
        app.world_mut().resource_scope(
            |world, mut presentation: bevy::prelude::Mut<UiPresentationResource>| {
                let player_runtime = world.resource::<client_state::PlayerRuntime>();
                let passes = presentation.hud_passes();
                let input = presentation
                    .build(
                        player_runtime,
                        &runtime,
                        0,
                        physical,
                        DpiScale::new(1.5).unwrap(),
                    )
                    .unwrap();
                assert_eq!(presentation.hud_passes(), passes + 1);
                assert_crosshair_size(&input, physical, physical_scale);
            },
        );
    }
}

/// Checks the physical size and pixel alignment of the cursor nearest the viewport center.
fn assert_crosshair_size(input: &render_model::UiRenderInput, physical: [u32; 2], scale: u8) {
    let size = assets::HudTextureRole::Crosshair
        .expected_size()
        .map(|side| side as f32 * f32::from(scale));
    let crosshair = input
        .vertices
        .as_chunks::<4>()
        .0
        .iter()
        .map(|quad| {
            quad.iter().fold(
                [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ],
                |bounds, vertex| {
                    [
                        bounds[0].min(vertex.position[0]),
                        bounds[1].min(vertex.position[1]),
                        bounds[2].max(vertex.position[0]),
                        bounds[3].max(vertex.position[1]),
                    ]
                },
            )
        })
        .find(|bounds| {
            bounds[2] - bounds[0] == size[0]
                && bounds[3] - bounds[1] == size[1]
                && ((bounds[0] + bounds[2]) / 2.0 - physical[0] as f32 / 2.0).abs() <= 0.5
                && ((bounds[1] + bounds[3]) / 2.0 - physical[1] as f32 / 2.0).abs() <= 0.5
        })
        .expect("the engine HUD renders its crosshair");
    for edge in crosshair {
        assert_eq!(edge, edge.round(), "the crosshair stays on physical pixels");
    }
}

#[test]
fn gui_scale_minimum_on_high_dpi_relayouts_cached_native_hud() {
    let mut player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping gui_scale_minimum_on_high_dpi_relayouts_cached_native_hud: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    *presentation.hud_frame_mut() = super::super::HudFrame {
        first_person: true,
        ..Default::default()
    };
    let mut app = settings_app(false, None);
    app.insert_resource(UiPresentationResource(Box::new(presentation)));
    let physical = [1280, 720];
    {
        let world = app.world_mut();
        let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        windows
            .single_mut(world)
            .unwrap()
            .resolution
            .set_physical_resolution(physical[0], physical[1]);
    }
    let runtime = UiRuntime::new(1);
    player_runtime
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    app.insert_resource(player_runtime);
    for (percent, scale) in [(100, 2), (50, 1), (100, 2)] {
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .activate(MenuAction::SettingsScale(
                ui::GuiScalePercent::new(percent).unwrap(),
            ));
        app.update();
        app.world_mut().resource_scope(
            |world, mut presentation: bevy::prelude::Mut<UiPresentationResource>| {
                let player_runtime = world.resource::<client_state::PlayerRuntime>();
                let passes = presentation.hud_passes();
                let input = presentation
                    .build(
                        player_runtime,
                        &runtime,
                        0,
                        physical,
                        DpiScale::new(2.0).unwrap(),
                    )
                    .unwrap();
                assert_eq!(presentation.hud_passes(), passes + 1);
                assert_crosshair_size(&input, physical, scale);
            },
        );
    }
}
