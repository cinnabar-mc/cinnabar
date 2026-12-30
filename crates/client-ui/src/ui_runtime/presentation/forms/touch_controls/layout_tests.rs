//! Gameplay utility geometry and HUD-owned inventory access.

use super::*;
use crate::ui_runtime::presentation::forms::pack_harness;
use launcher::menu::settings_options::touch_layout::TouchProfile;

/// Paints both HUD and touch controls using the installed UI carrier.
fn paint(
    presentation: &mut UiPresentationRuntime,
    player: &player_state::PlayerState,
    runtime: &UiRuntime,
    size: [u32; 2],
) -> Vec<UiNode> {
    let mut nodes = Vec::new();
    let mut next = 0;
    let metrics = TextMetrics::for_viewport(size, ui::DpiScale::new(1.0).unwrap(), None);
    let content = size.map(|value| value as f32);
    presentation.screens.touch.begin_frame();
    presentation
        .append_engine_hud(
            player, runtime, &mut nodes, &mut next, metrics, content, false,
        )
        .unwrap();
    presentation
        .append_touch_controls(runtime, &mut nodes, &mut next, metrics, content)
        .unwrap();
    nodes
}

#[test]
fn gyro_pause_hit_follows_activation_and_hud_visibility() {
    use launcher::menu::settings_options::{SettingId, SettingsOptions};
    let mut presentation = crate::test_support::mini_engine_presentation();
    presentation.enable_touch_controls(true);
    for (enabled, shown) in [(false, true), (true, true), (true, false)] {
        let mut options = SettingsOptions::default();
        options.set(SettingId::GyroActivation.index(), i32::from(enabled));
        options.set(SettingId::GyroPause.index(), i32::from(shown));
        presentation.set_chat_settings_snapshot((Arc::new(options), None));
        presentation
            .append_touch_controls(
                &UiRuntime::new(1),
                &mut Vec::new(),
                &mut 0,
                TextMetrics::for_viewport([854, 480], ui::DpiScale::new(1.).unwrap(), None),
                [854., 480.],
            )
            .unwrap();
        let frame = presentation.screens.touch.frame.as_ref().unwrap();
        assert_eq!(
            frame
                .hits
                .iter()
                .any(|hit| control_id(hit.pressed.as_deref()) == Some(touch::GYRO_PAUSE)),
            enabled && shown
        );
    }
}

const GYRO_VIEWPORTS: [[u32; 2]; 3] = [[1280, 720], [1920, 1080], [2400, 1080]];

/// Enables every right-hand action alongside the ratchet.
fn enable_ratchet(p: &mut UiPresentationRuntime, profile: TouchProfile) {
    use launcher::menu::settings_options::{SettingId, SettingsOptions};
    let mut options = SettingsOptions::default();
    options.switch_touch_profile(profile);
    options.set(
        SettingId::GyroActivation.index(),
        semantic_input::GyroActivation::AlwaysOn as i32,
    );
    p.set_chat_settings_snapshot((Arc::new(options), None));
    p.enable_touch_controls(true);
    p.set_touch_control_mode(TouchControlMode::Crosshair);
}

/// Measures the same clipped, transformed rectangles used by gameplay input.
fn button_bounds(p: &UiPresentationRuntime, window: [f32; 2], id: u16) -> TouchBounds {
    let frame = p.screens.touch.frame.as_ref().unwrap();
    let hit = frame
        .hits
        .iter()
        .find(|hit| control_id(hit.pressed.as_deref()) == Some(id))
        .unwrap();
    region_bounds(frame, hit, window, id).unwrap().bounds
}

/// Two buttons must have a separating axis, even when both centers are reachable.
fn separated(a: TouchBounds, b: TouchBounds) -> bool {
    (0..2).any(|i| a.max[i] <= b.min[i] || b.max[i] <= a.min[i])
}

