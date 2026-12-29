//! Holding movement and attack through a fight leaves the HUD frame repeating: the screen, menu
//! and hotbar systems that run every frame mark a UI input changed only when they change it.

use super::hud_visibility::fixture_world;
use super::*;
use crate::{
    hotbar::{flush_hotbar_selection, ordered::flush_existing},
    semantic_controls::SemanticInputRuntime,
    ui_runtime::{
        drive_chat_keyboard_input,
        emotes::{cancel_emote_from_swing, drive_emote_input},
        mob_effects::drive_mob_effect_screen_input,
        presentation::{prepare_ui_runtime, publish_ui_runtime},
    },
};
use bevy::{
    ecs::{change_detection::Tick, message::Messages},
    input::{keyboard::KeyboardInput, mouse::AccumulatedMouseMotion, touch::Touches},
    window::{CursorOptions, PrimaryWindow, Window},
};
use client_interaction::melee::SwingTracker;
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
        world.run_system_cached(cancel_emote_from_swing).unwrap();
    }),
    ("unordered hotbar announcement", |world| {
        world.run_system_cached(flush_hotbar_selection).unwrap();
    }),
    ("ordered hotbar announcement", |world| {
        world.run_system_cached(flush_existing).unwrap();
    }),
];

/// A connected world with no screen open, whose UI frame repeats while nothing changes.
pub(super) fn fight_world() -> World {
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
    world.init_resource::<SwingTracker>();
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

/// The change ticks of the UI runtime, the presentation and the player, which the UI frame is
/// built from.
pub(super) fn ui_input_ticks(world: &World) -> [Tick; 3] {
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
    for held in 1..=30 {
        if held % 6 == 0 {
            assert!(world.resource_mut::<SwingTracker>().try_swing(held, 6));
        }
        let (marked, built) = frame(&mut world, &mut router);
        assert!(marked.is_empty(), "held frame {held}: {marked:?} marked");
        assert!(!built, "held frame {held} built the HUD");
    }
}

/// The system repeats a held key about thirty times a second, and a fighter clicks many times a
/// second: neither may mark a UI input that nothing drew from changed.
#[test]
fn key_repeats_and_clicks_leave_the_ui_unchanged() {
    use bevy::input::{ButtonState, keyboard::Key, mouse::MouseButtonInput};
    use bevy::window::WindowEvent;
    let mut world = fight_world();
    world.init_resource::<Messages<WindowEvent>>();
    let window = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(&world)
        .unwrap();
    let key = |key_code, repeat| KeyboardInput {
        key_code,
        logical_key: Key::Character("w".into()),
        state: ButtonState::Pressed,
        text: Some("w".into()),
        repeat,
        window,
    };
    let route = |world: &mut World| {
        world.increment_change_tick();
        let before = ui_input_ticks(world);
        world.run_system_cached(drive_chat_keyboard_input).unwrap();
        let after = ui_input_ticks(world);
        [0, 1, 2].map(|input| before[input] != after[input])
    };
    route(&mut world);
    // Without window events a click acts from the button state, and with them in arrival order.
    for ordered in [false, true] {
        for repeat in [false, true, true] {
            world.write_message(key(KeyCode::KeyW, repeat));
            let mut mouse = world.resource_mut::<ButtonInput<MouseButton>>();
            mouse.reset_all();
            mouse.press(MouseButton::Left);
            if ordered {
                world.write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                    button: MouseButton::Left,
                    state: ButtonState::Pressed,
                    window,
                }));
            }
            assert_eq!(
                route(&mut world),
                [false; 3],
                "ordered {ordered}, repeat {repeat}"
            );
            let mouse = world.resource::<ButtonInput<MouseButton>>();
            assert!(
                mouse.just_pressed(MouseButton::Left),
                "gameplay keeps the click"
            );
        }
    }
    world.write_message(key(KeyCode::ShiftLeft, false));
    assert_eq!(route(&mut world), [true, false, false], "a held modifier");
    world.write_message(key(KeyCode::ShiftLeft, true));
    assert_eq!(route(&mut world), [false; 3], "its repeats");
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

