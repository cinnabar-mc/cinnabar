//! A mod's GUI scale drives the HUD, pointer mapping, text and retained menus together.

use super::*;
use crate::ui_runtime::UiRuntime;
use launcher::menu::{MenuScreen, MenuView};
use ui::DpiScale;

const WINDOW: [u32; 2] = [1280, 720];

/// The scale replaces the player's choice while set, lowered to fit the window.
#[test]
fn a_mod_scale_replaces_the_players_until_cleared() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let modifier = ui::GuiScaleModifier::Percent(ui::GuiScalePercent::new(175).unwrap());
    presentation.set_gui_scale_modifier(modifier);
    let scales = |presentation: &UiPresentationRuntime| {
        let metrics = presentation.text_metrics(WINDOW, DpiScale::new(1.0).unwrap());
        [metrics.gui_scale, metrics.native_gui_scale]
    };
    assert_eq!(presentation.effective_gui_scale(WINDOW), 3.5);
    assert_eq!(scales(&presentation), [3.5, 2.0]);
    presentation.set_gui_scale_preference(Some(1));
    assert_eq!(presentation.effective_gui_scale(WINDOW), 1.0);
    assert_eq!(scales(&presentation), [1.0, 1.0]);
    for (scale, effective) in [(1.5, 1.5), (0.5, 0.5), (8.0, 720.0 / 250.0)] {
        assert!(presentation.mod_ui_mut().set_gui_scale(Some(scale)));
        assert!(!presentation.mod_ui_mut().set_gui_scale(Some(scale)));
        assert_eq!(presentation.effective_gui_scale(WINDOW), effective);
        let dpi = 2.0;
        assert_eq!(
            presentation.hud_gui_viewport(WINDOW, dpi),
            Some([
                1280.0 / dpi / (effective / dpi),
                720.0 / dpi / (effective / dpi)
            ])
        );
        let point = presentation.hud_gui_point([30.0, 60.0], WINDOW, dpi);
        let [x, y] = point.expect("a point inside the HUD");
        assert!((x - 60.0 / effective).abs() < 1e-3 && (y - 120.0 / effective).abs() < 1e-3);
    }
    assert!(presentation.mod_ui_mut().set_gui_scale(None));
    assert_eq!(presentation.effective_gui_scale(WINDOW), 1.0);
    assert_eq!(presentation.gui_scale_preference(), Some(1));
    assert_eq!(presentation.gui_scale_modifier(), modifier);
    presentation.set_gui_scale_preference(None);
    assert_eq!(presentation.effective_gui_scale(WINDOW), 3.5);
    presentation.set_gui_scale_modifier(ui::GuiScaleModifier::LegacyOffset(-1));
    assert_eq!(presentation.effective_gui_scale(WINDOW), 1.0);
}

/// A retained menu repaints when a mod sets or clears the scale, and settles again after.
#[test]
fn a_mod_scale_repaints_a_retained_menu() {
    let Some(mut presentation) = super::super::forms::pack_harness::engine_presentation() else {
        eprintln!(
            "skipping a_mod_scale_repaints_a_retained_menu: missing local UI carrier (make assets)"
        );
        return;
    };
    let runtime = UiRuntime::new(0);
    let player = player_state::PlayerState::new(0);
    let mut view = MenuView::new(true, "Fixture".into());
    view.screen = MenuScreen::Settings;
    presentation.set_menu_view(Some(view));
    let mut millis = 0;
    let mut settled = |presentation: &mut UiPresentationRuntime| {
        for _ in 0..4 {
            millis += 500;
            let dpi = DpiScale::new(1.0).unwrap();
            presentation
                .build(&player, &runtime, millis, WINDOW, dpi)
                .unwrap();
        }
        let frame = (WINDOW, 1.0, presentation.safe_area);
        presentation
            .retained_menu_input(&runtime, frame)
            .expect("a settled menu is retained")
            .revision
    };
    let native = settled(&mut presentation);
    assert_eq!(settled(&mut presentation), native);
    presentation.mod_ui_mut().set_gui_scale(Some(1.5));
    let scaled = settled(&mut presentation);
    assert_ne!(scaled, native);
    presentation.mod_ui_mut().set_gui_scale(None);
    assert_ne!(settled(&mut presentation), scaled);
}