#[test]
fn gyro_pause_clears_the_default_action_buttons() {
    let mut p = crate::test_support::mini_engine_presentation();
    for profile in TouchProfile::ALL {
        enable_ratchet(&mut p, profile);
        for size in GYRO_VIEWPORTS {
            let window = size.map(|v| v as f32);
            p.append_touch_controls(
                &UiRuntime::new(1),
                &mut Vec::new(),
                &mut 0,
                TextMetrics::for_viewport(size, ui::DpiScale::new(1.).unwrap(), None),
                window,
            )
            .unwrap();
            let pause = button_bounds(&p, window, touch::GYRO_PAUSE);
            for id in [
                touch::JUMP,
                touch::SNEAK,
                touch::SPRINT,
                touch::ATTACK,
                touch::USE,
            ] {
                let other = button_bounds(&p, window, id);
                assert!(
                    separated(pause, other),
                    "{profile:?} {size:?} {id}: {pause:?} and {other:?}"
                );
            }
            for id in [touch::JUMP, touch::GYRO_PAUSE] {
                let b = button_bounds(&p, window, id);
                let center = std::array::from_fn(|i| (b.min[i] + b.max[i]) / 2.);
                assert_eq!(p.gameplay_touch_region(center, window).unwrap().hit_id, id);
            }
        }
    }
}

#[test]
fn gyro_pause_clears_the_painted_hotbar() {
    let Some(mut p) = pack_harness::engine_presentation() else {
        eprintln!("skipping gyro hotbar geometry: missing installed UI carrier (make assets)");
        return;
    };
    enable_ratchet(&mut p, TouchProfile::Survival);
    let mut player = player_state::PlayerState::new(1);
    player.inventory.set_local_selected_slot(0);
    let runtime = pack_harness::menu_runtime();
    for size in GYRO_VIEWPORTS {
        paint(&mut p, &player, &runtime, size);
        let window = size.map(|v| v as f32);
        let pause = button_bounds(&p, window, touch::GYRO_PAUSE);
        let hud = p.screens.touch.hud.as_ref().unwrap();
        let mut saw_slot = false;
        for hit in hud.hits.iter() {
            if let Some(action) = HudAction::of(hit)
                && let Some(region) = region_bounds(hud, hit, window, hud_action_id(action))
            {
                saw_slot |= matches!(action, HudAction::SelectSlot(_));
                assert!(separated(pause, region.bounds), "{size:?} {action:?}");
            }
        }
        assert!(saw_slot, "{size:?}");
    }
}

/// Utility buttons keep one centered row and use their painted bounds for input at both scales.
#[test]
fn utility_row_keeps_chat_between_utilities_and_pause() {
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        return;
    };
    presentation.enable_touch_controls(true);
    let player = player_state::PlayerState::new(1);
    let runtime = pack_harness::menu_runtime();
    for size in [[854, 460], [1280, 700]] {
        let nodes = paint(&mut presentation, &player, &runtime, size);
        assert!(!nodes.is_empty());
        let window = size.map(|value| value as f32);
        let px = TextMetrics::for_viewport(size, ui::DpiScale::new(1.0).unwrap(), None).gui_scale;
        for (id, offset) in [
            (touch::UTILITIES, -20.0),
            (touch::CHAT, 0.0),
            (touch::MENU, 20.0),
        ] {
            let center = [window[0] / 2.0 + offset * px, 12.0 * px];
            let region = presentation
                .gameplay_touch_region([center[0] / window[0], center[1] / window[1]], window)
                .expect("painted utility is reachable");
            assert_eq!(region.hit_id, id);
            assert!(
                ((region.bounds.max[0] - region.bounds.min[0]) * window[0] - 18.0 * px).abs()
                    < 0.01
            );
            assert!(
                ((region.bounds.max[1] - region.bounds.min[1]) * window[1] - 18.0 * px).abs()
                    < 0.01
            );
        }
        assert_ne!(
            presentation
                .gameplay_touch_region([0.98, 0.02], window)
                .map(|hit| hit.hit_id),
            Some(touch::INVENTORY)
        );
    }
}

