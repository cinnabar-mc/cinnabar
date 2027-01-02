//! Inventory controls retain their action and ownership across input dispatch paths.

use super::*;
use bevy::{
    input::{ButtonState, keyboard::Key, mouse::AccumulatedMouseMotion},
    prelude::*,
    window::{CursorOptions, PrimaryWindow, WindowEvent},
};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_ui::ui_runtime::book_screen::{BookSource, BookState};
use std::sync::Arc;
use ui_screens::container_actions::ReaderButton;

const SIZE: [u32; 2] = [800, 600];

mod bundle;
mod controller;
mod controller_pointer;
mod doll;
mod ordered;
mod scrollbar;
mod sign_over;

#[test]
fn idle_container_and_chat_leave_frame_inputs_unchanged_until_the_pointer_moves() {
    use crate::ui_runtime::{drive_chat_keyboard_input, drive_chat_ui_actions};
    use client_state::PlayerRuntime;

    let (mut app, window) = ordered::personal_app(2);
    app.init_resource::<bevy::input::touch::Touches>()
        .init_resource::<client_presentation::local_player::LocalPlayerFrameCarrier>()
        .init_resource::<client_presentation::local_player::InteractionOriginSnapshot>()
        .init_resource::<client_state::SemanticInputSnapshot>()
        .init_resource::<session_world::ClientWorld>()
        .add_systems(
            Update,
            drive_chat_ui_actions.before(drive_chat_keyboard_input),
        );
    let ticks = |app: &App| {
        let world = app.world();
        [
            world.resource_ref::<UiRuntimeResource>().last_changed(),
            world
                .resource_ref::<UiPresentationResource>()
                .last_changed(),
            world.resource_ref::<PlayerRuntime>().last_changed(),
        ]
    };
    for chat in [false, true] {
        if chat {
            app.world_mut()
                .resource_scope(|world, mut player: Mut<PlayerRuntime>| {
                    world
                        .resource_mut::<UiRuntimeResource>()
                        .open_chat(&mut player);
                });
        }
        app.update();
        let resting = ticks(&app);
        app.update();
        assert_eq!(ticks(&app), resting);
        ordered::point_at(&mut app, window, if chat { 0 } else { 1 });
        app.update();
        let moved = ticks(&app);
        assert_eq!(moved[0] != resting[0], !chat);
        assert_eq!(moved[1] != resting[1], chat);
        assert_eq!(moved[2], resting[2]);
        app.update();
        assert_eq!(ticks(&app), moved);
    }
}

#[test]
fn mouse_back_preserves_an_earlier_inventory_click_in_the_same_frame() {
    use bevy::input::mouse::MouseButtonInput;
    let (mut app, window) = ordered::personal_app(2);
    for button in [MouseButton::Left, MouseButton::Back] {
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(button);
        app.world_mut()
            .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                button,
                state: ButtonState::Pressed,
                window,
            }));
    }
    app.update();
    assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());
    let player = app.world().resource::<client_state::PlayerRuntime>();
    // The pickup survives closing, followed by the usual cursor return request.
    assert_eq!(player.inventory.ledger().pending_request_count(), 2);
    assert!(player.inventory.ledger().cursor_stack().is_none());
}

#[test]
fn mouse_back_closes_inventory_with_or_without_ordered_pointer_events() {
    use super::super::{drive_chat_keyboard_input, drive_inventory_ui_actions};
    use bevy::input::{keyboard::KeyboardInput, mouse::MouseButtonInput};
    for ordered in [false, true] {
        let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
        let mut runtime = client_ui::test_support::inventory_session(&mut player);
        runtime.toggle_inventory(&mut player, None);
        let presentation = presentation(&player, &runtime);
        let mut app = App::new();
        app.add_message::<KeyboardInput>()
            .add_message::<WindowEvent>()
            .init_resource::<Time<Real>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<AccumulatedMouseMotion>()
            .insert_resource(player)
            .insert_resource(UiRuntimeResource(runtime))
            .insert_resource(UiPresentationResource(Box::new(presentation)))
            .add_systems(
                Update,
                (drive_chat_keyboard_input, drive_inventory_ui_actions).chain(),
            );
        let window = app
            .world_mut()
            .spawn((
                Window {
                    focused: true,
                    ..Default::default()
                },
                CursorOptions::default(),
                PrimaryWindow,
            ))
            .id();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Back);
        if ordered {
            app.world_mut()
                .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                    button: MouseButton::Back,
                    state: ButtonState::Pressed,
                    window,
                }));
        }
        app.update();
        assert!(
            !app.world().resource::<UiRuntimeResource>().inventory_open(),
            "ordered={ordered}"
        );
        assert!(
            !app.world()
                .resource::<ButtonInput<MouseButton>>()
                .just_pressed(MouseButton::Back)
        );
        app.update();
        assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());
    }
}

