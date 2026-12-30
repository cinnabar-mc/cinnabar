//! The emote wheel and picker render their slots, choices, labels and device instructions.

use json_ui::InputMode;
use launcher::menu::settings_options::EMOTE_SLOT_COUNT;
use serde_json::json;
use ui::{UiNode, UiPoint};
use ui_engine::text_metrics::TextMetrics;
use ui_screens::emote_screen::{EMOTE_PREVIEW_COUNT, EmoteHit, PICKER_PAGE_SIZE, WheelLayout};

use crate::ui_runtime::UiRuntime;
use crate::ui_runtime::presentation::UiPresentationRuntime;

fn draw(presentation: &mut UiPresentationRuntime, runtime: &UiRuntime) -> Vec<UiNode> {
    let mut nodes = Vec::new();
    let mut next = 0;
    let metrics = TextMetrics::for_viewport([1280, 720], ui::DpiScale::new(1.0).unwrap(), None);
    presentation
        .append_emote_screen(runtime, &mut nodes, &mut next, metrics, [1280.0, 720.0], 0)
        .unwrap();
    nodes
}

/// Whether pressing somewhere on the open screen gives `hit`.
fn presses(presentation: &UiPresentationRuntime, hit: EmoteHit) -> bool {
    (0..1280).step_by(8).any(|x| {
        (0..720).step_by(8).any(|y| {
            let point = UiPoint::new(x as f32, y as f32).unwrap();
            presentation.hit_test_emote(point) == Some(hit)
        })
    })
}

#[test]
fn wheel_and_picker_show_every_slot_and_the_picker_every_choice() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips: Vec<_> = (0..PICKER_PAGE_SIZE + 1)
        .map(|index| {
            let name = format!("Dance {index}");
            cosmetics::test_support::emote(&format!("fixture:picker_{index}"), &name, true)
        })
        .collect();
    cosmetics::emotes::activate(&clips);
    let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
        return;
    };
    presentation.set_player_preview_skin(None, Default::default());
    let mut runtime = super::super::pack_harness::menu_runtime();
    runtime.emotes_mut().apply_preferences(None);
    runtime.emotes_mut().open();
    for picking in [false, true] {
        if picking {
            runtime.emotes_mut().change_emotes();
            runtime.emotes_mut().hover(Some(EmoteHit::Choice(4)));
        } else {
            runtime.emotes_mut().hover(Some(EmoteHit::Slot(4)));
        }
        let nodes = draw(&mut presentation, &runtime);
        let frame = presentation.emote_frame().unwrap();
        let wheel = frame
            .hits
            .iter()
            .find_map(|hit| {
                let wheel = hit.widget.selection_wheel.as_ref()?;
                Some((wheel.slice_count, wheel.hovered_slice))
            })
            .expect("authored native selection wheel");
        assert_eq!(wheel, (EMOTE_SLOT_COUNT, Some(4)));
        assert_eq!(presentation.emote_wheel_layout(), [WheelLayout::Tiles; 2]);
        for slot in 0..EMOTE_SLOT_COUNT {
            assert!(presses(&presentation, EmoteHit::Slot(slot)), "slot {slot}");
        }
        for index in 0..PICKER_PAGE_SIZE {
            assert_eq!(presses(&presentation, EmoteHit::Choice(index)), picking);
        }
        assert_eq!(presses(&presentation, EmoteHit::NextPage), picking);
        assert_eq!(presses(&presentation, EmoteHit::PreviousPage), picking);
        assert_eq!(presses(&presentation, EmoteHit::ChangeEmotes), !picking);
        let shown = if picking {
            EMOTE_PREVIEW_COUNT
        } else {
            EMOTE_SLOT_COUNT
        };
        assert_eq!(painted_previews(&presentation, &nodes), {
            let mut painted = [0; EMOTE_PREVIEW_COUNT];
            painted[..shown].fill(1);
            painted
        });
        let texts = super::super::pack_harness::drawn_texts(&nodes);
        assert!(texts.iter().any(|text| text == clips[4].label()));
        let input = presentation
            .build(
                &player_state::PlayerState::new(1),
                &runtime,
                0,
                [1280, 720],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        super::super::snapshot::write(
            &input,
            if picking {
                "emote_picker"
            } else {
                "emote_wheel"
            },
        );
    }
}

