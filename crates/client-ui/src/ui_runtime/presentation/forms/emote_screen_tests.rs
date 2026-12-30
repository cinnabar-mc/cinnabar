//! The emote wheel and picker render their slots, choices, labels and device instructions.

use json_ui::InputMode;
use launcher::menu::settings_options::EMOTE_SLOT_COUNT;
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
        assert_eq!(presentation.emote_wheel_layout(), WheelLayout::Tiles);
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
    let keyboard = ui_screens::emote_screen::instructions(
        InputMode::Mouse,
        WheelLayout::Tiles,
        false,
        &settings,
    );
    let gamepad = ui_screens::emote_screen::instructions(
        InputMode::Gamepad,
        WheelLayout::Tiles,
        false,
        &settings,
    );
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

/// A server pack's own wheel keeps its slices, even as many as Cinnabar's has slots.
#[test]
fn a_server_packs_own_wheel_keeps_its_slices() {
    let _catalog = cosmetics::test_support::catalog_lock();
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
        let dir = super::super::pack_harness::scratch_dir("emote-wheel-pack");
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::write(dir.join("ui/persona_common.json"), layout.to_string()).unwrap();
        presentation.set_server_ui_pack(&super::super::pack_harness::dir_pack([&dir]));
        std::fs::remove_dir_all(dir).unwrap();
        let mut runtime = super::super::pack_harness::menu_runtime();
        runtime.emotes_mut().open();
        draw(&mut presentation, &runtime);
        assert_eq!(
            presentation.emote_wheel_layout(),
            WheelLayout::Slices(slices)
        );
        // Halfway between up and right, near the rim: a corner tile of Cinnabar's own wheel.
        let frame = presentation.emote_frame().unwrap();
        let wheel = frame
            .hits
            .iter()
            .find(|hit| hit.widget.selection_wheel.is_some())
            .unwrap();
        let point = UiPoint::new(
            frame.origin[0] + (wheel.rect.x + wheel.rect.w * 0.78) as f32 * frame.scale,
            frame.origin[1] + (wheel.rect.y + wheel.rect.h * 0.2) as f32 * frame.scale,
        )
        .unwrap();
        let expected = if slices == 4 { 0 } else { 1 };
        assert_eq!(
            presentation.hit_test_emote(point),
            Some(EmoteHit::Slot(expected)),
            "{slices} slices"
        );
        presentation.close_emote_screen();
        presentation.set_server_ui_pack(&Default::default());
        assert_eq!(
            presentation.emote_wheel_layout(),
            WheelLayout::Tiles,
            "the old pack's wheel no longer limits the slots"
        );
    }
}
