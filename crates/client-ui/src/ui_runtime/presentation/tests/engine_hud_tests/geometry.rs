//! Screen positions and painted bounds of the Java-look HUD.

use super::*;

// Java GUI geometry, with the Bedrock hotbar setting off: no hotbar, the status
// columns stack in the bottom-right corner 1 px above the bottom, the vertical
// XP bar stands at the corner's left, and the outlined level sits beside it.
#[test]
fn java_pack_geometry_on_a_real_viewport() {
    let mut player_runtime = player_state::PlayerState::new(1);

    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping java_pack_geometry_on_a_real_viewport: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let mut runtime = UiRuntime::new(1);
    player_runtime
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    select_slot(&mut player_runtime, &mut runtime);
    full_stats(&mut player_runtime, &mut runtime, 1);
    runtime.session.hud.set_experience(7, 0.4);
    runtime.session.hud.set_stamina(Some(30.0));
    presentation.set_chat_settings_snapshot((std::sync::Arc::new(java_hotbar_settings()), None));
    build_at(
        &player_runtime,
        &mut presentation,
        &runtime,
        0,
        [1280, 750],
        1.5,
    );
    let nodes = presentation.hud_draw_nodes();
    // 1280x750 at scale 3: a 426.67x250 GUI-px screen.
    let width = 1280.0 / 3.0;
    assert!(customs(nodes, HOTBAR_SLOTS).is_empty(), "no hotbar");
    assert!(named(nodes, "hotbar_slot_selected_image").is_empty());
    for (renderer, right) in [
        ("armor_renderer", 44.0),
        ("heart_renderer", 34.0),
        ("hunger_renderer", 24.0),
        ("bubbles_renderer", 14.0),
    ] {
        let dest = customs(nodes, renderer)[0].dest;
        assert!(
            (dest.x - (width - right)).abs() < 1e-3,
            "{renderer} {dest:?}"
        );
        assert_eq!(dest.y, 249.0, "{renderer}");
    }
    let bar_slices: Vec<_> = named(nodes, "empty_progress_bar")
        .into_iter()
        .filter(|node| node.dest.x > width - 100.0)
        .collect();
    assert!(!bar_slices.is_empty(), "vertical xp bar");
    let bar_left = bar_slices
        .iter()
        .map(|node| node.dest.x)
        .fold(f64::INFINITY, f64::min);
    let bar_top = bar_slices
        .iter()
        .map(|node| node.dest.y)
        .fold(f64::INFINITY, f64::min);
    assert!(
        (bar_left - (width - 56.0)).abs() < 1e-3,
        "{bar_left} vs {width}"
    );
    assert_eq!(bar_top, 68.0);
    // Stamina at 30 of 100 fills the bottom 30% of its own 182-tall bar.
    let stamina = named(nodes, "stamina_full_bar");
    assert_eq!(stamina.len(), 1, "stamina bar");
    assert!(
        (stamina[0].dest.x - (width - 50.0)).abs() < 1e-3,
        "{:?}",
        stamina[0].dest
    );
    assert!(
        (stamina[0].dest.y - (bar_top + 182.0 * 0.7)).abs() < 1e-3,
        "{:?}",
        stamina[0].dest
    );
    assert!(
        (stamina[0].dest.h - 182.0 * 0.3).abs() < 1e-3,
        "{:?}",
        stamina[0].dest
    );
    let level: Vec<_> = nodes
        .iter()
        .filter(|node| matches!(&node.draw, Draw::Text { text, .. } if text == "7"))
        .collect();
    assert_eq!(level.len(), 5, "the level and its four outline copies");
    assert!((level[4].dest.x + level[4].dest.w - (width - 58.0)).abs() < 1e-3);
    assert_eq!(level[4].dest.y + level[4].dest.h, 249.0);
}