/// How often each emote's preview marker is painted.
fn painted_previews(
    presentation: &UiPresentationRuntime,
    nodes: &[UiNode],
) -> [usize; EMOTE_PREVIEW_COUNT] {
    std::array::from_fn(|index| {
        let marker = presentation
            .emote_preview_icon(index)
            .expect("player preview texture marker");
        nodes
            .iter()
            .filter(|node| {
                matches!(node.visual(), ui::UiVisual::Sprite { texture_page, uv, .. }
                if *texture_page == marker.page && *uv == marker.uv)
            })
            .count()
    })
}

#[test]
fn occupied_slices_bind_their_own_preview_without_fabricating_empty_slot_icons() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips = ["fixture:first", "fixture:second"]
        .map(|id| cosmetics::test_support::emote(id, "Bend", true));
    cosmetics::emotes::activate(&clips);
    let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
        return;
    };
    presentation.set_player_preview_skin(None, Default::default());
    let mut runtime = UiRuntime::new(1);
    runtime.emotes_mut().open();
    let nodes = draw(&mut presentation, &runtime);
    assert_eq!(
        presentation.preview.player_preview_view,
        super::super::super::player_preview::PreviewView::Hud
    );
    let mut expected = [0; EMOTE_PREVIEW_COUNT];
    expected[..2].fill(1);
    assert_eq!(painted_previews(&presentation, &nodes), expected);
}

#[test]
fn catalog_wheel_names_owned_clips_from_saved_preferences() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
        return;
    };
    let mut runtime = super::super::pack_harness::menu_runtime();
    let mut equipped = [const { None }; EMOTE_SLOT_COUNT];
    equipped[0] = Some(cosmetics::test_support::playback_emote().id().to_owned());
    runtime.emotes_mut().apply_preferences(Some(&equipped));
    runtime.emotes_mut().open();
    runtime.emotes_mut().change_emotes();
    let nodes = draw(&mut presentation, &runtime);
    assert!(
        super::super::pack_harness::drawn_texts(&nodes)
            .iter()
            .any(|text| text == cosmetics::test_support::playback_emote().label())
    );
}

#[test]
fn native_wheel_instruction_controls_follow_the_last_active_device() {
    let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
        return;
    };
    let mut runtime = super::super::pack_harness::menu_runtime();
    runtime.emotes_mut().open();
    let settings = launcher::menu::settings_options::SettingsOptions::default();
    let keyboard =
        ui_screens::emote_screen::instructions(InputMode::Mouse, EMOTE_SLOT_COUNT, &settings);
    let gamepad =
        ui_screens::emote_screen::instructions(InputMode::Gamepad, EMOTE_SLOT_COUNT, &settings);
    assert_ne!(keyboard, gamepad);
    presentation.set_emote_input_mode(InputMode::Mouse);
    let mouse_nodes = draw(&mut presentation, &runtime);
    assert!(super::super::pack_harness::drawn_texts(&mouse_nodes).contains(&keyboard));
    presentation.set_emote_input_mode(InputMode::Gamepad);
    // A stationary cursor belongs to the prior mouse frame and must not change mode.
    presentation.set_emote_pointer(Some(UiPoint::new(640.0, 360.0).unwrap()));
    let pad_nodes = draw(&mut presentation, &runtime);
    let texts = super::super::pack_harness::drawn_texts(&pad_nodes);
    assert!(!texts.contains(&keyboard));
    assert!(texts.contains(&gamepad));
}

#[test]
fn native_wheel_controller_instructions_follow_saved_button_swaps() {
    use launcher::menu::settings_options::{SettingId, SettingsOptions};
    use std::sync::Arc;

    let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
        return;
    };
    let mut runtime = super::super::pack_harness::menu_runtime();
    runtime.emotes_mut().open();
    presentation.set_emote_input_mode(InputMode::Gamepad);
    for (swap_ab, swap_xy, expected) in [
        (0, 0, "D-pad/A: play. Y: change"),
        (1, 0, "D-pad/B: play. Y: change"),
        (0, 1, "D-pad/A: play. X: change"),
        (1, 1, "D-pad/B: play. X: change"),
    ] {
        let mut settings = SettingsOptions::default();
        settings.set(SettingId::SwapGamepadAbButtons.index(), swap_ab);
        settings.set(SettingId::SwapGamepadXyButtons.index(), swap_xy);
        presentation.set_chat_settings_snapshot((Arc::new(settings), None));
        let nodes = draw(&mut presentation, &runtime);
        let input = presentation
            .build(
                &player_state::PlayerState::new(1),
                &runtime,
                0,
                [1280, 720],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        super::super::snapshot::write(&input, &format!("emote_swaps_{swap_ab}_{swap_xy}"));
        let texts = super::super::pack_harness::drawn_texts(&nodes);
        assert!(
            texts.iter().any(|text| text == expected),
            "swap_ab={swap_ab}, swap_xy={swap_xy}: {texts:?}"
        );
    }
}

