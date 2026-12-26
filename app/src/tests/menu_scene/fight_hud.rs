//! A survival HUD through a fight, from an original in-memory carrier, with its instruction budget.

use super::fight_input::{enter_fight, frame};
use super::hud_visibility::{fixture_world, insert_ui};
use super::*;
use crate::{
    semantic_controls::SemanticInputRuntime,
    tests::actor_frame_allocations::{advance_frame_clock, frame_clock},
};
use assets::{
    HudTextureRole, RuntimeUiAssets, UiAtlasPage, UiFile, UiTexturePlacement, encode_ui_catalog,
};
use client_ui::ui_runtime::{SequencedLocalAttributes, presentation::UiPresentationRuntime};

/// The renderers the HUD screen places.
const RENDERERS: [&str; 3] = ["hotbar_slots_renderer", "heart_renderer", "hunger_renderer"];

/// Frames that outlast the HUD's entrance animation.
pub(in crate::tests) const WARM_FRAMES: usize = 90;

/// A UI carrier holding only a HUD screen and a flat sprite for every HUD texture role, so no
/// frame retries missing artwork under the atlas's wall-clock decode deadline.
fn hud_carrier() -> Arc<RuntimeUiAssets> {
    let [hotbar, hearts, hunger] = RENDERERS;
    let element = |renderer: &str, size: [i32; 2], offset: [i32; 2]| {
        serde_json::json!({"type": "custom", "renderer": renderer, "size": size, "offset": offset,
            "anchor_from": "bottom_middle", "anchor_to": "bottom_middle"})
    };
    let screen = serde_json::json!({"namespace": "hud", "hud_screen": {
        "type": "screen", "size": ["100%", "100%"], "controls": [
            {"hotbar": element(hotbar, [182, 22], [0, 0])},
            {"hearts": element(hearts, [81, 9], [-50, -24])},
            {"hunger": element(hunger, [81, 9], [50, -24])}
        ]
    }})
    .to_string();
    let files = [
        ("ui/_global_variables.json", "{}"),
        ("ui/_ui_defs.json", r#"{"ui_defs":["ui/hud_screen.json"]}"#),
        ("ui/hud_screen.json", screen.as_str()),
    ]
    .map(|(path, text)| UiFile {
        path: path.into(),
        bytes: text.as_bytes().into(),
    });
    let mut sprites: Vec<_> = HudTextureRole::ALL
        .iter()
        .map(|role| role.source_path().trim_end_matches(".png"))
        .collect();
    sprites.sort_unstable();
    sprites.dedup();
    let placements: Vec<_> = sprites
        .into_iter()
        .map(|path| UiTexturePlacement {
            path: path.into(),
            page: 0,
            x: 0,
            y: 0,
            width: 9,
            height: 9,
        })
        .collect();
    let page = UiAtlasPage {
        width: 16,
        height: 16,
        rgba8: vec![255; 16 * 16 * 4].into(),
    };
    let bytes = encode_ui_catalog([3; 32], &[page], &placements, &[], &files).unwrap();
    Arc::new(RuntimeUiAssets::decode(&bytes).unwrap())
}

/// Shows a healthy survival player's HUD in a UI world and enters a fight.
fn show_survival_hud(world: &mut World) {
    let mut presentation = UiPresentationRuntime::with_hud(
        ui_engine::test_support::fixture_font(),
        client_ui::test_support::fixture_hud(),
    )
    .unwrap();
    presentation.enable_json_ui_inline(hud_carrier()).unwrap();
    world.insert_resource(UiPresentationResource(Box::new(presentation)));
    enter_fight(world);
    // Empty saturation shakes the hunger row, which builds on the frames it moves on.
    let attributes = [
        "minecraft:health",
        "minecraft:player.hunger",
        "minecraft:player.saturation",
    ]
    .map(|name| protocol::ActorAttribute {
        name: name.into(),
        min: 0.0,
        max: 20.0,
        current: 20.0,
        default: None,
        modifiers: Arc::from([]),
    });
    world.resource_scope(|world, mut player: Mut<PlayerRuntime>| {
        player
            .facts
            .publish_player_game_mode(protocol::PlayerGameMode::Survival);
        world
            .resource_mut::<UiRuntimeResource>()
            .apply_local_attributes(
                &mut player,
                SequencedLocalAttributes {
                    session_id: 1,
                    fifo_sequence: 1,
                    local_millis: 0,
                    server_tick: 1,
                    attributes: attributes.into(),
                },
            )
            .unwrap();
    });
}

/// Gives an actor world the survival HUD of a player in a fight.
pub(in crate::tests) fn insert_fight_hud(world: &mut World) {
    insert_ui(world);
    show_survival_hud(world);
}

/// Runs the UI systems for one frame of held movement and attack; whether the HUD built.
pub(in crate::tests) fn fight_hud_frame(
    world: &mut World,
    router: &mut SemanticInputRuntime,
) -> bool {
    frame(world, router).1
}

/// Checks that the HUD on screen draws every element its screen places.
pub(in crate::tests) fn assert_hud_drawn(world: &World) {
    let nodes = world.resource::<UiPresentationResource>().hud_draw_nodes();
    for expected in RENDERERS {
        assert!(
            nodes.iter().any(|node| matches!(
                &node.draw,
                json_ui::Draw::Custom { renderer, .. } if renderer == expected
            )),
            "{expected} must draw"
        );
    }
}

/// Sixty 60 Hz frames of a settled HUD with movement and attack held, through the input,
/// preparation and publication systems whose change detection decides that the HUD repeats.
#[test]
fn instruction_budget_settled_fight_hud_frames() {
    // Another test's catalog change would make the emote wheel refill its slots.
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut world = fixture_world();
    show_survival_hud(&mut world);
    let mut router = SemanticInputRuntime::default();
    let mut clock = frame_clock(&world);
    let mut hud_frame = || {
        advance_frame_clock(&mut world, &mut clock);
        fight_hud_frame(&mut world, &mut router)
    };
    for _ in 0..WARM_FRAMES {
        hud_frame();
    }
    test_time::eventually("the fight's HUD settles", || !hud_frame());
    let built = test_instructions::count(|| (0..60).filter(|_| hud_frame()).count());
    assert_eq!(built, 0, "settled frames built the HUD");
    assert_hud_drawn(&world);
}

/// Camera turns, unused needles and a hidden day rollover leave a settled HUD published.
#[test]
fn turning_through_physics_ticks_repeats_the_survival_hud() {
    use crate::ui_runtime::presentation::{
        dials::advance_dials, prepare_ui_runtime, publish_ui_runtime,
    };
    use client_interaction::movement::LocalPhysicsController;
    use client_presentation::{
        environment::{WeatherState, WorldClock, apply_environment_control},
        local_player::LocalViewPose,
    };
    use render_model::UiPublication;

    let mut world = fixture_world();
    show_survival_hud(&mut world);
    let mut clock = frame_clock(&world);
    let mut frame = |world: &mut World| {
        advance_frame_clock(world, &mut clock);
        world.run_system_cached(advance_dials).unwrap();
        world.run_system_cached(prepare_ui_runtime).unwrap();
        world.run_system_cached(publish_ui_runtime).unwrap();
        world.increment_change_tick();
        world
            .resource::<UiPresentationResource>()
            .last_publication()
            .unwrap()
    };
    for _ in 0..WARM_FRAMES {
        frame(&mut world);
    }
    test_time::eventually("the survival HUD settles", || {
        frame(&mut world) == UiPublication::Repeated
    });
    let mut world_clock = WorldClock::default()
        .with_visual_time(world::TICKS_PER_DAY - simulation_clock::TICKS_PER_SECOND / 2);
    assert!(apply_environment_control(
        client_world::CommittedControlEvent::DaylightCycle {
            sequence: 1,
            update: protocol::DaylightCycleUpdateEvent { enabled: true },
        },
        &mut world_clock,
        &mut WeatherState::default(),
        world.resource::<Time<Real>>().elapsed_secs_f64(),
    ));
    world.insert_resource(world_clock);
    assert_eq!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .days_played,
        Some(0.0)
    );
    let camera = world
        .query_filtered::<Entity, With<Camera3d>>()
        .single(&world)
        .unwrap();
    let before = super::fight_input::ui_input_ticks(&world);
    let mut previous = world.resource::<UiPresentationResource>().dial_frames();
    let mut clock_moved = false;
    let mut compass_moved = false;
    for step in 0..60 {
        let rotation = Quat::from_rotation_y(step as f32 * 0.1);
        world.get_mut::<Transform>(camera).unwrap().rotation = rotation;
        world.resource_mut::<LocalViewPose>().set_rotation(rotation);
        if step % 3 == 0 {
            world
                .resource_mut::<LocalPhysicsController>()
                .reanchor_network_position([0.0, 64.0, 1.0], step / 3, true);
        }
        assert_eq!(frame(&mut world), UiPublication::Repeated, "frame {step}");
        assert_eq!(super::fight_input::ui_input_ticks(&world), before);
        let dials = world.resource::<UiPresentationResource>().dial_frames();
        clock_moved |= previous.clock.is_some() && previous.clock != dials.clock;
        compass_moved |= previous.compass.is_some() && previous.compass != dials.compass;
        previous = dials;
    }
    assert!(clock_moved && compass_moved, "both needles must advance");
    assert_eq!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .days_played,
        Some(1.0)
    );
    assert_hud_drawn(&world);
}