// The Video setting lifts the vertical columns and the chat by one distance, in
// the HUD and in the focused chat history, and switching it back restores flush.
#[test]
fn bedrock_hotbar_setting_raises_the_painted_hud_and_focused_chat() {
    use launcher::menu::settings_options::{
        BEDROCK_HOTBAR_OPTION, CHAT_INPUT_OPTION, CHAT_POSITION_OPTION, SETTINGS_OPTIONS,
    };

    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping bedrock_hotbar_setting_raises_the_painted_hud_and_focused_chat: missing local UI carrier (make assets)"
        );
        return;
    };
    let mut player_runtime = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    player_runtime
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    select_slot(&mut player_runtime, &mut runtime);
    full_stats(&mut player_runtime, &mut runtime, 1);
    runtime
        .apply(
            &mut player_runtime,
            SequencedUiEvent {
                session_id: 1,
                fifo_sequence: 2,
                local_millis: 10,
                server_tick: None,
                event: chat_event("hotbar proof"),
            },
        )
        .unwrap();
    let option = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.name == BEDROCK_HOTBAR_OPTION.name)
        .unwrap();
    let gui_height = 720.0 / ui::gui_scale([1280, 720], presentation.gui_scale_preference) as f64;
    let mut settings = launcher::menu::settings_options::SettingsOptions::default();
    settings.set(CHAT_POSITION_OPTION.id.index(), CHAT_POSITION_OPTION.min);
    settings.set(CHAT_INPUT_OPTION.id.index(), CHAT_INPUT_OPTION.min);
    let mut placed = |raised: bool| {
        settings.set(option, i32::from(raised));
        presentation.set_chat_settings_snapshot((std::sync::Arc::new(settings.clone()), None));
        runtime.close_chat();
        build(&player_runtime, &mut presentation, &runtime, 10);
        let nodes = presentation.hud_draw_nodes();
        let hud = [
            customs(nodes, "heart_renderer")[0].dest.y,
            text(nodes, "hotbar proof").expect("HUD chat").dest.y,
        ];
        runtime.open_chat(&mut player_runtime);
        build(&player_runtime, &mut presentation, &runtime, 10);
        let history = text(presentation.chat_draw_nodes(), "hotbar proof")
            .expect("focused history")
            .dest
            .y;
        [hud[0], hud[1], history]
    };
    let flush = placed(false);
    let raised = placed(true);
    assert_eq!(
        flush[0],
        gui_height - 1.0,
        "the columns sit 1 px above the bottom"
    );
    let lift = flush[0] - raised[0];
    assert!(lift > 0.0, "the columns rise: {flush:?} -> {raised:?}");
    for (flush, raised) in flush.into_iter().zip(raised) {
        assert_eq!(raised, flush - lift, "{flush:?} -> {raised:?}");
    }
    assert_eq!(placed(false), flush);
}

// A player who never changed the setting gets vanilla Bedrock's raised bottom
// HUD, not the flush Java placement.
#[test]
fn default_settings_raise_the_vertical_columns_to_bedrock_height() {
    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping default_settings_raise_the_vertical_columns_to_bedrock_height: missing local UI carrier (make assets)"
        );
        return;
    };
    let mut player_runtime = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    player_runtime
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    select_slot(&mut player_runtime, &mut runtime);
    let mut column_y = |settings: launcher::menu::settings_options::SettingsOptions| {
        presentation.set_chat_settings_snapshot((std::sync::Arc::new(settings), None));
        build(&player_runtime, &mut presentation, &runtime, 10);
        customs(presentation.hud_draw_nodes(), "heart_renderer")[0]
            .dest
            .y
    };
    let java = column_y(java_hotbar_settings());
    let default = column_y(Default::default());
    let gui_height = 720.0 / ui::gui_scale([1280, 720], presentation.gui_scale_preference) as f64;
    assert_eq!(java, gui_height - 1.0, "Java's columns are flush");
    assert!(
        default < java,
        "the default columns sit above Java's: {default} vs {java}"
    );
}