/// Changing touch enablement refreshes retained HUD bindings and removes obsolete geometry.
#[test]
fn inventory_access_tracks_the_painted_hotbar_and_touch_enablement() {
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        return;
    };
    let mut player = player_state::PlayerState::new(1);
    player.inventory.set_local_selected_slot(0);
    let runtime = pack_harness::menu_runtime();
    let window = [1280.0, 720.0];
    let mut old_center = None;
    for enabled in [false, true, false, true] {
        presentation.enable_touch_controls(enabled);
        paint(&mut presentation, &player, &runtime, [1280, 720]);
        let frame = presentation.screens.touch.hud.as_ref().unwrap();
        let inventory = frame
            .hits
            .iter()
            .find(|hit| hit.pressed.as_deref() == Some("button.hotbar_inventory_button"));
        assert_eq!(inventory.is_some(), enabled);
        if let Some(hit) = inventory {
            let center = [
                (frame.origin[0] + (hit.rect.x + hit.rect.w / 2.0) as f32 * frame.scale)
                    / window[0],
                (frame.origin[1] + (hit.rect.y + hit.rect.h / 2.0) as f32 * frame.scale)
                    / window[1],
            ];
            assert!(center[1] > 0.8, "inventory stays with the bottom HUD");
            assert_eq!(
                presentation
                    .gameplay_touch_region(center, window)
                    .unwrap()
                    .hit_id,
                touch::INVENTORY
            );
            old_center = Some(center);
        } else if let Some(center) = old_center {
            assert!(presentation.gameplay_touch_region(center, window).is_none());
        }
    }
}

/// The classic pad follows Bedrock's default centre and height share, fitted to the screen.
#[test]
fn classic_pad_uses_the_default_centre_and_height_share() {
    let Some(mut p) = pack_harness::engine_presentation() else {
        return;
    };
    let runtime = pack_harness::menu_runtime();
    let player = player_state::PlayerState::new(1);
    p.enable_touch_controls(true);
    p.set_touch_control_mode(TouchControlMode::Classic);
    for size in [[854, 460], [1280, 700], [1920, 1080]] {
        paint(&mut p, &player, &runtime, size);
        let frame = p.screens.touch.frame.as_ref().unwrap();
        let window = size.map(f64::from);
        let hit = frame
            .hits
            .iter()
            .find(|hit| control_id(hit.pressed.as_deref()) == Some(touch::DPAD))
            .unwrap();
        let scale = f64::from(frame.scale);
        let centre = [
            f64::from(frame.origin[0]) + (hit.rect.x + hit.rect.w / 2.) * scale,
            f64::from(frame.origin[1]) + (hit.rect.y + hit.rect.h / 2.) * scale,
        ];
        let half = 0.4968 * window[1] / 2.;
        // The default centre, moved in just far enough to keep the whole pad on screen.
        assert!(
            (centre[0] - (0.12 * window[0]).max(half)).abs() < 0.1,
            "{centre:?}"
        );
        assert!(
            (centre[1] - (0.75 * window[1]).min(window[1] - half)).abs() < 0.1,
            "{centre:?}"
        );
        assert!((hit.rect.h * scale - 0.4968 * window[1]).abs() < 0.1);
        assert!((hit.rect.w - hit.rect.h).abs() < 0.001);
    }
}

