use super::*;
use crate::ui_runtime::presentation::forms::{ServerUiPack, pack_harness, snapshot};
use launcher::menu::settings_options::{CHAT_POSITION_OPTION, SETTINGS_OPTIONS, SettingsOptions};

const JAVA_RENDERER: &str = "java_mob_effects_renderer";
const VANILLA_RENDERER: &str = "mob_effects_renderer";

/// Survival with good (speed, strength, regeneration, resistance) and bad (slowness) effects.
fn session(player_runtime: &mut player_state::PlayerState) -> UiRuntime {
    let mut runtime = UiRuntime::new(1);
    player_runtime
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    full_stats(player_runtime, &mut runtime, 1);
    for (sequence, id) in [(2, 5), (3, 2), (4, 1), (5, 11), (6, 10)] {
        runtime
            .apply_local_effect(1, sequence, effect(id), 0)
            .unwrap();
    }
    runtime
}

fn icon_path(role: assets::HudTextureRole) -> &'static str {
    role.source_path().strip_suffix(".png").unwrap()
}

/// The vanilla column runs in effect-id order, harmful effects included, and its
/// top band counts heart rows plus the armor row.
#[test]
fn effect_icons_follow_effect_id_order_and_heart_rows() {
    let mut player_runtime = player_state::PlayerState::new(1);
    let runtime = session(&mut player_runtime);
    let paint = hud_layout::capture_hud_paint(
        &player_runtime,
        &runtime,
        &first_person(),
        &crate::ui_runtime::presentation::frame_clock::FrameClock::default(),
        None,
        &Default::default(),
    );
    let icons: Vec<_> = paint.effects.icons.iter().map(|icon| icon.icon).collect();
    let expected: Vec<_> = [
        assets::HudTextureRole::EffectIconSpeed,
        assets::HudTextureRole::EffectIconSlowness,
        assets::HudTextureRole::EffectIconStrength,
        assets::HudTextureRole::EffectIconRegeneration,
        assets::HudTextureRole::EffectIconResistance,
    ]
    .map(icon_path)
    .into();
    assert_eq!(icons, expected);
    assert_eq!(paint.effects.status_rows, 1, "one heart row, no armor");
}

/// The Java rows put beneficial effects on the first row and harmful ones below.
#[test]
fn java_rows_split_beneficial_and_harmful_effects() {
    let mut player_runtime = player_state::PlayerState::new(1);
    let runtime = session(&mut player_runtime);
    let paint = hud_layout::capture_hud_paint(
        &player_runtime,
        &runtime,
        &first_person(),
        &crate::ui_runtime::presentation::frame_clock::FrameClock::default(),
        None,
        &Default::default(),
    );
    let row = |role| {
        paint
            .java_effects
            .iter()
            .find(|cell| cell.texture == icon_path(role))
            .map(|cell| cell.at)
            .unwrap()
    };
    let speed = row(assets::HudTextureRole::EffectIconSpeed);
    let slowness = row(assets::HudTextureRole::EffectIconSlowness);
    let strength = row(assets::HudTextureRole::EffectIconStrength);
    assert_eq!(speed[1], strength[1], "beneficial effects share a row");
    assert!(slowness[1] > speed[1], "harmful effects sit below");
    assert!(strength[0] < speed[0], "rows run leftward in id order");
}