/// Binding a hotbar slot to Mouse 4 takes the button from Menu Cancel, so it moves the item and
/// the inventory stays open.
#[test]
fn mouse_back_bound_to_hotbar_swaps_without_closing_inventory() {
    use bevy::input::mouse::MouseButtonInput;
    use launcher::menu::settings_options::BindingId;
    use semantic_input::PhysicalControl;

    for ordered in [false, true] {
        let (mut app, window) = ordered::personal_app(2);
        let mut menu = client_shell::menu::MenuRuntime::new(false, 2, "Bindings".into());
        assert!(client_shell::menu::test_support::remap_control(
            &mut menu,
            BindingId::Hotbar4.row(false).unwrap(),
            PhysicalControl::MouseButton(
                client_shell::physical_input::mouse_button_code(MouseButton::Back).unwrap(),
            ),
        ));
        app.insert_resource(menu);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Back);
        if ordered {
            app.world_mut()
                .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                    button: MouseButton::Back,
                    state: ButtonState::Pressed,
                    window,
                }));
        }

        app.update();

        assert!(
            app.world().resource::<UiRuntimeResource>().inventory_open(),
            "ordered={ordered}"
        );
        let player = app.world().resource::<client_state::PlayerRuntime>();
        let ledger = player.inventory.ledger();
        assert!(ledger.displayed_stack(0).is_none(), "ordered={ordered}");
        assert_eq!(
            ledger.displayed_stack(3).map(|stack| stack.count),
            Some(2),
            "ordered={ordered}"
        );
        assert_eq!(ledger.pending_request_count(), 1, "ordered={ordered}");
    }
}

/// Rebinding Menu Cancel moves screen cancelling to the new mouse button or key: it closes the
/// inventory, and the Back button it left closes nothing.
#[test]
fn remapped_menu_cancel_closes_inventory() {
    use bevy::input::{keyboard::KeyboardInput, mouse::MouseButtonInput};
    use launcher::menu::settings_options::BindingId;
    use semantic_input::PhysicalControl;

    let forward = PhysicalControl::MouseButton(
        client_shell::physical_input::mouse_button_code(MouseButton::Forward).unwrap(),
    );
    let x = PhysicalControl::KeyboardUsage(
        client_shell::physical_input::keyboard_usage(KeyCode::KeyX).unwrap(),
    );
    for (control, ordered) in [(forward, false), (forward, true), (x, false)] {
        let (mut app, window) = ordered::personal_app(2);
        let mut menu = client_shell::menu::MenuRuntime::new(false, 2, "Bindings".into());
        assert!(client_shell::menu::test_support::remap_control(
            &mut menu,
            BindingId::MenuCancel.row(false).unwrap(),
            control,
        ));
        app.insert_resource(menu);
        let press_mouse = |app: &mut App, button: MouseButton| {
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(button);
            if ordered {
                app.world_mut()
                    .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                        button,
                        state: ButtonState::Pressed,
                        window,
                    }));
            }
        };

        press_mouse(&mut app, MouseButton::Back);
        app.update();
        assert!(
            app.world().resource::<UiRuntimeResource>().inventory_open(),
            "{control:?} ordered={ordered}"
        );

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear();
        if control == forward {
            press_mouse(&mut app, MouseButton::Forward);
        } else {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::KeyX);
            app.world_mut().write_message(KeyboardInput {
                key_code: KeyCode::KeyX,
                logical_key: Key::Character("x".into()),
                state: ButtonState::Pressed,
                text: Some("x".into()),
                repeat: false,
                window,
            });
        }
        app.update();
        assert!(
            !app.world().resource::<UiRuntimeResource>().inventory_open(),
            "{control:?} ordered={ordered}"
        );
    }
}