/// Default movement/action centers and dimensions scale with the viewport, independently of GUI size.
#[test]
fn crosshair_factory_layout_uses_proportional_centers_and_height_based_sizes() {
    let Some(mut p) = pack_harness::engine_presentation() else {
        return;
    };
    let runtime = pack_harness::menu_runtime();
    let player = player_state::PlayerState::new(1);
    p.enable_touch_controls(true);
    p.set_touch_control_mode(TouchControlMode::Crosshair);
    for size in [[854, 460], [1280, 700], [1920, 1080]] {
        paint(&mut p, &player, &runtime, size);
        let frame = p.screens.touch.frame.as_ref().unwrap();
        let window = size.map(f64::from);
        for (id, center, height) in [
            (touch::JOYSTICK, [0.15, 0.55], 1. / 3.),
            (touch::JUMP, [0.925, 0.4], 0.1375),
            (touch::SPRINT, [0.825, 0.5], 0.1375),
            (touch::SNEAK, [0.925, 0.6], 0.1375),
            (touch::ATTACK, [0.825, 0.7], 0.1375),
            (touch::USE, [0.925, 0.8], 0.1375),
        ] {
            let hit = frame
                .hits
                .iter()
                .find(|hit| control_id(hit.pressed.as_deref()) == Some(id))
                .unwrap();
            let actual = [
                f64::from(frame.origin[0])
                    + (hit.rect.x + hit.rect.w / 2.) * f64::from(frame.scale),
                f64::from(frame.origin[1])
                    + (hit.rect.y + hit.rect.h / 2.) * f64::from(frame.scale),
            ];
            assert!(
                (0..2).all(|axis| (actual[axis] - center[axis] * window[axis]).abs() < 0.1),
                "{id}: {actual:?}"
            );
            assert!(
                (hit.rect.w - hit.rect.h).abs() < 0.001,
                "square control {id}"
            );
            assert!(
                (hit.rect.h * f64::from(frame.scale) - height * window[1]).abs() < 0.1,
                "control size {id}"
            );
            assert_eq!(
                p.gameplay_touch_region(
                    center.map(|value| value as f32),
                    size.map(|value| value as f32)
                )
                .unwrap()
                .hit_id,
                id
            );
        }
    }
}

/// Paints the overlay with deterministic in-memory fixtures, so menu interaction needs no install.
fn paint_touch(p: &mut UiPresentationRuntime, runtime: &UiRuntime, size: [u32; 2]) -> Vec<UiNode> {
    let mut nodes = Vec::new();
    let metrics = TextMetrics::for_viewport(size, ui::DpiScale::new(1.).unwrap(), None);
    p.append_touch_controls(
        runtime,
        &mut nodes,
        &mut 0,
        metrics,
        [
            size[0] as f32 - p.safe_area.left() - p.safe_area.right(),
            size[1] as f32 - p.safe_area.top() - p.safe_area.bottom(),
        ],
    )
    .unwrap();
    nodes
}

/// Resolves a painted control's center through the same hit test used by gameplay.
fn hit_center(p: &UiPresentationRuntime, id: u16, size: [u32; 2]) -> TouchControlRegion {
    let frame = p.screens.touch.frame.as_ref().unwrap();
    let hit = frame
        .hits
        .iter()
        .find(|hit| control_id(hit.pressed.as_deref()) == Some(id))
        .unwrap();
    let window = size.map(|v| v as f32);
    let midpoint = [hit.rect.x + hit.rect.w / 2., hit.rect.y + hit.rect.h / 2.];
    let midpoint = hit.transform.map_or(midpoint, |map| map.apply(midpoint));
    let center = [
        (frame.origin[0] + midpoint[0] as f32 * frame.scale) / window[0],
        (frame.origin[1] + midpoint[1] as f32 * frame.scale) / window[1],
    ];
    p.gameplay_touch_region(center, window).unwrap()
}

#[test]
fn dropdown_choices_are_reachable_and_outside_taps_cannot_drive_gameplay() {
    let mut p = crate::test_support::mini_engine_presentation();
    let runtime = UiRuntime::new(1);
    p.enable_touch_controls(true);
    for size in [[854, 480], [720, 1600]] {
        paint_touch(&mut p, &runtime, size);
        assert_eq!(
            hit_center(&p, touch::UTILITIES, size).hit_id,
            touch::UTILITIES
        );
        assert!(
            !p.screens
                .touch
                .frame
                .as_ref()
                .unwrap()
                .hits
                .iter()
                .any(|hit| control_id(hit.pressed.as_deref()) == Some(touch::EMOTE))
        );
        p.toggle_touch_utilities();
        paint_touch(&mut p, &runtime, size);
        for id in [
            touch::DEBUG_OVERLAY,
            touch::PLAYER_LIST,
            touch::EMOTE,
            touch::UTILITIES,
        ] {
            assert_eq!(hit_center(&p, id, size).hit_id, id);
        }
        assert_eq!(
            p.gameplay_touch_region([0.15, 0.55], size.map(|v| v as f32))
                .unwrap()
                .hit_id,
            touch::DISMISS_UTILITIES
        );
        p.close_touch_utilities();
        paint_touch(&mut p, &runtime, size);
        assert_eq!(
            p.gameplay_touch_region([0.15, 0.55], size.map(|v| v as f32))
                .unwrap()
                .hit_id,
            touch::JOYSTICK
        );
    }
}