/// The built-in Java pack keeps its rows; a pack placing vanilla's control gets the column.
#[test]
fn java_pack_draws_rows_and_the_vanilla_pack_draws_the_column() {
    let mut player_runtime = player_state::PlayerState::new(1);
    let runtime = session(&mut player_runtime);
    let Some(mut java) = engine_presentation_with(pack_harness::font()) else {
        eprintln!("skipping effect pack layouts: missing vanilla-v1.mcbeui; make assets");
        return;
    };
    *java.hud_frame_mut() = first_person();
    let input = build(&player_runtime, &mut java, &runtime, 0);
    let nodes = java.hud_draw_nodes();
    assert_eq!(customs(nodes, JAVA_RENDERER).len(), 1);
    assert!(customs(nodes, VANILLA_RENDERER).is_empty());
    snapshot::write(&input, "hud_effects_java");

    let hud_screen = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(assets::vanilla_source().resource_pack_dir())
        .join("ui/hud_screen.json");
    let Ok(vanilla_hud) = std::fs::read(&hud_screen) else {
        eprintln!(
            "skipping vanilla effect column: missing {}; make assets",
            hud_screen.display()
        );
        return;
    };
    let mut vanilla = engine_presentation_with(pack_harness::font()).unwrap();
    vanilla.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
            ),
            ("ui/hud_screen.json".into(), vanilla_hud),
        ]],
        ..Default::default()
    });
    *vanilla.hud_frame_mut() = first_person();
    let input = build(&player_runtime, &mut vanilla, &runtime, 0);
    let nodes = vanilla.hud_draw_nodes();
    assert_eq!(customs(nodes, VANILLA_RENDERER).len(), 1);
    assert!(customs(nodes, JAVA_RENDERER).is_empty());
    snapshot::write(&input, "hud_effects_vanilla");
}

/// Mods read where the effect icons draw, not the whole control of vanilla's column.
#[test]
fn mods_read_the_bounds_of_the_drawn_effect_icons() {
    let mut player_runtime = player_state::PlayerState::new(1);
    let runtime = session(&mut player_runtime);
    let Some(mut presentation) = engine_presentation_with(pack_harness::font()) else {
        eprintln!("skipping effect icon bounds: missing vanilla-v1.mcbeui; make assets");
        return;
    };
    let server_hud = ServerUiPack {
        ui_layers: vec![vec![(
            "ui/hud_screen.json".into(),
            br#"{"namespace":"hud","root_panel":{"alpha":1.0}}"#.to_vec(),
        )]],
        ..Default::default()
    };
    let element = ui::mod_hud::VanillaElement::StatusEffects;
    for (pack, icons) in [
        (ServerUiPack::default(), [540.0, 1.0, 99.0, 49.0]),
        (server_hud, [613.0, 59.0, 20.0, 100.0]),
    ] {
        presentation.set_server_ui_pack(&pack);
        *presentation.hud_frame_mut() = first_person();
        for (hidden, bounds) in [(None, Some(icons)), (Some(element), None)] {
            presentation
                .mod_ui_mut()
                .set_hidden_hud_elements(ui::mod_hud::HiddenElements::from_elements(hidden));
            build(&player_runtime, &mut presentation, &runtime, 0);
            assert_eq!(
                presentation.hud_elements().1[element.index()],
                ui::mod_hud::ElementState {
                    visible: true,
                    bounds,
                    ..Default::default()
                }
            );
        }
    }
}

/// A pack may ignore the HUD screen in one chat placement; icons it no longer draws have no
/// bounds.
#[test]
fn an_ignored_hud_screen_reports_no_effect_bounds() {
    let mut player_runtime = player_state::PlayerState::new(1);
    let runtime = session(&mut player_runtime);
    let Some(mut presentation) = engine_presentation_with(pack_harness::font()) else {
        eprintln!("skipping ignored HUD bounds: missing vanilla-v1.mcbeui; make assets");
        return;
    };
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![(
            "ui/hud_screen.json".into(),
            br#"{"namespace":"hud","hud_screen":{"ignored":"$cinnabar_chat_top"}}"#.to_vec(),
        )]],
        ..Default::default()
    });
    *presentation.hud_frame_mut() = first_person();
    let chat_position = SETTINGS_OPTIONS
        .iter()
        .position(|option| option.id == CHAT_POSITION_OPTION.id)
        .unwrap();
    let mut options = SettingsOptions::default();
    for (placement, drawn) in [
        (CHAT_POSITION_OPTION.min, true),
        (CHAT_POSITION_OPTION.max, false),
        (CHAT_POSITION_OPTION.min, true),
    ] {
        options.set(chat_position, placement);
        presentation.set_chat_settings_snapshot((Arc::new(options.clone()), None));
        build(&player_runtime, &mut presentation, &runtime, 0);
        let effects =
            presentation.hud_elements().1[ui::mod_hud::VanillaElement::StatusEffects.index()];
        assert_eq!(
            effects.bounds.is_some(),
            drawn,
            "chat placement {placement}"
        );
    }
}
