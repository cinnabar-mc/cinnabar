//! Holding movement and attack through a fight leaves the HUD frame repeating: the screen, menu
//! and hotbar systems that run every frame mark a UI input changed only when they change it.

use super::hud_visibility::fixture_world;
use super::*;
use crate::{
    hotbar::{flush_hotbar_selection, ordered::flush_existing},
    semantic_controls::SemanticInputRuntime,
    ui_runtime::{
        emotes::{cancel_emote_from_gameplay, drive_emote_input},
        mob_effects::drive_mob_effect_screen_input,
        presentation::{prepare_ui_runtime, publish_ui_runtime},
    },
};
use bevy::{
    ecs::{change_detection::Tick, message::Messages},
    input::{keyboard::KeyboardInput, mouse::AccumulatedMouseMotion, touch::Touches},
    window::{CursorOptions, PrimaryWindow, Window},
};
use client_shell::menu::{MenuClipboard, drive_menu_input};
use client_state::SemanticInputSnapshot;
use launcher::menu::settings_options::SettingId;
use semantic_input::Action;

/// A gameplay system and the name a failure reports it by.
type InputSystem = (&'static str, fn(&mut World));

/// The systems that read a fight's input before the HUD is prepared.
const INPUT_SYSTEMS: [InputSystem; 6] = [
    ("emote wheel", |world| {
        world.run_system_cached(drive_emote_input).unwrap();
    }),
    ("mob effects screen", |world| {
        world
            .run_system_cached(drive_mob_effect_screen_input)
            .unwrap();
    }),
    ("menu", |world| {
        world.run_system_cached(drive_menu_input).unwrap();
    }),
    ("emote cancel", |world| {
        world.run_system_cached(cancel_emote_from_gameplay).unwrap();
    }),
    ("unordered hotbar announcement", |world| {
        world.run_system_cached(flush_hotbar_selection).unwrap();
    }),
    ("ordered hotbar announcement", |world| {
        world.run_system_cached(flush_existing).unwrap();
    }),
];

/// A connected world with no screen open, whose UI frame repeats while nothing changes.
fn fight_world() -> World {
    let mut world = fixture_world();
    enter_fight(&mut world);
    world
}

/// Gives a UI world a fight's input resources and a released HUD that repeats unchanged frames.
pub(super) fn enter_fight(world: &mut World) {
    world.init_resource::<render_scene::UiRenderSceneResource>();
    world.init_resource::<render_scene::UiRenderStatsResource>();
    world.init_resource::<ButtonInput<KeyCode>>();
    world.init_resource::<ButtonInput<MouseButton>>();
    world.init_resource::<AccumulatedMouseMotion>();
    world.init_resource::<Touches>();
    world.init_resource::<Messages<KeyboardInput>>();
    world.init_resource::<MenuClipboard>();
    world.init_resource::<client_state::ScreenInputConsumed>();
    world.init_resource::<client_shell::ui_resources::FrameInputOwner>();
    let window = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(world)
        .unwrap();
    world.entity_mut(window).insert(CursorOptions::default());
    world.get_mut::<Window>(window).unwrap().focused = true;
    // Without a local actor the emote wheel takes its blocked path instead of a fight's.
    world.resource_scope(|world, mut player: Mut<PlayerRuntime>| {
        world
            .resource_mut::<UiRuntimeResource>()
            .publish_local_runtime_id(&mut player, 1, 1)
            .unwrap();
    });
    // A shown paper doll sways with the time, so its frames never repeat.
    world
        .resource_mut::<MenuRuntime>()
        .set_session_option(SettingId::HidePaperdoll, Some(1));
    let mut presentation = world.resource_mut::<UiPresentationResource>();
    presentation.startup_mut().release(1);
    presentation.set_frame_reuse(client_ui::ui_runtime::presentation::FrameReuse::Skip);
}

/// Routes one frame of held forward movement and attack.
fn hold_forward_and_attack(world: &mut World, router: &mut SemanticInputRuntime) {
    let snapshot = router
        .route_and_finalize(semantic_input::DeviceFrame {
            keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                keys: vec![0x1a],
                mouse_buttons: vec![1],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(snapshot.phases[Action::Attack as usize].held);
    assert_ne!(snapshot.raw_movement, [0.0; 2]);
    world.insert_resource(SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
    ));
}

/// The change ticks of the resources the UI frame is built from.
fn ui_input_ticks(world: &World) -> [Tick; 3] {
    [
        world.resource_ref::<UiRuntimeResource>().last_changed(),
        world
            .resource_ref::<UiPresentationResource>()
            .last_changed(),
        world.resource_ref::<PlayerRuntime>().last_changed(),
    ]
}

/// Runs one held frame: the systems that marked a UI input changed, and whether the HUD built.
pub(super) fn frame(
    world: &mut World,
    router: &mut SemanticInputRuntime,
) -> (Vec<&'static str>, bool) {
    hold_forward_and_attack(world, router);
    let mut marked = Vec::new();
    for (name, run) in INPUT_SYSTEMS {
        let before = ui_input_ticks(world);
        run(world);
        if ui_input_ticks(world) != before {
            marked.push(name);
        }
    }
    let built = world.resource::<UiPresentationResource>().frames_built();
    world.run_system_cached(prepare_ui_runtime).unwrap();
    world.run_system_cached(publish_ui_runtime).unwrap();
    world.increment_change_tick();
    let builds = world.resource::<UiPresentationResource>().frames_built() != built;
    (marked, builds)
}

#[test]
fn held_movement_and_attack_repeat_the_hud() {
    // Another test's catalog change would make the wheel refill its slots.
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut world = fight_world();
    let mut router = SemanticInputRuntime::default();
    // The first frames settle the wheel's identity and slots, and the HUD's background work.
    for _ in 0..2 {
        frame(&mut world, &mut router);
    }
    test_time::eventually("the fight's HUD settles", || {
        let (marked, built) = frame(&mut world, &mut router);
        assert!(
            marked.is_empty(),
            "marked an unchanged UI input: {marked:?}"
        );
        !built
    });
    for held in 0..30 {
        let (marked, built) = frame(&mut world, &mut router);
        assert!(marked.is_empty(), "held frame {held}: {marked:?} marked");
        assert!(!built, "held frame {held} built the HUD");
    }
}

/// A menu over the world blocks the wheel and the effects screen every frame; closed ones have
/// nothing to retire.
#[test]
fn a_blocking_menu_leaves_closed_screens_unchanged() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut world = fight_world();
    world.insert_resource(MenuRuntime::new(true, 2, "Tester".into()));
    let blocked = |world: &mut World| {
        world.run_system_cached(drive_emote_input).unwrap();
        world
            .run_system_cached(drive_mob_effect_screen_input)
            .unwrap();
        ui_input_ticks(world)
    };
    // The first frame settles the wheel's identity and slots.
    let settled = blocked(&mut world);
    for _ in 0..3 {
        assert_eq!(blocked(&mut world), settled);
    }
}

/// Movement still ends a playing emote, which the UI frame must see.
#[test]
fn movement_that_ends_an_emote_marks_the_runtime_changed() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut world = fight_world();
    let mut router = SemanticInputRuntime::default();
    let mut runtime = world.resource_mut::<UiRuntimeResource>();
    let emotes = runtime.emotes_mut();
    emotes.open();
    emotes.activate_slot(0, 0);
    assert!(emotes.playback().is_some());
    hold_forward_and_attack(&mut world, &mut router);
    world.increment_change_tick();
    let before = ui_input_ticks(&world);
    world.run_system_cached(cancel_emote_from_gameplay).unwrap();
    assert!(
        world
            .resource::<UiRuntimeResource>()
            .emotes()
            .playback()
            .is_none()
    );
    assert_ne!(ui_input_ticks(&world)[0], before[0]);
}