#[test]
fn dropdown_follows_saved_trigger_and_fits_safe_area_at_screen_edges() {
    let mut p = crate::test_support::mini_engine_presentation();
    let runtime = UiRuntime::new(1);
    let size = [854, 480];
    p.set_safe_area(ui::SafeArea::new(25., 12., 30., 18.).unwrap());
    p.enable_touch_controls(true);
    p.toggle_touch_utilities();
    for at in [[0., 0.], [1., 0.], [0., 1.], [1., 1.]] {
        p.screens.touch.saved.set("utilities", at);
        paint_touch(&mut p, &runtime, size);
        for id in [touch::DEBUG_OVERLAY, touch::PLAYER_LIST, touch::EMOTE] {
            let hit = hit_center(&p, id, size);
            assert_eq!(hit.hit_id, id);
            assert!(hit.bounds.min[0] * size[0] as f32 >= 24.99);
            assert!(hit.bounds.max[0] * size[0] as f32 <= size[0] as f32 - 29.99);
            assert!(hit.bounds.min[1] * size[1] as f32 >= 11.99);
            assert!(hit.bounds.max[1] * size[1] as f32 <= size[1] as f32 - 17.99);
        }
    }
}

#[test]
fn touch_debug_requests_are_consumed_once_and_cancel_in_pairs() {
    let mut p = crate::test_support::mini_engine_presentation();
    assert!(!p.take_touch_debug_toggle());
    p.request_touch_debug_toggle();
    assert!(p.take_touch_debug_toggle());
    assert!(!p.take_touch_debug_toggle());
    p.request_touch_debug_toggle();
    p.request_touch_debug_toggle();
    assert!(!p.take_touch_debug_toggle());
}

#[test]
fn held_utility_choice_paints_pressed_feedback() {
    let mut p = crate::test_support::mini_engine_presentation();
    let runtime = UiRuntime::new(1);
    let size = [854, 480];
    p.enable_touch_controls(true);
    p.toggle_touch_utilities();
    for held in [false, true, false] {
        p.set_touch_contacts(if held {
            vec![TouchContact {
                contact_id: 1,
                activity_sequence: 0,
                position: [0.5; 2],
                delta: [0.; 2],
                hit_id: Some(touch::DEBUG_OVERLAY),
            }]
        } else {
            vec![]
        });
        let mut nodes = Vec::new();
        p.append_touch_controls(
            &runtime,
            &mut nodes,
            &mut 0,
            TextMetrics::for_viewport(size, ui::DpiScale::new(1.).unwrap(), None),
            size.map(|v| v as f32),
        )
        .unwrap();
        let light_labels = nodes
            .iter()
            .filter(|node| {
                matches!(node.visual(),
            ui::UiVisual::Text { color, .. } if color[0] > 200 && color[3] > 0)
            })
            .count();
        assert_eq!(light_labels, usize::from(held));
        assert_eq!(
            hit_center(&p, touch::DEBUG_OVERLAY, size).hit_id,
            touch::DEBUG_OVERLAY
        );
    }
}