#[test]
fn only_the_swing_ending_an_emote_marks_the_runtime_changed() {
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
    world.run_system_cached(cancel_emote_from_swing).unwrap();
    assert_eq!(ui_input_ticks(&world)[0], before[0]);
    assert!(
        world
            .resource::<UiRuntimeResource>()
            .emotes()
            .playback()
            .is_some()
    );

    assert!(world.resource_mut::<SwingTracker>().try_swing(1, 6));
    world.increment_change_tick();
    world.run_system_cached(cancel_emote_from_swing).unwrap();
    assert!(
        world
            .resource::<UiRuntimeResource>()
            .emotes()
            .playback()
            .is_none()
    );
    assert_ne!(ui_input_ticks(&world)[0], before[0]);
}

/// A menu opened over an open wheel closes it and drops its pointer, which the UI frame must see.
#[test]
fn closing_an_open_emote_wheel_marks_the_ui_changed() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut world = fight_world();
    world.insert_resource(MenuRuntime::new(true, 2, "Tester".into()));
    // The first frame settles the wheel's identity and slots.
    world.run_system_cached(drive_emote_input).unwrap();
    let mut runtime = world.resource_mut::<UiRuntimeResource>();
    let emotes = runtime.emotes_mut();
    emotes.open();
    assert!(emotes.activate_slot(0, 0).is_some());
    emotes.open();
    world
        .resource_mut::<UiPresentationResource>()
        .set_emote_pointer(Some(ui::UiPoint::new(4.0, 4.0).unwrap()));
    world.increment_change_tick();
    let before = ui_input_ticks(&world);
    world.run_system_cached(drive_emote_input).unwrap();
    assert!(!world.resource::<UiRuntimeResource>().emotes().is_open());
    let after = ui_input_ticks(&world);
    assert_ne!(after[0], before[0], "the closed wheel");
    assert_ne!(after[1], before[1], "the dropped pointer");
    assert!(
        world
            .resource::<UiRuntimeResource>()
            .emotes()
            .playback()
            .is_some()
    );
    world.run_system_cached(drive_emote_input).unwrap();
    assert_eq!(ui_input_ticks(&world), after);
}

/// Leaving the menu closes an open touch editor, which the UI frame must see.
#[test]
fn closing_an_open_touch_editor_marks_the_presentation_changed() {
    let mut world = fight_world();
    world.run_system_cached(drive_menu_input).unwrap();
    let mut view = launcher::menu::MenuView::new(true, "Tester".into());
    view.screen = MenuScreen::Settings;
    view.touch_available = true;
    view.touch_editor_open = true;
    world.resource_scope(|world, mut presentation: Mut<UiPresentationResource>| {
        presentation.set_menu_view(Some(view));
        // Painting the editor's screen opens it.
        presentation
            .build(
                world.resource::<PlayerRuntime>(),
                world.resource::<UiRuntimeResource>(),
                0,
                [1280, 720],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
    });
    let open = |world: &World| {
        let presentation = world.resource::<UiPresentationResource>();
        presentation.touch_editor_bounds("jump").is_some()
    };
    assert!(open(&world));
    world.increment_change_tick();
    let before = ui_input_ticks(&world);
    world.run_system_cached(drive_menu_input).unwrap();
    assert!(!open(&world));
    assert_ne!(ui_input_ticks(&world)[1], before[1]);
}

/// Preparation replacing the previewed skin with the menu's is a change the UI frame must see.
#[test]
fn replacing_the_preview_skin_marks_the_presentation_changed() {
    let _catalog = cosmetics::test_support::playback_catalog();
    let mut world = fight_world();
    let mut router = SemanticInputRuntime::default();
    test_time::eventually("the menu's skin is previewed and the HUD settles", || {
        !frame(&mut world, &mut router).1
    });
    let menu_skin = world
        .resource::<MenuRuntime>()
        .player_skin()
        .standard_skin();
    // A cape alone replaces the preview at once, with no geometry to prepare.
    let (width, height) = render_api::CAPE_DIMENSIONS[0];
    let caped = StandardSkin {
        cape: Some(render_api::CapeImage {
            width,
            height,
            rgba8: vec![255; (width * height * 4) as usize].into(),
        }),
        ..menu_skin.clone()
    };
    assert!(
        world
            .resource_mut::<UiPresentationResource>()
            .bypass_change_detection()
            .set_menu_preview_skin(&caped)
    );
    world.increment_change_tick();
    let before = ui_input_ticks(&world);
    world.run_system_cached(prepare_ui_runtime).unwrap();
    assert!(
        world
            .resource::<UiPresentationResource>()
            .menu_preview_skin_shown(&menu_skin)
    );
    assert_ne!(ui_input_ticks(&world)[1], before[1]);
}
