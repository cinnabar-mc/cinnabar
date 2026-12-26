//! Shared menu fixtures for renderer and app service integration tests.
use super::pack_harness::engine_presentation;
use std::{path::PathBuf, sync::Arc};
use ui::DpiScale;
use {
    crate::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime},
    launcher::menu::{MenuAction, MenuScreen, MenuView},
};

/// Draws the retained menu twice and returns the active hit actions.
pub fn draw_menu_actions(
    player_runtime: &player_state::PlayerState,
    presentation: &mut UiPresentationRuntime,
    view: &MenuView,
) -> Vec<MenuAction> {
    for _ in 0..2 {
        presentation.set_menu_view(Some(view.clone()));
        presentation
            .build(
                player_runtime,
                &UiRuntime::new(1),
                0,
                [1280, 720],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
    }
    presentation
        .menu
        .menu_hit_targets
        .iter()
        .map(|(action, _)| *action)
        .collect()
}

/// Creates a settings view without starting a session.
pub fn settings_view() -> MenuView {
    let mut view = launcher::menu::MenuView::new(true, "Steve".into());
    view.screen = MenuScreen::Settings;
    view
}

/// Resolves a settings selector using the production section map.
pub fn settings_section_index(variable: &str) -> Option<u8> {
    launcher::menu::settings_sections::SETTINGS_SECTIONS
        .iter()
        .find_map(|(name, index)| (*name == variable).then_some(*index))
}

/// Writes an offline menu frame, drawn once its artwork is resident, as `name`'s PNG.
#[expect(
    clippy::print_stderr,
    reason = "explains on stderr why a menu snapshot skips when the UI carrier fixture is absent"
)]
pub fn snapshot_menu(player_runtime: &player_state::PlayerState, view: &MenuView, name: &str) {
    let Some(mut presentation) = engine_presentation() else {
        eprintln!("skipping: UI carrier absent");
        return;
    };
    let mut runtime = UiRuntime::new(1);
    let lang = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("../.local/assets/compiled/vanilla-v1.mcbelang");
    if let Some(lang) = std::fs::read(lang)
        .ok()
        .and_then(|bytes| assets::RuntimeLangCatalog::decode(&bytes).ok())
    {
        runtime.set_lang_catalog(Arc::new(lang));
    }
    presentation.sync_menu_artwork(crate::ui_runtime::presentation::menu_artwork::view_paths(
        view,
    ));
    presentation.finish_menu_artwork();
    let dpi = DpiScale::new(2.0).unwrap();
    for _ in 0..2 {
        presentation.set_menu_view(Some(view.clone()));
        presentation
            .build(player_runtime, &runtime, 0, [2560, 1440], dpi)
            .unwrap();
    }
    presentation.set_menu_view(Some(view.clone()));
    let input = presentation
        .build(player_runtime, &runtime, 0, [2560, 1440], dpi)
        .unwrap();
    crate::ui_runtime::presentation::forms::snapshot::write(&input, name);
}

/// Reads the current menu hit rectangles for app input assertions.
pub fn menu_hit_targets(presentation: &UiPresentationRuntime) -> &[(MenuAction, ui::UiRect)] {
    &presentation.menu.menu_hit_targets
}

/// Reads an authored screen policy through the renderer's active catalog.
pub fn screen_settings(
    presentation: &UiPresentationRuntime,
    reference: &str,
) -> json_ui::ScreenSettings {
    let engine = presentation
        .engine
        .as_deref()
        .expect("fixture JSON-UI engine");
    engine.scene_settings(reference, engine.context())
}

/// Builds the actual per-frame text metrics for app rendering integration tests.
pub fn text_metrics(
    physical_size: [u32; 2],
    dpi: ui::DpiScale,
    preference: Option<u8>,
) -> ui_engine::text_metrics::TextMetrics {
    ui_engine::text_metrics::TextMetrics::for_viewport(physical_size, dpi, preference)
}

/// Reads the renderer's selected text scale without exposing mutable metrics.
pub fn text_scale(metrics: &ui_engine::text_metrics::TextMetrics) -> ui::UiScale {
    metrics.scale
}