/// Draws original inventory and book fixtures with a close control on each screen.
fn presentation(
    player: &client_state::PlayerRuntime,
    runtime: &UiRuntime,
) -> UiPresentationRuntime {
    presentation_with_controls(player, runtime, &[])
}

/// Extends the original screen fixture with controls used by pointer-routing tests.
fn presentation_with_controls(
    player: &client_state::PlayerRuntime,
    runtime: &UiRuntime,
    extra: &[serde_json::Value],
) -> UiPresentationRuntime {
    let files = [
        ("ui/_global_variables.json".to_owned(), b"{}".to_vec()),
        (
            "ui/_ui_defs.json".to_owned(),
            br#"{"ui_defs":["ui/crafting.json","ui/book.json"]}"#.to_vec(),
        ),
    ]
    .into_iter()
    .chain(
        [
            // The catalog carrier requires paths in sorted order.
            ("book", "book_screen", "button.book_exit"),
            ("crafting", "inventory_screen", "button.menu_exit"),
        ]
        .map(|(namespace, root, action)| {
            let mut source = serde_json::json!({
                "namespace": namespace,
                (root): {
                    "type": "screen", "size": [160, 100],
                    "button_mappings": [{"from_button_id": "button.menu_cancel",
                        "to_button_id": action, "mapping_type": "global"}],
                    "controls": [{"close": {
                        "type": "button", "size": [20, 20],
                        "button_mappings": [{"from_button_id": "button.menu_select",
                            "to_button_id": action, "mapping_type": "pressed"}]
                    }}]
                }
            });
            source[root]["controls"]
                .as_array_mut()
                .unwrap()
                .extend_from_slice(extra);
            (
                format!("ui/{namespace}.json"),
                serde_json::to_vec(&source).unwrap(),
            )
        }),
    )
    .map(|(path, bytes)| assets::UiFile {
        path: path.into(),
        bytes: bytes.into(),
    })
    .collect::<Vec<_>>();
    let page = assets::UiAtlasPage {
        width: 4,
        height: 4,
        rgba8: vec![255; 64].into(),
    };
    let bytes = assets::encode_ui_catalog([1; 32], &[page], &[], &[], &files).unwrap();
    let mut presentation = UiPresentationRuntime::with_hud(
        ui_engine::test_support::fixture_font(),
        client_ui::test_support::fixture_hud(),
    )
    .unwrap();
    presentation
        .enable_json_ui(Arc::new(assets::RuntimeUiAssets::decode(&bytes).unwrap()))
        .unwrap();
    redraw(&mut presentation, player, runtime);
    presentation
}

/// Publishes the current inventory and mod screen frames with deterministic geometry.
fn redraw(
    presentation: &mut UiPresentationRuntime,
    player: &client_state::PlayerRuntime,
    runtime: &UiRuntime,
) {
    presentation
        .build(player, runtime, 0, SIZE, ui::DpiScale::new(1.0).unwrap())
        .unwrap();
}

/// Locates a control by its routed action in window coordinates.
fn control_point(presentation: &UiPresentationRuntime, action: InventoryCellHit) -> Vec2 {
    let frame = presentation
        .engine_container_frame()
        .expect("fixture container frame");
    let gui = frame
        .hits
        .iter()
        .find_map(|hit| {
            let gui = [
                (hit.rect.x + hit.rect.w / 2.0) as f32,
                (hit.rect.y + hit.rect.h / 2.0) as f32,
            ];
            (presentation.engine_container_hit(gui) == Some(action)).then_some(gui)
        })
        .expect("fixture control is reachable");
    window_point(presentation, gui)
}

/// Converts a GUI hit point into logical window coordinates.
fn window_point(presentation: &UiPresentationRuntime, gui: [f32; 2]) -> Vec2 {
    let origin = presentation
        .inventory_gui_point(UiPoint::new(0.0, 0.0).unwrap(), SIZE, 1.0)
        .unwrap();
    let unit = presentation
        .inventory_gui_point(UiPoint::new(1.0, 1.0).unwrap(), SIZE, 1.0)
        .unwrap();
    Vec2::new(
        (gui[0] - origin[0]) / (unit[0] - origin[0]),
        (gui[1] - origin[1]) / (unit[1] - origin[1]),
    )
}

