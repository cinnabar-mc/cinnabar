//! Layout previews stay clear of the safe area and give way to popups over Settings.

use super::super::*;
use launcher::menu::{
    MenuAction, MenuScreen, MenuView,
    settings_options::{
        SettingsOptions,
        touch_layout::{
            TouchLayout, TouchLayoutAction as Action, TouchLayoutPreview, TouchProfile, TouchSetup,
        },
    },
};
use ui::{SafeArea, UiRect, UiVisual};

/// Settings showing an import of `settings`' touch setup.
fn importing(settings: &SettingsOptions) -> MenuView {
    let setup = TouchSetup::from_share_code(&settings.touch_setup().share_code()).unwrap();
    let mut view = MenuView::new(true, "Player".into());
    view.screen = MenuScreen::Settings;
    view.touch_available = true;
    view.touch_layout.preview = Some(TouchLayoutPreview::Import(setup));
    view
}

/// Paints `view` in a window of `size`, returning its nodes and window-logical hit targets.
fn draw(
    p: &mut UiPresentationRuntime,
    view: MenuView,
    size: [u32; 2],
) -> (Vec<UiNode>, Vec<(MenuAction, UiRect)>) {
    draw_at(p, view, size, 1.)
}

/// Draws the settings surface with the player's HUD scale and the device's logical viewport.
fn draw_at(
    p: &mut UiPresentationRuntime,
    view: MenuView,
    size: [u32; 2],
    dpi: f32,
) -> (Vec<UiNode>, Vec<(MenuAction, UiRect)>) {
    p.set_menu_view(Some(view));
    let metrics = p.text_metrics(size, ui::DpiScale::new(dpi).unwrap());
    let width = size[0] as f32 / dpi - p.safe_area.left() - p.safe_area.right();
    let height = size[1] as f32 / dpi - p.safe_area.top() - p.safe_area.bottom();
    let mut nodes = Vec::new();
    let hits = p
        .append_menu(
            &UiRuntime::new(1),
            &mut nodes,
            &mut 1,
            metrics,
            width,
            height,
        )
        .unwrap();
    (nodes, hits)
}

/// Checks the painted label independently of its button's hit area.
fn assert_readable(nodes: &[UiNode], label: &str, dpi: f32) {
    assert!(
        nodes.iter().any(|node| {
            matches!(node.visual(), UiVisual::Text { layout, .. }
            if layout.glyphs().iter().map(|glyph| glyph.codepoint).eq(label.chars()))
                && node.bounds().height() * dpi >= 12.
        }),
        "{label} must be readable at {dpi}x"
    );
}

#[test]
fn one_percent_touch_editor_keeps_save_and_cancel_reachable() {
    let mut p = crate::test_support::mini_engine_presentation();
    p.set_gui_scale_modifier(ui::GuiScaleModifier::Percent(
        ui::GuiScalePercent::new(1).unwrap(),
    ));
    let mut view = MenuView::new(true, "Player".into());
    view.screen = MenuScreen::Settings;
    view.touch_available = true;
    view.touch_editor_open = true;
    for (size, dpi) in [([2400, 1080], 3.), ([1080, 2400], 3.), ([1920, 1080], 1.)] {
        let (nodes, _) = draw_at(&mut p, view.clone(), size, dpi);
        // Chat has a fixed GUI width, while movement buttons size to the viewport.
        let chat = p.touch_editor_card_index("chat").unwrap();
        let bounds = p
            .touch_editor_action_bounds(&format!("hud.card:{chat}"))
            .unwrap();
        assert!(
            bounds[2] * dpi < 2.,
            "Chat must follow HUD scale: {bounds:?}"
        );
        for (action, label) in [("hud.save", "Save"), ("hud.cancel", "Cancel")] {
            let [x, y, w, h] = p.touch_editor_action_bounds(action).unwrap();
            assert!(
                w * dpi >= 64. && h * dpi >= 44.,
                "{action}: {w} × {h} at {dpi}x"
            );
            assert!(
                x >= 0.
                    && y >= 0.
                    && (x + w) * dpi <= size[0] as f32
                    && (y + h) * dpi <= size[1] as f32
            );
            assert_eq!(
                p.touch_editor_action_at([x + w / 2., y + h / 2.])
                    .as_deref(),
                Some(action)
            );
            assert_readable(&nodes, label, dpi);
        }
    }
}