#[test]
fn catalog_button_is_clickable_without_the_marketplace() {
    let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
        return;
    };
    let mut runtime = super::super::pack_harness::menu_runtime();
    runtime.emotes_mut().open();
    draw(&mut presentation, &runtime);
    let frame = presentation.emote_frame().unwrap();
    let button = frame
        .hits
        .iter()
        .find(|hit| hit.pressed.as_deref() == Some("button.dressing_room"))
        .unwrap();
    assert!(
        button.enabled,
        "the local clip catalog is available without Marketplace"
    );
    let point = UiPoint::new(
        frame.origin[0] + (button.rect.x + button.rect.w / 2.0) as f32 * frame.scale,
        frame.origin[1] + (button.rect.y + button.rect.h / 2.0) as f32 * frame.scale,
    )
    .unwrap();
    assert_eq!(
        presentation.hit_test_emote(point),
        Some(EmoteHit::ChangeEmotes)
    );
}

/// Applies a stack of server packs, lowest first, that each patch the vanilla emote controls.
fn apply_pack(presentation: &mut UiPresentationRuntime, layers: &[serde_json::Value]) {
    let dirs: Vec<_> = layers
        .iter()
        .map(|layer| {
            let dir = super::super::pack_harness::scratch_dir("emote-wheel-pack");
            std::fs::create_dir_all(dir.join("ui")).unwrap();
            // Vanilla names each of these files after its namespace.
            let file = format!("ui/{}.json", layer["namespace"].as_str().unwrap());
            std::fs::write(dir.join(file), layer.to_string()).unwrap();
            dir
        })
        .collect();
    presentation.set_server_ui_pack(&super::super::pack_harness::dir_pack(&dirs));
    for dir in dirs {
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The wheel drawn last, and what its upper-right corner hits: a tile of Cinnabar's own wheel.
fn drawn_wheel(
    presentation: &UiPresentationRuntime,
) -> (json_ui::SelectionWheelMeta, Option<EmoteHit>) {
    let frame = presentation.emote_frame().unwrap();
    let mut wheels = frame.hits.iter().filter_map(|hit| {
        let wheel = hit.widget.selection_wheel.as_ref()?;
        Some((hit.rect, wheel.clone()))
    });
    let (rect, wheel) = wheels.next().unwrap();
    let point = UiPoint::new(
        frame.origin[0] + (rect.x + rect.w * 0.78) as f32 * frame.scale,
        frame.origin[1] + (rect.y + rect.h * 0.2) as f32 * frame.scale,
    );
    (wheel, presentation.hit_test_emote(point.unwrap()))
}

/// A server pack's own wheel keeps its slices, even as many as Cinnabar's has slots.
#[test]
fn a_server_packs_own_wheel_keeps_its_slices() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let mut runtime = super::super::pack_harness::menu_runtime();
    runtime.emotes_mut().open();
    let corner_drawn = |presentation: &mut UiPresentationRuntime| {
        let nodes = draw(presentation, &runtime);
        super::super::pack_harness::drawn_texts(&nodes).contains(&"5".to_owned())
    };
    for slices in [4, EMOTE_SLOT_COUNT] {
        let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
            return;
        };
        let states: Vec<_> = std::iter::once("default_state".to_owned())
            .chain((0..slices).map(|slice| format!("emote_slot_{slice}")))
            .map(|name| serde_json::json!({ "control_name": name }))
            .collect();
        let layout = serde_json::json!({
            "namespace": "persona_common",
            "emote_selection_wheel": { "$slice_count": slices, "state_controls": states },
        });
        apply_pack(&mut presentation, &[layout]);
        let layout = presentation.emote_wheel_layout();
        assert_eq!(
            layout,
            [WheelLayout::Slices(slices); 2],
            "known before drawing"
        );
        assert!(!corner_drawn(&mut presentation));
        let expected = EmoteHit::Slot(if slices == 4 { 0 } else { 1 });
        assert_eq!(drawn_wheel(&presentation).1, Some(expected));
        presentation.close_emote_screen();
        presentation.set_server_ui_pack(&Default::default());
        assert_eq!(presentation.emote_wheel_layout(), [WheelLayout::Tiles; 2]);
        assert!(corner_drawn(&mut presentation));
    }
}