/// Creates a focused primary window positioned over a drawn control.
fn window(at: Vec2) -> Window {
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window.resolution.set_scale_factor_override(Some(1.0));
    window.resolution.set_physical_resolution(SIZE[0], SIZE[1]);
    window.set_cursor_position(Some(at));
    window
}

/// Applies one primary pointer edge without a platform backend.
fn pointer_edge(
    player: &mut client_state::PlayerRuntime,
    runtime: &mut UiRuntime,
    window: &Window,
    presentation: &UiPresentationRuntime,
    pressed: bool,
    released: bool,
) {
    let mut buttons = ButtonInput::default();
    if pressed {
        buttons.press(MouseButton::Left);
    }
    apply_inventory_pointer(
        player,
        runtime,
        window,
        presentation,
        None,
        &mut buttons,
        PointerEdges {
            primary_released: released,
            ..Default::default()
        },
        (Vec::new(), false, false),
        &[],
        None,
        0,
    );
}

#[test]
fn book_exit_retains_written_pages_before_closing() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = client_ui::test_support::inventory_session(&mut player);
    let mut book = BookState::new(
        BookSource::Held(0),
        vec!["old".into()],
        true,
        String::new(),
        String::new(),
    );
    book.type_text(" edit");
    runtime.open_book(book);
    let presentation = presentation(&player, &runtime);
    let at = control_point(
        &presentation,
        InventoryCellHit::Widget(Widget::Reader(ReaderButton::Done)),
    );
    let window = window(at);
    pointer_edge(
        &mut player,
        &mut runtime,
        &window,
        &presentation,
        true,
        false,
    );
    pointer_edge(
        &mut player,
        &mut runtime,
        &window,
        &presentation,
        false,
        true,
    );
    assert!(!runtime.inventory_open());
    assert!(runtime.screen_state().book.is_none());
    assert_eq!(
        runtime.take_client_packet(),
        protocol::book_edit_packet(
            0,
            &protocol::BookEdit::ReplacePage {
                page: 0,
                text: "old edit".into()
            }
        )
    );
    assert!(runtime.take_client_packet().is_none());
}

/// Gives `presentation` a mod view that fills the screen, or takes it away; the next redraw shows
/// the change.
fn set_mod_view(presentation: &mut UiPresentationRuntime, shown: bool) {
    if !shown {
        presentation.set_mod_screens(None);
        return;
    }
    let view = "ui/view.json".to_owned();
    let files = Arc::new(server_experience::screen::Files {
        namespace: "pointer_test".into(),
        templates: [(
            view.clone(),
            br#"{"namespace":"pointer_test","view":{"type":"panel","size":["100%","100%"]}}"#
                .to_vec(),
        )]
        .into(),
        textures: Vec::new(),
    });
    presentation.set_mod_screens(Some(mod_ui::mod_screens::ModScreensInput {
        id: "pointer_test",
        files: &files,
        overlay: None,
        view: Some(&view),
        focus: None,
        data: &server_experience::screen::Modal::default(),
    }));
}

#[test]
fn hidden_inventory_close_control_does_not_take_a_mod_views_pointer() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = client_ui::test_support::inventory_session(&mut player);
    runtime.toggle_inventory(&mut player, None);
    let mut presentation = presentation(&player, &runtime);
    let at = control_point(&presentation, InventoryCellHit::Widget(Widget::Close));
    let window = window(at);
    // Also discard a press armed before the view replaced the visible inventory.
    for arm_first in [false, true] {
        if arm_first {
            pointer_edge(
                &mut player,
                &mut runtime,
                &window,
                &presentation,
                true,
                false,
            );
        }
        set_mod_view(&mut presentation, true);
        redraw(&mut presentation, &player, &runtime);
        assert!(presentation.engine_container_frame().is_some());
        assert!(presentation.mod_ui().mod_screens_own(at.to_array()));
        pointer_edge(
            &mut player,
            &mut runtime,
            &window,
            &presentation,
            !arm_first,
            false,
        );
        pointer_edge(
            &mut player,
            &mut runtime,
            &window,
            &presentation,
            false,
            true,
        );
        assert!(runtime.inventory_open());
        set_mod_view(&mut presentation, false);
        redraw(&mut presentation, &player, &runtime);
        pointer_edge(
            &mut player,
            &mut runtime,
            &window,
            &presentation,
            false,
            true,
        );
        assert!(
            runtime.inventory_open(),
            "the mod-owned release must discard the earlier press"
        );
    }
}