#[test]
fn one_percent_touch_previews_keep_footer_labels_readable() {
    let mut p = crate::test_support::mini_engine_presentation();
    p.set_gui_scale_modifier(ui::GuiScaleModifier::Percent(
        ui::GuiScalePercent::new(1).unwrap(),
    ));
    let mut view = importing(&SettingsOptions::default());
    for label in ["Apply", "Done"] {
        let (nodes, hits) = draw_at(&mut p, view.clone(), [2400, 1080], 3.);
        assert_readable(&nodes, label, 3.);
        assert!(hits.iter().all(|(_, bounds)| bounds.height() >= 44.));
        let stage = p.screens.touch_preview.frame.as_ref().unwrap();
        assert!(stage.scale <= p.effective_gui_scale([2400, 1080]) / 3.);
        view.touch_layout.preview = Some(TouchLayoutPreview::Share);
    }
}

/// A Discord approval must stay visible and answerable over a preview and over the editor.
#[test]
fn join_requests_replace_the_preview_and_editor_targets() {
    let mut p = crate::test_support::mini_engine_presentation();
    let mut previewing = importing(&SettingsOptions::default());
    previewing.join_request = Some("Alex".into());
    let mut editing = previewing.clone();
    editing.touch_layout.preview = None;
    editing.touch_editor_open = true;
    for view in [previewing, editing] {
        let (_, hits) = draw(&mut p, view, [854, 480]);
        for answer in [true, false] {
            assert!(
                hits.iter()
                    .any(|(action, _)| *action == MenuAction::JoinRequest(answer)),
                "{hits:?}"
            );
        }
        assert!(
            hits.iter()
                .all(|(action, _)| matches!(action, MenuAction::JoinRequest(_))),
            "{hits:?}"
        );
    }
}

#[test]
fn previewed_controls_fit_between_the_safe_edges_and_the_buttons() {
    let mut source = SettingsOptions::default();
    source.switch_touch_profile(TouchProfile::Bridging);
    let mut p = crate::test_support::mini_engine_presentation();
    for (size, insets) in [
        ([854, 480], [34., 0., 24., 12.]),
        ([720, 1600], [0., 28., 0., 18.]),
    ] {
        let [left, top, right, bottom] = insets;
        p.set_safe_area(SafeArea::new(left, top, right, bottom).unwrap());
        let (_, hits) = draw(&mut p, importing(&source), size);
        let actions: Vec<_> = hits.iter().map(|(action, _)| *action).collect();
        assert_eq!(
            actions,
            [Action::ClosePreview, Action::Apply].map(MenuAction::TouchLayout)
        );
        let focus: Vec<_> = p
            .settings_focus_geometry()
            .0
            .iter()
            .map(|target| (target.action, target.bounds))
            .collect();
        assert_eq!(focus, hits, "keyboard and gamepad focus follow the buttons");
        let window = size.map(|side| side as f32);
        let buttons_top = hits[0].1.min().y();
        assert!(hits[0].1.max().y() <= window[1] - bottom);
        let frame = p.screens.touch_preview.frame.as_ref().unwrap();
        let mut controls = 0;
        for hit in frame.hits.iter() {
            let Some(id) =
                control_id(hit.pressed.as_deref()).filter(|&control| placeable_control(control))
            else {
                continue;
            };
            let bounds = region_bounds(frame, hit, window, id).unwrap().bounds;
            assert!(bounds.min[0] * window[0] >= left - 0.01, "{id}");
            assert!(bounds.min[1] * window[1] >= top - 0.01, "{id}");
            assert!(
                bounds.max[0] * window[0] <= window[0] - right + 0.01,
                "{id}"
            );
            assert!(bounds.max[1] * window[1] <= buttons_top, "{id}");
            controls += 1;
        }
        assert!(controls > 0);
        assert!(
            p.screens.touch.frame.is_none(),
            "a preview must not take gameplay touches"
        );
    }
}

#[test]
fn stacked_controls_warn_before_an_import_is_applied() {
    let mut layout = TouchLayout::default();
    for name in ["jump", "menu"] {
        layout.set(name, [0.5, 0.5]);
    }
    let mut source = SettingsOptions::default();
    assert!(source.save_touch_layout(layout));
    let mut p = crate::test_support::mini_engine_presentation();
    let (nodes, _) = draw(&mut p, importing(&source), [854, 480]);
    let warned = nodes.iter().any(|node| match node.visual() {
        UiVisual::Text { layout, .. } => layout
            .glyphs()
            .iter()
            .map(|glyph| glyph.codepoint)
            .collect::<String>()
            .contains("Some controls overlap."),
        _ => false,
    });
    assert!(warned);
}