/// A pack that replaces the slots but inherits the slice settings was authored over vanilla's
/// four slices, so nothing may reach the corners it does not draw.
#[test]
fn a_pack_that_replaces_the_wheels_slots_inherits_vanillas_four_slices() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let mut runtime = super::super::pack_harness::menu_runtime();
    runtime.emotes_mut().open();
    let names = ["pack_base", "pack_0", "pack_1", "pack_2", "pack_3"];
    let slots = json!(names.map(|name| json!({ name: { "type": "panel" } })));
    let states = json!(names.map(|name| json!({ "control_name": name })));
    let wheel = |body| json!({ "namespace": "persona_common", "emote_selection_wheel": body });
    let restyle = wheel(json!({ "inner_radius": 0.5 }));
    let packs = [
        vec![wheel(json!({ "controls": slots }))],
        vec![wheel(
            json!({ "controls": slots, "state_controls": states }),
        )],
        vec![wheel(json!({ "state_controls": states }))],
        vec![json!({
            "namespace": "persona_common",
            "emote_wheel_panel": { "controls": [
                { "wheel@persona_common.emote_selection_wheel": { "controls": slots } },
            ] },
        })],
        vec![restyle.clone(), wheel(json!({ "controls": slots }))],
    ];
    for layers in packs {
        let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
            return;
        };
        apply_pack(&mut presentation, &layers);
        let layout = presentation.emote_wheel_layout();
        assert_eq!(layout, [WheelLayout::Slices(4); 2], "{layers:?}");
        draw(&mut presentation, &runtime);
        let (wheel, corner) = drawn_wheel(&presentation);
        assert_eq!(wheel.slice_count, 4, "{layers:?}");
        let inner_radius = if layers.len() == 2 { 0.5 } else { 0.35 };
        assert_eq!(wheel.inner_radius, inner_radius, "lower layers stay");
        // The blank upper-right corner belongs to the top slice, as on vanilla's own wheel.
        assert_eq!(corner, Some(EmoteHit::Slot(0)));
    }
    // A pack that only restyles the wheel, or adds to it, keeps all eight slots.
    for layer in [
        restyle,
        wheel(json!({ "modifications": [{
            "array_name": "controls",
            "operation": "insert_back",
            "value": [{ "pack_art": { "type": "panel" } }],
        }] })),
    ] {
        let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
            return;
        };
        apply_pack(&mut presentation, &[layer]);
        assert_eq!(presentation.emote_wheel_layout(), [WheelLayout::Tiles; 2]);
    }
}

/// A pack may replace only the wheel on the play screen; the picker then shows vanilla's four slots.
#[test]
fn a_pack_with_its_own_play_wheel_leaves_the_picker_vanillas_slots() {
    let _catalog = cosmetics::test_support::playback_catalog();
    for slices in [1, EMOTE_SLOT_COUNT] {
        let Some(mut presentation) = super::super::pack_harness::engine_presentation() else {
            return;
        };
        let states: Vec<_> = std::iter::once("default_state".to_owned())
            .chain((0..slices).map(|slice| format!("emote_slot_{slice}")))
            .map(|name| json!({ "control_name": name }))
            .collect();
        let wheel = json!({ "wheel@persona_common.emote_selection_wheel": {
            "$slice_count": slices,
            "state_controls": states,
        } });
        let layer = json!({
            "namespace": "persona_common",
            "emote_wheel_panel": { "controls": [wheel] },
        });
        apply_pack(&mut presentation, &[layer]);
        let layouts = [WheelLayout::Slices(slices), WheelLayout::Slices(4)];
        assert_eq!(presentation.emote_wheel_layout(), layouts);
        let mut runtime = super::super::pack_harness::menu_runtime();
        runtime.emotes_mut().set_wheel_layout(layouts);
        runtime.emotes_mut().open();
        for layout in layouts {
            draw(&mut presentation, &runtime);
            let (wheel, _) = drawn_wheel(&presentation);
            assert_eq!(wheel.slice_count, layout.slot_count());
            for slot in 0..EMOTE_SLOT_COUNT {
                let shown = slot < layout.slot_count();
                assert_eq!(presses(&presentation, EmoteHit::Slot(slot)), shown);
            }
            runtime.emotes_mut().change_emotes();
        }
    }
}