#[test]
fn ordered_close_press_survives_keyboard_dispatch_until_frame_release() {
    use crate::ui_runtime::interaction::{drive_chat_keyboard_input, drive_inventory_ui_actions};
    use bevy::input::{keyboard::KeyboardInput, mouse::MouseButtonInput};
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = client_ui::test_support::inventory_session(&mut player);
    runtime.toggle_inventory(&mut player, None);
    let presentation = presentation(&player, &runtime);
    let at = control_point(&presentation, InventoryCellHit::Widget(Widget::Close));
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .add_message::<WindowEvent>()
        .init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(player)
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .add_systems(
            Update,
            (drive_chat_keyboard_input, drive_inventory_ui_actions).chain(),
        );
    let entity = app
        .world_mut()
        .spawn((window(at), CursorOptions::default(), PrimaryWindow))
        .id();
    let mouse = MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window: entity,
    };
    let key = KeyboardInput {
        key_code: KeyCode::KeyR,
        logical_key: Key::Character("r".into()),
        state: ButtonState::Pressed,
        text: None,
        repeat: false,
        window: entity,
    };
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.world_mut().write_message(mouse);
    app.world_mut()
        .write_message(WindowEvent::MouseButtonInput(mouse));
    app.world_mut().write_message(key.clone());
    app.world_mut()
        .write_message(WindowEvent::KeyboardInput(key));
    app.update();
    assert!(app.world().resource::<UiRuntimeResource>().inventory_open());
    app.world_mut().write_message(MouseButtonInput {
        state: ButtonState::Released,
        ..mouse
    });
    app.update();
    assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());
}

/// A pressed container control plays the sound its definition declares; one that declares
/// none stays silent.
#[test]
fn pressing_a_container_control_plays_only_its_declared_sound() {
    const SOUND: &str = "test.container_press";
    let queued = || {
        client_ui::sound_requests::take_sounds()
            .into_iter()
            .filter(|(name, ..)| name == SOUND)
            .collect::<Vec<_>>()
    };
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = client_ui::test_support::inventory_session(&mut player);
    runtime.toggle_inventory(&mut player, None);
    let presentation = presentation_with_controls(
        &player,
        &runtime,
        &[serde_json::json!({"declares_sound": {
            "type": "button", "size": [10, 10], "offset": [50, 30],
            "sound_name": SOUND, "sound_volume": 0.5, "sound_pitch": 1.25,
            "button_mappings": [{"from_button_id": "button.menu_select",
                "to_button_id": "button.test_press", "mapping_type": "pressed"}]
        }})],
    );
    let declared = presentation
        .engine_container_frame()
        .expect("fixture container frame")
        .hits
        .iter()
        .find(|hit| hit.sound.is_some())
        .expect("fixture control declares a sound");
    let at = window_point(
        &presentation,
        [
            (declared.rect.x + declared.rect.w / 2.0) as f32,
            (declared.rect.y + declared.rect.h / 2.0) as f32,
        ],
    );
    pointer_edge(
        &mut player,
        &mut runtime,
        &window(at),
        &presentation,
        true,
        false,
    );
    pointer_edge(
        &mut player,
        &mut runtime,
        &window(at),
        &presentation,
        false,
        true,
    );
    assert_eq!(queued(), [(SOUND.to_owned(), 0.5, 1.25)]);

    let close = control_point(&presentation, InventoryCellHit::Widget(Widget::Close));
    pointer_edge(
        &mut player,
        &mut runtime,
        &window(close),
        &presentation,
        true,
        false,
    );
    assert_eq!(queued(), []);
}

/// Plays one touch through the pointer emulation, delivering each edge at its own position.
fn batched_tap(
    player: &mut client_state::PlayerRuntime,
    runtime: &mut UiRuntime,
    presentation: &UiPresentationRuntime,
    (down, up): (Vec2, Vec2),
) {
    use crate::ui_runtime::touch_pointer::{PointerEdge, TouchPointer};
    use bevy::input::touch::TouchPhase;

    let mut pointer = TouchPointer::default();
    pointer.queue(true, 1, TouchPhase::Started, down);
    pointer.queue(true, 1, TouchPhase::Ended, up);
    while let (Some(Some(at)), Some(edge)) = pointer.next_frame() {
        let pressed = edge == PointerEdge::Press;
        pointer_edge(
            player,
            runtime,
            &window(at),
            presentation,
            pressed,
            !pressed,
        );
    }
}