/// Hide HUD keeps the doll timer and enabled day counter current without invalidating a frame.
#[test]
fn hidden_hud_repeats_when_the_doll_expires_and_days_roll_over() {
    use crate::ui_runtime::presentation::{prepare_ui_runtime, publish_ui_runtime};
    use client_presentation::environment::WorldClock;
    use launcher::menu::settings_options::SettingId;
    use render_model::UiPublication;

    let mut world = fixture_world();
    show_survival_hud(&mut world);
    {
        let mut menu = world.resource_mut::<MenuRuntime>();
        menu.set_session_option(SettingId::HidePaperdoll, Some(0));
        menu.set_session_option(SettingId::HideHud, Some(1));
    }
    world
        .resource_mut::<UiRuntimeResource>()
        .apply_hud_rules(protocol::HudRules {
            show_days_played: Some(true),
            ..Default::default()
        });

    let frame = |world: &mut World| {
        world.run_system_cached(prepare_ui_runtime).unwrap();
        world.run_system_cached(publish_ui_runtime).unwrap();
        world.increment_change_tick();
        world
            .resource::<UiPresentationResource>()
            .last_publication()
            .unwrap()
    };
    test_time::eventually("the hidden HUD settles", || {
        frame(&mut world) == UiPublication::Repeated
    });
    let ticks = super::fight_input::ui_input_ticks(&world);
    let hud = world.resource::<UiPresentationResource>().hud_frame();
    assert!(hud.paper_doll_visible);
    assert_eq!(hud.days_played, Some(0.0));

    world
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_secs(4));
    assert_eq!(frame(&mut world), UiPublication::Repeated, "doll expiry");
    assert_eq!(super::fight_input::ui_input_ticks(&world), ticks);
    assert!(
        !world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .paper_doll_visible
    );

    world.insert_resource(WorldClock::default().with_visual_time(world::TICKS_PER_DAY));
    assert_eq!(frame(&mut world), UiPublication::Repeated, "day rollover");
    assert_eq!(super::fight_input::ui_input_ticks(&world), ticks);
    assert_eq!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .days_played,
        Some(1.0)
    );

    world
        .resource_mut::<MenuRuntime>()
        .set_session_option(SettingId::HideHud, Some(0));
    assert!(matches!(frame(&mut world), UiPublication::Built(_)));
    assert_hud_drawn(&world);

    assert!(world.resource_mut::<MenuRuntime>().open_death());
    frame(&mut world);
    assert!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .death_screen
    );
    test_time::eventually("death screen inputs settle", || {
        let ticks = super::fight_input::ui_input_ticks(&world);
        frame(&mut world);
        super::fight_input::ui_input_ticks(&world) == ticks
    });
    let ticks = super::fight_input::ui_input_ticks(&world);
    world.insert_resource(WorldClock::default().with_visual_time(2 * world::TICKS_PER_DAY));
    frame(&mut world);
    assert_eq!(
        super::fight_input::ui_input_ticks(&world),
        ticks,
        "death screen rollover"
    );
    assert_eq!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .days_played,
        Some(2.0)
    );
}