#[test]
fn touch_controls_opacity_scales_rendered_node_alpha() {
    use launcher::menu::settings_options::{
        SettingId, SettingsOptions, touch_control_mode::TOUCH_CONTROL_MODES,
    };

    let runtime = UiRuntime::new(1);
    let size = [854, 480];
    let textures = [
        "textures/gui/controls/jump_dpad",
        "textures/ui/attack",
        "textures/ui/jump",
    ]
    .map(|path| assets::UiTexturePlacement {
        path: path.into(),
        page: 0,
        x: 0,
        y: 0,
        width: 4,
        height: 4,
    });
    let node_alphas = |nodes: &[UiNode]| -> Vec<u8> {
        nodes
            .iter()
            .filter_map(|node| match node.visual() {
                ui::UiVisual::Solid { color, .. }
                | ui::UiVisual::Sprite { color, .. }
                | ui::UiVisual::StyledSprite { color, .. }
                | ui::UiVisual::Text { color, .. }
                | ui::UiVisual::TintedMesh { color, .. } => Some(color[3]),
                _ => None,
            })
            .collect()
    };
    for (index, mode) in TOUCH_CONTROL_MODES.into_iter().enumerate() {
        let mut settings = Arc::new(SettingsOptions::default());
        Arc::make_mut(&mut settings).set(SettingId::TouchControlMode.index(), index as i32);
        let mut p = crate::test_support::mini_engine_presentation();
        p.enable_json_ui_inline(crate::test_support::mini_carrier_with_textures(&textures))
            .unwrap();
        p.enable_touch_controls(true);
        p.set_chat_settings_snapshot((Arc::clone(&settings), None));
        let (control, action) = match mode {
            TouchControlMode::Touch => {
                p.toggle_touch_utilities();
                (touch::DEBUG_OVERLAY, touch::DEBUG_OVERLAY)
            }
            TouchControlMode::Classic => (touch::DPAD, touch::JUMP),
            TouchControlMode::Crosshair => (touch::ATTACK, touch::ATTACK),
        };
        let full_nodes = paint_touch(&mut p, &runtime, size);
        assert!(full_nodes.iter().any(|node| matches!(
            node.visual(),
            ui::UiVisual::Sprite { color, .. } | ui::UiVisual::StyledSprite { color, .. }
                if color[3] > 0
        )));
        let full_alphas = node_alphas(&full_nodes);
        assert_eq!(p.touch_control_mode(), mode);
        let hits = Arc::clone(&p.screens.touch.frame.as_ref().unwrap().hits);
        let region = hit_center(&p, control, size);
        assert_eq!(region.hit_id, action);

        assert!(Arc::make_mut(&mut settings).set(SettingId::TouchControlsOpacity.index(), 40));
        assert!(p.set_chat_settings_snapshot((Arc::clone(&settings), None)));
        let faded_alphas = node_alphas(&paint_touch(&mut p, &runtime, size));
        assert!(!p.set_chat_settings_snapshot((settings, None)));
        assert_eq!(p.touch_control_mode(), mode);
        assert_eq!(p.screens.touch.frame.as_ref().unwrap().hits, hits);
        assert_eq!(hit_center(&p, control, size), region);
        assert!(!full_alphas.is_empty());
        assert_eq!(full_alphas.len(), faded_alphas.len());
        assert!(
            full_alphas
                .iter()
                .zip(faded_alphas.iter())
                .any(|(&before, &after)| before > 0 && after < before && after > 0)
        );
        let max_expected = (255.0_f32 * 0.4).round() as u8;
        assert!(faded_alphas.iter().all(|&alpha| alpha <= max_expected));
        for (before, after) in full_alphas.iter().zip(faded_alphas) {
            assert!(after.abs_diff((f32::from(*before) * 0.4).round() as u8) <= 1);
        }
    }
}