#[test]
fn touch_recipe_search_requests_a_keyboard_until_tapping_outside() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = client_ui::test_support::inventory_session(&mut player);
    player
        .inventory
        .set_inventory_options(protocol::InventoryOptions {
            inventory_layout: protocol::InventoryLayout::RecipeBook,
            ..Default::default()
        });
    runtime.toggle_inventory(&mut player, None);
    let presentation = presentation_with_controls(
        &player,
        &runtime,
        &[serde_json::json!({
            "search": {"type":"edit_box", "size":[40,12], "offset":[35,0]}
        })],
    );
    let search = control_point(&presentation, InventoryCellHit::CreativeSearch);
    batched_tap(&mut player, &mut runtime, &presentation, (search, search));
    let first = runtime
        .screen_state()
        .keyboard_activation()
        .expect("search requests keyboard");
    runtime.screen_state_mut().type_text("iron");
    assert_eq!(runtime.screen_state().search, "iron");
    batched_tap(&mut player, &mut runtime, &presentation, (search, search));
    assert!(
        runtime
            .screen_state()
            .keyboard_activation()
            .is_some_and(|next| next != first)
    );
    let outside = Vec2::new(1.0, 1.0);
    batched_tap(&mut player, &mut runtime, &presentation, (outside, outside));
    assert_eq!(runtime.screen_state().keyboard_activation(), None);
    assert!(runtime.inventory_open());
    assert_eq!(runtime.screen_state().search, "iron");
}

/// A new search forgets the last craft even when the query still matches its output.
#[test]
fn editing_recipe_search_forgets_the_last_craft() {
    use bevy::input::keyboard::KeyboardInput;
    use client_ui::ui_runtime::inventory_drag::PointerAction;
    use protocol::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };

    let (mut player, mut runtime) = ordered::stone_session(1);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    player
        .inventory
        .set_inventory_options(protocol::InventoryOptions {
            inventory_layout: protocol::InventoryLayout::RecipeBook,
            filtering: true,
            ..Default::default()
        });
    let registry = protocol::ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    };
    let button = registry
        .entries
        .iter()
        .find(|entry| entry.identifier.as_ref() == "minecraft:stone_button")
        .unwrap();
    let recipe = RecipeFixture {
        net_id: 1,
        ..RecipeFixture::shapeless(
            "test:button",
            vec![IngredientFixture::named("minecraft:stone", 0)],
            vec![OutputFixture::new(button.network_id, 1)],
        )
    };
    runtime.publish_crafting_bootstrap(
        &mut player,
        Some(&registry),
        protocol::InventoryAuthority::Server,
    );
    runtime
        .enqueue_inventory_event(
            &mut player,
            1,
            1,
            protocol::InventoryEvent::Recipes(CraftingDataFixture::clearing(vec![recipe]).update()),
        )
        .unwrap();
    runtime.synchronize_crafting_frontier(&mut player, 1, Some((1, 0, Some(1))));
    runtime.drain_pending_inventory(&mut player);
    runtime.toggle_inventory(&mut player, None);
    ordered::admit_personal(&mut player, &mut runtime);
    runtime
        .try_pointer_action(
            &mut player,
            PointerAction::SecondaryClick(InventoryCellHit::RecipeBook(0)),
        )
        .unwrap();
    runtime
        .try_pointer_action(
            &mut player,
            PointerAction::Click(InventoryCellHit::CreativeSearch),
        )
        .unwrap();
    assert_eq!(runtime.book_recipes(&player, 0, 1).len(), 1);
    let presentation = client_ui::test_support::drawn_container(None, SIZE);
    let (mut app, window) = ordered::inventory_app(player, runtime, presentation, Vec2::ONE);
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::KeyB,
        logical_key: Key::Character("b".into()),
        state: ButtonState::Pressed,
        text: Some("b".into()),
        repeat: false,
        window,
    });
    app.update();
    let runtime = app.world().resource::<UiRuntimeResource>();
    let player = app.world().resource::<client_state::PlayerRuntime>();
    assert_eq!(runtime.screen_state().search, "b");
    assert!(runtime.book_recipes(player, 0, 1).is_empty());
}

/// Clicking a slot or the background takes typing from the search box, so the inventory key closes
/// the screen instead of typing its letter.
#[test]
fn the_inventory_key_closes_the_screen_after_clicking_out_of_search() {
    use bevy::input::keyboard::KeyboardInput;
    use client_ui::ui_runtime::inventory_drag::PointerAction;

    for on_slot in [true, false] {
        let (mut player, mut runtime) = ordered::stone_session(2);
        player
            .inventory
            .set_inventory_options(protocol::InventoryOptions {
                inventory_layout: protocol::InventoryLayout::RecipeBook,
                ..Default::default()
            });
        runtime.toggle_inventory(&mut player, None);
        ordered::admit_personal(&mut player, &mut runtime);
        runtime.perform_pointer_action(
            &mut player,
            PointerAction::Click(InventoryCellHit::CreativeSearch),
        );
        let presentation = client_ui::test_support::drawn_container(None, SIZE);
        let at = if on_slot {
            ordered::player_slot_point(&presentation, 0)
        } else {
            Vec2::new(1.0, 1.0)
        };
        let (mut app, window) = ordered::inventory_app(player, runtime, presentation, at);
        let press_inventory_key = |app: &mut App| {
            app.world_mut().write_message(KeyboardInput {
                key_code: KeyCode::KeyE,
                logical_key: Key::Character("e".into()),
                state: ButtonState::Pressed,
                text: Some("e".into()),
                repeat: false,
                window,
            });
            app.update();
            let runtime = app.world().resource::<UiRuntimeResource>();
            (
                runtime.inventory_open(),
                runtime.screen_state().search.clone(),
            )
        };
        assert_eq!(press_inventory_key(&mut app), (true, "e".to_owned()));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        assert_eq!(
            press_inventory_key(&mut app),
            (false, "e".to_owned()),
            "on_slot={on_slot}"
        );
    }
}

#[test]
fn book_text_reopens_the_keyboard_after_tapping_outside() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = client_ui::test_support::inventory_session(&mut player);
    runtime.open_book(BookState::new(
        BookSource::Held(0),
        vec!["page".into()],
        true,
        String::new(),
        String::new(),
    ));
    let presentation = presentation_with_controls(
        &player,
        &runtime,
        &[serde_json::json!({
            "page": {"type":"edit_box", "size":[40,12], "offset":[35,0]}
        })],
    );
    let page = presentation
        .engine_container_frame()
        .expect("fixture book frame")
        .hits
        .iter()
        .find(|hit| hit.kind == json_ui::HitKind::EditBox)
        .expect("fixture book page");
    let field = window_point(
        &presentation,
        [
            (page.rect.x + page.rect.w / 2.0) as f32,
            (page.rect.y + page.rect.h / 2.0) as f32,
        ],
    );
    let outside = Vec2::new(1.0, 1.0);
    for signing in [false, true] {
        runtime.screen_state_mut().book.as_mut().unwrap().signing = signing;
        batched_tap(&mut player, &mut runtime, &presentation, (outside, outside));
        assert_eq!(runtime.screen_state().keyboard_activation(), None);
        batched_tap(&mut player, &mut runtime, &presentation, (field, field));
        assert!(runtime.screen_state().keyboard_activation().is_some());
    }
}

/// A touch that lands off the close button and lifts over it in one batch never presses it,
/// because each emulated edge is hit-tested where it happened.
#[test]
fn a_batched_touch_lifted_over_close_does_not_close() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime = client_ui::test_support::inventory_session(&mut player);
    runtime.toggle_inventory(&mut player, None);
    let presentation = presentation(&player, &runtime);
    let close = control_point(&presentation, InventoryCellHit::Widget(Widget::Close));
    let off_close = Vec2::new(1.0, 1.0);
    batched_tap(&mut player, &mut runtime, &presentation, (off_close, close));
    assert!(runtime.inventory_open());
    batched_tap(&mut player, &mut runtime, &presentation, (close, close));
    assert!(!runtime.inventory_open(), "a tap on close still closes");
}