#[test]
fn imported_bridging_layout_keeps_four_controls_reachable_across_safe_areas() {
    use launcher::menu::settings_options::{
        SettingsOptions,
        touch_layout::{TouchProfile, TouchSetup},
    };

    let mut source = SettingsOptions::default();
    source.switch_touch_profile(TouchProfile::Bridging);
    let setup = TouchSetup::from_share_code(&source.touch_setup().share_code()).unwrap();
    let mut settings = SettingsOptions::default();
    assert!(settings.apply_shared_touch_setup(setup));
    let mut presentation = crate::test_support::mini_engine_presentation();
    let runtime = UiRuntime::new(1);
    presentation.enable_touch_controls(true);
    presentation.set_chat_settings_snapshot((Arc::new(settings), None));

    for (size, insets) in [
        ([854, 480], [34., 0., 16., 12.]),
        ([720, 1600], [0., 28., 0., 18.]),
    ] {
        let [left, top, right, bottom] = insets;
        presentation.set_safe_area(ui::SafeArea::new(left, top, right, bottom).unwrap());
        paint_touch(&mut presentation, &runtime, size);
        let window = size.map(|v| v as f32);
        let mut contacts = semantic_input::TouchControlState::default();
        let look = [0.65, 0.62];
        for (index, id) in [
            touch::JOYSTICK,
            touch::SNEAK,
            touch::USE,
            touch::LOOK_SURFACE,
        ]
        .into_iter()
        .enumerate()
        {
            let region = if id == touch::LOOK_SURFACE {
                presentation.gameplay_touch_region(look, window).unwrap()
            } else {
                hit_center(&presentation, id, size)
            };
            assert_eq!(region.hit_id, id);
            let centre = if id == touch::LOOK_SURFACE {
                look
            } else {
                assert!(region.bounds.min[0] * window[0] >= left - 0.01);
                assert!(region.bounds.min[1] * window[1] >= top - 0.01);
                assert!(region.bounds.max[0] * window[0] <= window[0] - right + 0.01);
                assert!(region.bounds.max[1] * window[1] <= window[1] - bottom + 0.01);
                std::array::from_fn(|axis| (region.bounds.min[axis] + region.bounds.max[axis]) / 2.)
            };
            assert!(contacts.begin(index as u64, centre, index as u64, Some(region)));
        }
        assert_eq!(contacts.sample().len(), 4);
        if size[0] < size[1] {
            let frame = presentation.screens.touch.frame.as_ref().unwrap();
            for id in [touch::JOYSTICK, touch::JUMP, touch::SPRINT] {
                let region = hit_center(&presentation, id, size);
                assert_eq!(region.hit_id, id);
                let hit = frame
                    .hits
                    .iter()
                    .find(|hit| control_id(hit.pressed.as_deref()) == Some(id))
                    .unwrap();
                let extent = [hit.rect.w, hit.rect.h];
                let origin = [hit.rect.x, hit.rect.y];
                let end = [origin[0] + extent[0], origin[1] + extent[1]];
                let [origin, end] = [origin, end]
                    .map(|corner| hit.transform.map_or(corner, |map| map.apply(corner)));
                for axis in 0..2 {
                    let full = (end[axis] - origin[axis]) as f32 * frame.scale;
                    let visible =
                        (region.bounds.max[axis] - region.bounds.min[axis]) * window[axis];
                    assert!((visible - full).abs() < 0.01, "clipped control {id}");
                }
            }
        }
    }
}

#[test]
fn toggled_touch_buttons_look_held_after_the_finger_lifts() {
    let mut p = crate::test_support::mini_engine_presentation();
    let runtime = UiRuntime::new(1);
    let size = [854, 480];
    p.enable_touch_controls(true);
    let idle = paint_touch(&mut p, &runtime, size);
    for button in [touch::SPRINT, touch::SNEAK] {
        let finger = TouchContact {
            contact_id: 1,
            activity_sequence: 1,
            hit_id: Some(button),
            position: [0.5; 2],
            delta: [0.; 2],
        };
        p.set_touch_contacts(vec![finger]);
        let held = paint_touch(&mut p, &runtime, size);
        assert_ne!(held, idle);
        p.set_touch_toggles((button == touch::SPRINT, button == touch::SNEAK));
        p.set_touch_contacts(Vec::new());
        assert_eq!(paint_touch(&mut p, &runtime, size), held);
        p.set_touch_toggles((false, false));
        assert_eq!(paint_touch(&mut p, &runtime, size), idle);
    }
}

#[test]
fn saved_sizes_shrink_only_when_they_leave_the_viewport() {
    let viewport = [400., 200.];
    assert_eq!(utilities::fitted_scale(1.5, [100., 50.], viewport), 1.5);
    assert_eq!(utilities::fitted_scale(3., [100., 100.], viewport), 2.);
}
